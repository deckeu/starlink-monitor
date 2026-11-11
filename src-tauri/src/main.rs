// Prevents an additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// Target animation rate for the webview (the sky view caps its own draws to the same rate).
pub const TARGET_FPS: u32 = 120;

fn main() {
    #[cfg(target_os = "linux")]
    unsafe {
        // Wayland clients cannot position their own windows; the right-docked panel needs
        // that, so run through XWayland.
        if std::env::var_os("GDK_BACKEND").is_none() {
            std::env::set_var("GDK_BACKEND", "x11");
        }
        // WebKitGTK's DMA-BUF renderer cannot allocate GBM buffers on the NVIDIA driver under
        // XWayland ("Failed to create GBM buffer ... Invalid argument") and shows a BLANK
        // window. The legacy renderer works but paces requestAnimationFrame with a fixed 60 Hz
        // timer. Override with WEBKIT_DISABLE_DMABUF_RENDERER=0 to experiment.
        if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
        // Only effective with a vblank-paced renderer; WebKit accepts exact divisors of the
        // refresh rate (240 Hz -> 120) and ignores it otherwise.
        if std::env::var_os("WEBKIT_DISPLAY_REFRESH_THROTTLE_FPS").is_none() {
            std::env::set_var("WEBKIT_DISPLAY_REFRESH_THROTTLE_FPS", TARGET_FPS.to_string());
        }
    }
    starlink_monitor_lib::run()
}
