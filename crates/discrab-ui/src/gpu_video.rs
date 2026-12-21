//! Zero-copy-friendly `wgpu` video texture pipeline and custom `egui_wgpu::CallbackTrait`.
//!
//! Decoded RGBA8 frames (local previews or remote H.264 streams) are deposited into
//! `GpuVideoRegistry` from any thread. During `egui`'s render phase, `VideoPaintCallback::prepare`
//! uploads only newly arrived frames onto per-stream `wgpu::Texture`s and updates the WGSL
//! `ColorUniforms` buffer, then `paint` renders the quad directly onto `egui`'s `RenderPass`.

use bytemuck::{Pod, Zeroable};
use discrab_core::color::VideoColorSettings;
use discrab_core::types::StreamId;
use egui::PaintCallbackInfo;
use egui_wgpu::wgpu;
use egui_wgpu::{CallbackResources, CallbackTrait, ScreenDescriptor};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
struct ColorUniforms {
    brightness: f32,
    contrast: f32,
    saturation: f32,
    gamma: f32,
    warmth: f32,
    limited_range_fix: f32,
    mirror_x: f32,
    output_is_srgb: f32,
}

impl ColorUniforms {
    fn from_settings(s: &VideoColorSettings, mirror_x: bool, output_is_srgb: bool) -> Self {
        Self {
            brightness: s.brightness / 100.0,
            contrast: s.contrast / 100.0,
            saturation: s.saturation / 100.0,
            gamma: s.gamma,
            warmth: s.warmth / 50.0,
            limited_range_fix: if s.hdmi_range_fix { 1.0 } else { 0.0 },
            mirror_x: if mirror_x { 1.0 } else { 0.0 },
            output_is_srgb: if output_is_srgb { 1.0 } else { 0.0 },
        }
    }
}

/// Latest RGBA8 video frame stored in CPU memory waiting to be uploaded to GPU texture.
#[derive(Clone)]
pub struct PendingVideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
    pub generation: u64,
}

/// Thread-safe shared registry holding latest decoded frames and live audio spectrums for all streams.
#[derive(Default)]
pub struct GpuVideoRegistry {
    frames: RwLock<HashMap<StreamId, PendingVideoFrame>>,
    spectrums: RwLock<HashMap<StreamId, [f32; 14]>>,
    local_audio_bars: RwLock<[f32; 14]>,
}

impl GpuVideoRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Publishes a freshly captured or decoded RGBA8 frame for `stream_id`.
    pub fn push_frame(&self, stream_id: StreamId, width: u32, height: u32, rgba: Arc<Vec<u8>>) {
        if width == 0 || height == 0 || rgba.len() < (width as usize * height as usize * 4) {
            return;
        }
        let mut map = self.frames.write();
        let next_gen = map.get(&stream_id).map(|f| f.generation + 1).unwrap_or(1);
        map.insert(
            stream_id,
            PendingVideoFrame {
                width,
                height,
                rgba,
                generation: next_gen,
            },
        );
    }

    pub fn remove_stream(&self, stream_id: &StreamId) {
        self.frames.write().remove(stream_id);
        self.spectrums.write().remove(stream_id);
    }

    pub fn has_stream(&self, stream_id: &StreamId) -> bool {
        self.frames.read().contains_key(stream_id)
    }

    pub fn get_latest_frame(&self, stream_id: &StreamId) -> Option<PendingVideoFrame> {
        self.frames.read().get(stream_id).cloned()
    }

    pub fn frame_dimensions(&self, stream_id: &StreamId) -> Option<(u32, u32)> {
        self.frames
            .read()
            .get(stream_id)
            .map(|f| (f.width, f.height))
    }

    pub fn set_stream_spectrum(&self, stream_id: StreamId, bars: [f32; 14]) {
        self.spectrums.write().insert(stream_id, bars);
    }

    pub fn get_stream_spectrum(&self, stream_id: &StreamId) -> [f32; 14] {
        self.spectrums
            .read()
            .get(stream_id)
            .copied()
            .unwrap_or([0.0; 14])
    }

    pub fn set_local_audio_bars(&self, bars: [f32; 14]) {
        *self.local_audio_bars.write() = bars;
    }

    pub fn get_local_audio_bars(&self) -> [f32; 14] {
        *self.local_audio_bars.read()
    }
}

struct StreamGpuSlot {
    stream_id: StreamId,
    texture: wgpu::Texture,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    width: u32,
    height: u32,
    uploaded_generation: u64,
    last_uniforms: Option<ColorUniforms>,
}

/// Persistent GPU pipeline and per-stream texture cache stored inside `egui_wgpu::CallbackResources`.
pub struct VideoRenderResources {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    target_is_srgb: bool,
    registry: Arc<GpuVideoRegistry>,
    slots: HashMap<String, StreamGpuSlot>,
}

impl VideoRenderResources {
    pub fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        registry: Arc<GpuVideoRegistry>,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("discrab_video_color_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/video_color.wgsl").into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("discrab_video_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("discrab_video_pipeline_layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("discrab_video_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("discrab_video_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        Self {
            pipeline,
            bind_group_layout,
            sampler,
            target_is_srgb: target_format.is_srgb(),
            registry,
            slots: HashMap::new(),
        }
    }

    fn ensure_slot(
        &mut self,
        device: &wgpu::Device,
        key: &str,
        stream_id: &StreamId,
        width: u32,
        height: u32,
    ) {
        let needs_recreate = match self.slots.get(key) {
            Some(s) => s.width != width || s.height != height,
            None => true,
        };
        if !needs_recreate {
            return;
        }

        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("discrab_stream_texture"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("discrab_color_uniforms"),
            size: std::mem::size_of::<ColorUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("discrab_video_bg"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uniform_buffer.as_entire_binding(),
                },
            ],
        });

        self.slots.insert(
            key.to_string(),
            StreamGpuSlot {
                stream_id: stream_id.clone(),
                texture,
                uniform_buffer,
                bind_group,
                width,
                height,
                uploaded_generation: 0,
                last_uniforms: None,
            },
        );
    }

    fn prune_stale_slots(&mut self) {
        let reg = &self.registry;
        self.slots.retain(|_, slot| reg.has_stream(&slot.stream_id));
    }
}

/// Custom `egui_wgpu` paint callback rendering a single video stream with live WGSL color grading.
pub struct VideoPaintCallback {
    pub stream_id: StreamId,
    /// Unique slot key (`stream_id` + optional viewport suffix so main & pop-out windows can use distinct color/mirror settings).
    pub slot_key: String,
    pub color: VideoColorSettings,
    pub mirror_x: bool,
    pub paused: bool,
}

impl CallbackTrait for VideoPaintCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(resources) = callback_resources.get_mut::<VideoRenderResources>() else {
            return Vec::new();
        };

        // Free VRAM immediately for streams that stopped or pop-outs that were closed.
        resources.prune_stale_slots();

        let Some(frame) = resources.registry.get_latest_frame(&self.stream_id) else {
            return Vec::new();
        };

        resources.ensure_slot(device, &self.slot_key, &self.stream_id, frame.width, frame.height);

        if let Some(slot) = resources.slots.get_mut(&self.slot_key) {
            // Upload texture pixels only when a new frame arrives (and not paused).
            if !self.paused && slot.uploaded_generation != frame.generation {
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &slot.texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    frame.rgba.as_slice(),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(frame.width * 4),
                        rows_per_image: Some(frame.height),
                    },
                    wgpu::Extent3d {
                        width: frame.width,
                        height: frame.height,
                        depth_or_array_layers: 1,
                    },
                );
                slot.uploaded_generation = frame.generation;
            }

            let uniforms =
                ColorUniforms::from_settings(&self.color, self.mirror_x, resources.target_is_srgb);
            if slot.last_uniforms.as_ref() != Some(&uniforms) {
                queue.write_buffer(&slot.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));
                slot.last_uniforms = Some(uniforms);
            }
        }

        Vec::new()
    }

    fn paint(
        &self,
        _info: PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &CallbackResources,
    ) {
        let Some(resources) = callback_resources.get::<VideoRenderResources>() else {
            return;
        };
        let Some(slot) = resources.slots.get(&self.slot_key) else {
            return;
        };

        render_pass.set_pipeline(&resources.pipeline);
        render_pass.set_bind_group(0, &slot.bind_group, &[]);
        render_pass.draw(0..4, 0..1);
    }
}

/// Helper to register `VideoRenderResources` into `eframe::CreationContext`'s wgpu renderer.
pub fn install_video_renderer(
    cc: &eframe::CreationContext<'_>,
    registry: Arc<GpuVideoRegistry>,
) {
    if let Some(render_state) = cc.wgpu_render_state.as_ref() {
        let resources =
            VideoRenderResources::new(&render_state.device, render_state.target_format, registry);
        render_state
            .renderer
            .write()
            .callback_resources
            .insert(resources);
    }
}

/// Paints a live stream video rect using the WGSL GPU color shader (with letterboxing preserving aspect ratio).
pub fn paint_gpu_video_rect(
    ui: &mut egui::Ui,
    outer_rect: egui::Rect,
    registry: &GpuVideoRegistry,
    stream_id: &StreamId,
    slot_key: String,
    color: VideoColorSettings,
    mirror_x: bool,
    paused: bool,
) -> bool {
    let Some((fw, fh)) = registry.frame_dimensions(stream_id) else {
        return false;
    };
    if fw == 0 || fh == 0 {
        return false;
    }

    // Compute aspect-ratio-preserving letterboxed rect inside `outer_rect`.
    let frame_aspect = fw as f32 / fh as f32;
    let rect_aspect = outer_rect.width() / outer_rect.height().max(1.0);
    let draw_rect = if frame_aspect > rect_aspect {
        let h = outer_rect.width() / frame_aspect;
        egui::Rect::from_center_size(outer_rect.center(), egui::vec2(outer_rect.width(), h))
    } else {
        let w = outer_rect.height() * frame_aspect;
        egui::Rect::from_center_size(outer_rect.center(), egui::vec2(w, outer_rect.height()))
    };

    let cb = VideoPaintCallback {
        stream_id: stream_id.clone(),
        slot_key,
        color,
        mirror_x,
        paused,
    };
    ui.painter()
        .add(egui_wgpu::Callback::new_paint_callback(draw_rect, cb));
    true
}
