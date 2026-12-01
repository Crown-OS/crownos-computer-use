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
    let pixel = |value: f64| value.clamp(0.0, f64::from(u32::MAX)) as u32;
    let scaled = |value: i32| f64::from(value) * scale;
    // Every pixel that the scaled box touches is filled: its start edge goes down to a whole
    // pixel and its end edge up.
    let edges = |start: i32, length: i32| {
        let first = pixel(scaled(start.max(0)).floor());
        let end = pixel(scaled(start.saturating_add(length).max(0)).ceil());
        (first, end.saturating_sub(first).max(1))
    };
    let (x, width) = edges(bounds.x, bounds.width);
    let (y, height) = edges(bounds.y, bounds.height);
    Some(PixelBox {
        x,
        y,
        width,
        height,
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
    fn a_box_at_a_fractional_scale_covers_every_pixel_it_touches() {
        let filled = to_pixels(Bounds::new(1, 1, 1, 1), 3, 2);
        assert_eq!(
            filled.map(|pixels| (pixels.x, pixels.y, pixels.width, pixels.height)),
            Some((1, 1, 2, 2))
        );
        let whole = to_pixels(Bounds::new(2, 2, 3, 3), 20, 10);
        assert_eq!(
            whole.map(|pixels| (pixels.x, pixels.y, pixels.width, pixels.height)),
            Some((4, 4, 6, 6))
        );
    }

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
