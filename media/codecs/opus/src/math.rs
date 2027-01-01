//! Arithmetic that `core` does not have.

use core::f64::consts::PI;

/// The cosine of an angle from -2π to 2π.
///
/// Most tables of the decoder are made from it while compiling, so every machine has the same.
pub(crate) const fn cos(angle: f64) -> f64 {
    let angle = if angle > PI { 2.0 * PI - angle } else { angle };
    // The series of an eighth of it, which needs few terms, and then cos 2x = 2 cos² x - 1 three times.
    let part = angle / 8.0;
    let square = part * part;
    let mut value = 1.0 - square / 132.0;
    value = 1.0 - square / 90.0 * value;
    value = 1.0 - square / 56.0 * value;
    value = 1.0 - square / 30.0 * value;
    value = 1.0 - square / 12.0 * value;
    value = 1.0 - square / 2.0 * value;
    let mut times = 0;
    while times < 3 {
        value = 2.0 * value * value - 1.0;
        times += 1;
    }
    value
}

/// The sine of an angle from -3π/2 to 2π.
pub(crate) const fn sin(angle: f64) -> f64 {
    cos(angle - PI / 2.0)
}

/// The nearest `f32`.
#[expect(clippy::cast_possible_truncation, reason = "it is to be rounded")]
pub(crate) const fn single(value: f64) -> f32 {
    value as f32
}

/// A size.
#[expect(clippy::cast_precision_loss, reason = "all are small")]
pub(crate) const fn double(size: usize) -> f64 {
    size as f64
}

/// A small whole number.
#[expect(
    clippy::cast_precision_loss,
    reason = "all have far fewer than 24 bits"
)]
pub(crate) const fn float(value: i32) -> f32 {
    value as f32
}

/// Scales the values so that the sum of their squares is that of `gain` alone. Nothing but zeros stays as it is.
pub(crate) fn normalise(values: &mut [f32], gain: f32) {
    let energy: f32 = values.iter().map(|value| value * value).sum();
    let factor = gain / libm::sqrtf(energy + 1e-15);
    scale(values, factor);
}

/// Multiplies all of them.
pub(crate) fn scale(values: &mut [f32], factor: f32) {
    for value in values {
        *value *= factor;
    }
}
