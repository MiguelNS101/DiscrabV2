pub mod overlay_hotkey;
pub mod wasapi_loopback;
pub mod window_manager;

use crate::PlatformServices;
use discrab_core::types::{OverlayBackdropSnapshot, WindowItem};

#[derive(Debug, Default)]
pub struct WindowsPlatformServices;

impl PlatformServices for WindowsPlatformServices {
    fn platform_name(&self) -> &'static str {
        "windows"
    }

    fn enumerate_windows(&self) -> Vec<WindowItem> {
        window_manager::enumerate_windows()
    }

    fn get_foreground_window(&self) -> Option<WindowItem> {
        window_manager::get_foreground_window_info()
    }

    fn capture_overlay_backdrop(
        &self,
        reference_hwnd: Option<isize>,
    ) -> Option<OverlayBackdropSnapshot> {
        window_manager::capture_blurred_monitor_backdrop(reference_hwnd)
    }

    fn style_overlay_window(
        &self,
        window_title: &str,
        reference_hwnd: Option<isize>,
        monitor_rect: Option<[i32; 4]>,
    ) {
        window_manager::apply_overlay_blur_and_center(
            window_title,
            reference_hwnd,
            monitor_rect,
        );
    }

    fn get_process_memory_mb(&self) -> f64 {
        window_manager::get_process_memory_mb()
    }

    fn optimize_for_fullscreen_streaming(&self) {
        window_manager::optimize_process_for_fullscreen_streaming();
        window_manager::heal_layered_browser_windows();
    }

    fn launch_streaming_browser(&self, url: Option<&str>) -> Result<String, String> {
        window_manager::launch_browser_with_streaming_flags(url.map(|s| s.to_string()))
    }

    fn register_url_protocol(&self) {
        window_manager::register_url_protocol_windows();
    }

    fn setup_job_object(&self) {
        window_manager::assign_to_job_object();
    }

    fn disable_job_kill_on_close(&self) {
        window_manager::disable_job_kill_on_close();
    }
}
