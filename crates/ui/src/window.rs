//! Native window options for `telefs.exe`.

/// Options for the desktop window.
///
/// The renderer is `wgpu` (Direct3D 12 / Vulkan), never OpenGL: on a real Windows PC (RTX 3070 Ti
/// with a virtual display adapter) the OpenGL path opened a window that stayed completely white
/// while the UI logic kept running. `wgpu` draws correctly on the same machine.
pub fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("TeleFS")
            .with_inner_size([1160.0, 780.0])
            .with_min_inner_size([860.0, 620.0])
            .with_icon(std::sync::Arc::new(app_icon())),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    }
}

const APP_ICON_PNG: &[u8] = include_bytes!("../../../distribution/icons/telefs-256.png");
const TRAY_ICON_PNG: &[u8] = include_bytes!("../../../distribution/icons/telefs-32.png");

/// The TeleFS logo for the window title bar and taskbar (256 x 256).
pub fn app_icon() -> eframe::egui::IconData {
    eframe::icon_data::from_png_bytes(APP_ICON_PNG).expect("the bundled TeleFS logo is a valid PNG")
}

/// The TeleFS logo for the notification area (32 x 32).
pub fn tray_icon_data() -> eframe::egui::IconData {
    eframe::icon_data::from_png_bytes(TRAY_ICON_PNG)
        .expect("the bundled TeleFS logo is a valid PNG")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_uses_wgpu_not_opengl() {
        assert_eq!(format!("{:?}", native_options().renderer), "Wgpu");
    }

    #[test]
    fn window_uses_the_telefs_logo_as_its_icon() {
        let icon = native_options()
            .viewport
            .icon
            .expect("the window has the TeleFS logo");
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(*icon, app_icon());
    }

    #[test]
    fn tray_icon_is_the_32_pixel_telefs_logo() {
        let icon = tray_icon_data();
        assert_eq!((icon.width, icon.height), (32, 32));
        assert_eq!(icon.rgba.len(), 32 * 32 * 4);
        let pixel = |x: usize, y: usize| &icon.rgba[(y * 32 + x) * 4..(y * 32 + x) * 4 + 4];
        assert_eq!(pixel(0, 0)[3], 0, "rounded corner is transparent");
        let background = pixel(2, 16);
        assert!(
            background[..3].iter().all(|&c| c < 40) && background[3] == 255,
            "dark background, got {background:?}"
        );
        let plane = pixel(16, 16);
        assert!(
            plane[2] > 180 && plane[2] > plane[0] + 100,
            "blue paper plane in the middle, got {plane:?}"
        );
    }

    #[test]
    fn window_keeps_title_and_minimum_size() {
        let options = native_options();
        assert_eq!(options.viewport.title.as_deref(), Some("TeleFS"));
        assert_eq!(options.viewport.min_inner_size, Some([860.0, 620.0].into()));
    }
}
