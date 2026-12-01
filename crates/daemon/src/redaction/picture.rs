//! Secret boxes of a window filled in its picture.

use crownos_redact::{PixelBox, PixelFormat, RedactError, redact_image};
use crownos_ui_elements::Bounds;
use crownos_window_layer::Picture;

/// `bounds` in the window's logical coordinates as pixels of a picture of
/// `picture_width` pixels of a window `window_width` wide.
fn to_pixels(bounds: Bounds, picture_width: u32, window_width: i32) -> Option<PixelBox> {
    if bounds.is_empty() {
        return None;
    }
    let scale = if window_width > 0 {
        f64::from(picture_width) / f64::from(window_width)
    } else {
        1.0
    };
    // A clamped, non-negative value below u32::MAX: the cast cannot cut it.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let pixels = |value: i32| {
        (f64::from(value.max(0)) * scale)
            .round()
            .clamp(0.0, f64::from(u32::MAX)) as u32
    };
    Some(PixelBox {
        x: pixels(bounds.x),
        y: pixels(bounds.y),
        width: pixels(bounds.width).max(1),
        height: pixels(bounds.height).max(1),
    })
}

/// Fills `secret_bounds` in `picture` with an opaque colour.
pub(crate) fn fill(
    picture: &mut Picture,
    secret_bounds: &[Bounds],
    window_width: i32,
) -> Result<(), RedactError> {
    let boxes: Vec<PixelBox> = secret_bounds
        .iter()
        .filter_map(|bounds| to_pixels(*bounds, picture.width, window_width))
        .collect();
    if boxes.is_empty() {
        return Ok(());
    }
    let stride = picture.width as usize * 4;
    redact_image(
        &mut picture.rgba,
        picture.width,
        picture.height,
        stride,
        PixelFormat::Rgba8,
        &boxes,
    )
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn a_box_scales_with_the_picture_and_its_pixels_are_filled() {
        let mut picture = Picture {
            width: 20,
            height: 20,
            rgba: vec![255; 20 * 20 * 4],
        };
        let secret = Bounds::new(2, 2, 3, 3);
        assert!(fill(&mut picture, &[secret], 10).is_ok());
        let pixel = |x: usize, y: usize| picture.rgba[(y * 20 + x) * 4];
        assert_eq!(pixel(5, 5), crownos_redact::FILL_RGB[0]);
        assert_eq!(pixel(19, 19), 255);
    }
}
