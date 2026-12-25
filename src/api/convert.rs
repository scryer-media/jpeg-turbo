//! The conversions from one row of RGB8 that finish what the decoder does not
//! convert itself.

/// Turns a row of RGB8 into a row of another form of pixels.
pub(super) type Convert = fn(&[u8], &mut [u8]);

/// To RGBA8, opaque.
pub(super) fn rgb_to_rgba(rgb: &[u8], rgba: &mut [u8]) {
    let (rgb, _) = rgb.as_chunks::<3>();
    let (rgba, _) = rgba.as_chunks_mut::<4>();
    for (to, &[r, g, b]) in rgba.iter_mut().zip(rgb) {
        *to = [r, g, b, 255];
    }
}

/// To grey, with the luma weights that JFIF takes from BT.601, in 16 bits of
/// fraction and rounded.
pub(super) fn rgb_to_gray(rgb: &[u8], gray: &mut [u8]) {
    let (rgb, _) = rgb.as_chunks::<3>();
    for (to, &[r, g, b]) in gray.iter_mut().zip(rgb) {
        let sum = 19_595 * u32::from(r) + 38_470 * u32::from(g) + 7_471 * u32::from(b);
        *to = ((sum + (1 << 15)) >> 16) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::{rgb_to_gray, rgb_to_rgba};

    #[test]
    fn grey_stays_grey() {
        for value in 0..=255 {
            let mut gray = [0];
            rgb_to_gray(&[value; 3], &mut gray);
            assert_eq!(gray, [value]);
        }
    }

    #[test]
    fn alpha_is_opaque() {
        let mut rgba = [0; 8];
        rgb_to_rgba(&[1, 2, 3, 4, 5, 6], &mut rgba);
        assert_eq!(rgba, [1, 2, 3, 255, 4, 5, 6, 255]);
    }
}
