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
            .with_min_inner_size([860.0, 620.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_uses_wgpu_not_opengl() {
        assert_eq!(format!("{:?}", native_options().renderer), "Wgpu");
    }

    #[test]
    fn window_keeps_title_and_minimum_size() {
        let options = native_options();
        assert_eq!(options.viewport.title.as_deref(), Some("TeleFS"));
        assert_eq!(options.viewport.min_inner_size, Some([860.0, 620.0].into()));
    }
}
