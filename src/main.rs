// No console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod baseassets;
mod config;
mod deps;
mod downloads;
mod game;
mod http;
mod i18n;
mod manager;
mod media;
mod pak;
mod providers;
mod registry;
mod selfupdate;
mod sourcecheck;
mod state;
mod texture;
mod thumbs;
mod theme;
mod titlebar;
mod variants;
mod worker;

fn main() -> eframe::Result {
    // On some Windows setups, letting wgpu probe Vulkan and OpenGL together crashes in the
    // driver. DirectX 12 with an OpenGL fallback is reliable there. `WGPU_BACKEND` still
    // overrides this.
    #[cfg(windows)]
    if std::env::var_os("WGPU_BACKEND").is_none() {
        // SAFETY: single-threaded at this point, before any thread is spawned.
        unsafe { std::env::set_var("WGPU_BACKEND", "dx12,gl") };
    }

    let paths = match config::Paths::new() {
        Ok(p) => p,
        Err(e) => {
            rfd::MessageDialog::new()
                .set_title("Foxhole Mod Manager")
                .set_description(format!("{e:#}"))
                .show();
            std::process::exit(1);
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Foxhole Mod Manager")
            .with_inner_size([1240.0, 780.0])
            .with_min_inner_size([820.0, 520.0])
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-256.png"))
                    .expect("valid icon"),
            ),
        ..Default::default()
    };
    eframe::run_native(
        "Foxhole Mod Manager",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, paths)))),
    )
}
