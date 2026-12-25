//! How close a picture is to another.

use jpeg_oracle::Picture;

/// The peak signal to noise ratio over all samples, in decibels. Equal
/// pictures give 99.
pub fn psnr(a: &Picture, b: &Picture) -> f64 {
    let sum: u64 = a
        .samples
        .iter()
        .zip(&b.samples)
        .map(|(&x, &y)| u64::from(x.abs_diff(y)).pow(2))
        .sum();
    if sum == 0 {
        return 99.0;
    }
    10.0 * (255.0 * 255.0 * a.samples.len() as f64 / sum as f64).log10()
}

const WINDOW: usize = 11;

/// The mean structural similarity of the brightness (Wang, Bovik, Sheikh and
/// Simoncelli, 2004): a Gaussian window of 11 by 11 pixels with a deviation of
/// 1.5, at every place it fits. A picture smaller than the window gives 0.
pub fn ssim(a: &Picture, b: &Picture) -> f64 {
    let (width, height) = (a.width, a.height);
    if width < WINDOW || height < WINDOW {
        return 0.0;
    }
    let mut window = [0.0; WINDOW];
    for (at, weight) in window.iter_mut().enumerate() {
        let distance = at as f64 - (WINDOW / 2) as f64;
        *weight = (-distance * distance / (2.0 * 1.5 * 1.5)).exp();
    }
    let sum: f64 = window.iter().sum();
    let window = window.map(|weight| weight / sum);
    let (a, b) = (brightness(a), brightness(b));
    let blurred = |value: &dyn Fn(usize) -> f64| blur(value, width, height, &window);
    let mean_a = blurred(&|at| a[at]);
    let mean_b = blurred(&|at| b[at]);
    let square_a = blurred(&|at| a[at] * a[at]);
    let square_b = blurred(&|at| b[at] * b[at]);
    let product = blurred(&|at| a[at] * b[at]);
    let (c1, c2) = ((0.01_f64 * 255.0).powi(2), (0.03_f64 * 255.0).powi(2));
    let total: f64 = (0..mean_a.len())
        .map(|at| {
            let (ma, mb) = (mean_a[at], mean_b[at]);
            let variances = square_a[at] - ma * ma + square_b[at] - mb * mb;
            let covariance = product[at] - ma * mb;
            (2.0 * ma * mb + c1) * (2.0 * covariance + c2)
                / ((ma * ma + mb * mb + c1) * (variances + c2))
        })
        .sum();
    total / mean_a.len() as f64
}

fn brightness(picture: &Picture) -> Vec<f64> {
    picture
        .samples
        .chunks_exact(3)
        .map(|p| 0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]))
        .collect()
}

/// Weighs the values with the window in both directions, where it fits.
fn blur(
    value: &dyn Fn(usize) -> f64,
    width: usize,
    height: usize,
    window: &[f64; WINDOW],
) -> Vec<f64> {
    let across = width + 1 - WINDOW;
    let mut rows = Vec::with_capacity(across * height);
    let mut row = vec![0.0; width];
    for y in 0..height {
        for (x, sample) in row.iter_mut().enumerate() {
            *sample = value(y * width + x);
        }
        rows.extend(row.windows(WINDOW).map(|samples| {
            let products = samples.iter().zip(window).map(|(s, w)| s * w);
            products.sum::<f64>()
        }));
    }
    let mut out = vec![0.0; across * (height + 1 - WINDOW)];
    for (y, out) in out.chunks_exact_mut(across).enumerate() {
        for (k, weight) in window.iter().enumerate() {
            let from = &rows[(y + k) * across..][..across];
            for (sum, sample) in out.iter_mut().zip(from) {
                *sum += weight * sample;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use jpeg_oracle::Color;

    use super::*;

    fn grey(value: impl Fn(usize) -> u8) -> Picture {
        let (width, height) = (16, 12);
        let samples = (0..width * height).flat_map(|at| [value(at); 3]).collect();
        Picture {
            width,
            height,
            color: Color::Rgb,
            samples,
        }
    }

    #[test]
    fn known_values() {
        let a = grey(|at| (at * 7 % 200) as u8);
        assert_eq!(psnr(&a, &a), 99.0);
        assert!((ssim(&a, &a) - 1.0).abs() < 1e-9);
        let off_by_one = grey(|at| (at * 7 % 200) as u8 + 1);
        assert!((psnr(&a, &off_by_one) - 48.1308).abs() < 1e-3);
        // Flat pictures have no variance, which leaves the first factor:
        // (2 * 100 * 110 + 6.5025) / (100^2 + 110^2 + 6.5025).
        let flat = ssim(&grey(|_| 100), &grey(|_| 110));
        assert!((flat - 0.995_476_4).abs() < 1e-6, "{flat}");
    }
}
