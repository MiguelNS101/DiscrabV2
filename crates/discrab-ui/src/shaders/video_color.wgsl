// DisCrab V2 Real-Time Video Color & HDMI Range Fix WGSL Shader
// Runs directly on the GPU inside egui_wgpu's RenderPass at up to 144Hz (<0.1% GPU).
// Matches the exact color correction mathematics from DisCrab's VideoColorProcessor:
//   1. HDMI Limited Range (16-235) -> Full Range (0-255) expansion
//   2. True Power Gamma correction (shadows/midtones lift)
//   3. Brightness & Contrast around 0.5 midpoint
//   4. Rec.709 Luminance-preserving Saturation
//   5. Warmth / Color Temperature balance (R+/B-)

struct ColorUniforms {
    brightness: f32,
    contrast: f32,
    saturation: f32,
    gamma: f32,
    warmth: f32,
    limited_range_fix: f32,
    mirror_x: f32,
    output_is_srgb: f32,
};

@group(0) @binding(0)
var video_tex: texture_2d<f32>;

@group(0) @binding(1)
var video_sampler: sampler;

@group(0) @binding(2)
var<uniform> u: ColorUniforms;

struct VertexOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// Fullscreen triangle-strip quad generated procedurally (no vertex buffer needed).
@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VertexOut {
    var positions = array<vec2<f32>, 4>(
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 1.0,  1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
    );
    var uvs = array<vec2<f32>, 4>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
    );

    var out: VertexOut;
    out.pos = vec4<f32>(positions[idx], 0.0, 1.0);
    var uv = uvs[idx];
    if (u.mirror_x > 0.5) {
        uv.x = 1.0 - uv.x;
    }
    out.uv = uv;
    return out;
}

fn srgb_channel_to_linear(c: f32) -> f32 {
    if (c <= 0.04045) {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        srgb_channel_to_linear(c.r),
        srgb_channel_to_linear(c.g),
        srgb_channel_to_linear(c.b),
    );
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    var col = textureSample(video_tex, video_sampler, in.uv).rgb;

    // 1. HDMI / Capture Card Limited Range (16-235) -> Full Range (0-255)
    if (u.limited_range_fix > 0.5) {
        col = clamp((col - vec3<f32>(16.0 / 255.0)) * (255.0 / 219.0), vec3<f32>(0.0), vec3<f32>(1.0));
    }

    // 2. Real Power Gamma (gamma > 1.0 lifts dark shadows in capture cards / dark games)
    if (abs(u.gamma - 1.0) > 0.001) {
        let safe_gamma = max(u.gamma, 0.1);
        col = pow(max(col, vec3<f32>(0.0001)), vec3<f32>(1.0 / safe_gamma));
    }

    // 3. Brightness & Contrast around 0.5 midpoint
    col = ((col - vec3<f32>(0.5)) * u.contrast + vec3<f32>(0.5)) * u.brightness;

    // 4. Rec.709 Saturation
    let luma = dot(col, vec3<f32>(0.2126, 0.7152, 0.0722));
    col = mix(vec3<f32>(luma), col, u.saturation);

    // 5. Warmth / Temperature shift
    col.r = col.r + u.warmth * 0.12;
    col.b = col.b - u.warmth * 0.12;

    col = clamp(col, vec3<f32>(0.0), vec3<f32>(1.0));

    // Only convert sRGB -> linear when the swapchain surface performs hardware linear -> sRGB encoding.
    if (u.output_is_srgb > 0.5) {
        col = srgb_to_linear(col);
    }

    return vec4<f32>(col, 1.0);
}
