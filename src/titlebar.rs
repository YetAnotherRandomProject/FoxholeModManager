//! Window title bar in the app's colors instead of the system theme.

/// Dark title bar everywhere winit supports it; on Windows 11 also the app's exact
/// background, text and border colors.
pub fn apply(cc: &eframe::CreationContext<'_>) {
    cc.egui_ctx
        .send_viewport_cmd(egui::ViewportCommand::SetTheme(egui::SystemTheme::Dark));
    #[cfg(windows)]
    windows::apply(cc);
}

#[cfg(windows)]
mod windows {
    use crate::theme;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DwmSetWindowAttribute,
    };

    /// COLORREF: 0x00BBGGRR.
    fn colorref(c: egui::Color32) -> u32 {
        c.r() as u32 | (c.g() as u32) << 8 | (c.b() as u32) << 16
    }

    pub fn apply(cc: &eframe::CreationContext<'_>) {
        let Ok(handle) = cc.window_handle() else { return };
        let RawWindowHandle::Win32(h) = handle.as_raw() else { return };
        let hwnd = h.hwnd.get() as windows_sys::Win32::Foundation::HWND;
        let set = |attr: i32, value: u32| {
            // SAFETY: valid window handle owned by eframe, pointer to a live u32.
            // Attributes unknown to older Windows versions just return an error.
            unsafe {
                DwmSetWindowAttribute(
                    hwnd,
                    attr as u32,
                    &value as *const u32 as *const core::ffi::c_void,
                    std::mem::size_of::<u32>() as u32,
                );
            }
        };
        set(DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
        set(DWMWA_CAPTION_COLOR, colorref(theme::BG));
        set(DWMWA_TEXT_COLOR, colorref(theme::TEXT));
        set(DWMWA_BORDER_COLOR, colorref(theme::BORDER));
    }
}
