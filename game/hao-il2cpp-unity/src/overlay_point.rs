//! Where on the overlay a point of the world is.

use hao_il2cpp_runtime::Result;

use crate::{Camera, Vector2, Vector3};

impl Camera {
    /// Where the overlay is to draw something that is at `position` in the
    /// world: from the top left, in the points of the
    #[cfg_attr(feature = "egui", doc = "[`egui`](crate::egui) overlay")]
    #[cfg_attr(not(feature = "egui"), doc = "`egui` overlay")]
    /// (screen pixels divided by its scale; without the `egui` feature,
    /// pixels). `None` when `position` is not in front of the camera. A
    /// position in front of it but out of view gives a point off the screen.
    ///
    /// For a camera that draws to the whole window, as the main one does.
    /// Main thread only.
    ///
    /// ```no_run
    /// use hao_il2cpp_unity::{runtime::Result, Camera, GameObject, Vector2};
    ///
    /// /// Where to put a label on the object named `name`.
    /// fn label_point(name: &str) -> Result<Option<Vector2>> {
    ///     let (Some(camera), Some(object)) = (Camera::main()?, GameObject::find(name)?) else {
    ///         return Ok(None);
    ///     };
    ///     camera.world_to_overlay(object.transform()?.position()?)
    /// }
    /// ```
    pub fn world_to_overlay(&self, position: Vector3) -> Result<Option<Vector2>> {
        let screen = self.world_to_screen_point(position)?;
        if screen.z <= 0.0 {
            return Ok(None);
        }
        #[cfg(feature = "egui")]
        let scale = crate::egui::ui_scale();
        #[cfg(not(feature = "egui"))]
        let scale = 1.0;
        Ok(Some(overlay_point(screen, self.pixel_height()?, scale)))
    }
}

/// The overlay's point for `screen`, a point in pixels from the bottom left
/// of a screen `height` pixels high.
fn overlay_point(screen: Vector3, height: i32, scale: f32) -> Vector2 {
    Vector2::new(screen.x / scale, (height as f32 - screen.y) / scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overlay_counts_from_the_top_in_scaled_points() {
        let near_the_bottom = Vector3::new(100.0, 80.0, 5.0);
        assert_eq!(
            overlay_point(near_the_bottom, 1080, 1.0),
            Vector2::new(100.0, 1000.0)
        );
        assert_eq!(
            overlay_point(near_the_bottom, 1080, 2.0),
            Vector2::new(50.0, 500.0)
        );
        // Out of view below and to the left.
        assert_eq!(
            overlay_point(Vector3::new(-10.0, -20.0, 5.0), 1080, 1.0),
            Vector2::new(-10.0, 1100.0)
        );
    }
}
