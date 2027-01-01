//! What values stand for how much light.

use alloc::vec::Vec;

use crate::Error;

/// How values from 0 to 1 stand for light from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Curve {
    /// That of sRGB.
    Screen,

    /// Light is the value to this power.
    Power(f32),

    /// PQ, for HDR. 1 is 10,000 cd/m².
    Quantizer,

    /// HLG, for HDR. 1 is the most that a camera takes in.
    Hybrid,
}

// PQ (`TransferCharacteristics` 16, table 3 of H.273).
const C1: f32 = 107.0 / 128.0;
const C2: f32 = 2413.0 / 128.0;
const C3: f32 = 2392.0 / 128.0;
const M: f32 = 2523.0 / 32.0;
const N: f32 = 1305.0 / 8192.0;

// HLG (`TransferCharacteristics` 18).
const A: f32 = 0.178_832_77;
const B: f32 = 0.284_668_92;
const C: f32 = 0.559_910_7;

impl Curve {
    /// The one that is meant by a number (`TransferCharacteristics`, table 3 of H.273).
    pub(crate) const fn new(number: u8) -> Option<Self> {
        match number {
            // The standards of video say how cameras make values, and leave screens to others. Nearly all programs show
            // video as they show images, so that both have the same values, and so do we.
            1 | 6 | 7 | 11..=15 => Some(Self::Screen),
            4 => Some(Self::Power(2.2)),
            5 => Some(Self::Power(2.8)),
            8 => Some(Self::Power(1.0)),
            16 => Some(Self::Quantizer),
            18 => Some(Self::Hybrid),
            _ => None,
        }
    }

    /// Whether it is for pictures that go beyond the white of others.
    pub(crate) const fn is_hdr(self) -> bool {
        matches!(self, Self::Quantizer | Self::Hybrid)
    }

    /// The light that a value stands for. With numbers of 32 bits, that of PQ would be wrong by 0.00004 near white.
    pub(crate) fn light(self, value: f64) -> f64 {
        match self {
            Self::Screen if value <= 0.040_45 => value / 12.92,
            Self::Screen => libm::pow((value + 0.055) / 1.055, 2.4),
            Self::Power(power) => libm::pow(value, power.into()),
            Self::Quantizer => {
                let [c1, c2, c3, m, n] = [C1, C2, C3, M, N].map(f64::from);
                let root = libm::pow(value, 1.0 / m);
                libm::pow((root - c1).max(0.0) / (c2 - c3 * root), 1.0 / n)
            }
            Self::Hybrid if value <= 0.5 => value * value / 3.0,
            Self::Hybrid => {
                let [a, b, c] = [A, B, C].map(f64::from);
                (libm::exp((value - c) / a) + b) / 12.0
            }
        }
    }

    /// The value for this much light.
    pub(crate) fn value(self, light: f32) -> f32 {
        match self {
            Self::Screen if light <= 0.003_130_8 => light * 12.92,
            Self::Screen => 1.055 * libm::powf(light, 1.0 / 2.4) - 0.055,
            Self::Power(power) => libm::powf(light, 1.0 / power),
            Self::Quantizer => {
                let root = libm::powf(light, N);
                libm::powf((C1 + C2 * root) / (1.0 + C3 * root), M)
            }
            Self::Hybrid if light <= 1.0 / 12.0 => libm::sqrtf(3.0 * light),
            Self::Hybrid => A * libm::logf(12.0 * light - B) + C,
        }
    }
}

/// The light of any value, taken from a table, as each sample of a picture needs it.
pub(crate) struct Lights(Vec<f32>);

impl Lights {
    /// How many steps there are from 0 to 1.
    const STEPS: u16 = 4096;

    pub(crate) fn new(curve: Curve) -> Result<Self, Error> {
        let mut lights = Vec::new();
        lights
            .try_reserve_exact(usize::from(Self::STEPS) + 2)
            .map_err(|_| Error::Memory)?;
        // So that the last value has one after it too, there is one more.
        for step in 0..=Self::STEPS + 1 {
            let value = f64::from(step.min(Self::STEPS)) / f64::from(Self::STEPS);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "the digits that are lost here are not made larger by anything"
            )]
            lights.push(curve.light(value) as f32);
        }
        Ok(Self(lights))
    }

    /// The light of a value. It is that of 0 or 1 if the value is outside.
    pub(crate) fn light(&self, value: f32) -> f32 {
        let place = value.clamp(0.0, 1.0) * f32::from(Self::STEPS);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "it is from 0 to 4096, and what is after the point is added below"
        )]
        let step = place as u16;
        let index = usize::from(step);
        let (low, high) = (self.0[index], self.0[index + 1]);
        low + (high - low) * (place - f32::from(step))
    }
}

#[cfg(test)]
mod tests {
    use super::{Curve, Lights};

    const CURVES: [Curve; 6] = [
        Curve::Screen,
        Curve::Power(2.2),
        Curve::Power(2.8),
        Curve::Power(1.0),
        Curve::Quantizer,
        Curve::Hybrid,
    ];

    #[test]
    fn curves_go_through_known_points() {
        for (curve, value, light) in [
            // IEC 61966-2-1: half of the light is 188 of 255.
            (Curve::Screen, 0.735_357, 0.5),
            (Curve::Screen, 0.02, 0.001_548),
            // BT.2408: 100 and 203 cd/m² are 51% and 58% of PQ, and white in graphics is 75% of HLG.
            (Curve::Quantizer, 0.508_08, 0.01),
            (Curve::Quantizer, 0.580_69, 0.0203),
            (Curve::Hybrid, 0.75, 0.264_96),
            (Curve::Hybrid, 0.5, 1.0 / 12.0),
            (Curve::Power(2.2), 0.5, 0.217_638),
        ] {
            assert!(
                (curve.light(value.into()) - f64::from(light)).abs() < 1e-5,
                "{curve:?} at {value}: {}",
                curve.light(value.into())
            );
            assert!(
                (curve.value(light) - value).abs() < 1e-4,
                "{curve:?} at {light}: {}",
                curve.value(light)
            );
        }
        for curve in CURVES {
            assert!(curve.light(0.0).abs() < 1e-9, "{curve:?}");
            assert!((curve.light(1.0) - 1.0).abs() < 1e-6, "{curve:?}");
        }
    }

    #[test]
    fn the_table_gives_back_every_value() {
        for curve in CURVES {
            let lights = Lights::new(curve).expect("small");
            for value in 0..=u16::MAX {
                let value = f32::from(value) / 65535.0;
                let error = (curve.value(lights.light(value)) - value) * 65535.0;
                // PQ and powers are so flat near 0 that the first steps are too long for them. What is wrong is the light
                // that nobody sees: with PQ, less than a millionth of a candela.
                let most = if value < 0.002 {
                    8.0
                } else if curve == Curve::Quantizer {
                    // Its large power also makes the rounding of 32 bits larger.
                    1.5
                } else {
                    0.5
                };
                assert!(error.abs() < most, "{curve:?} at {value}: {error}");
            }
            assert_eq!(lights.light(-1.0).to_bits(), lights.light(0.0).to_bits());
            assert_eq!(lights.light(2.0).to_bits(), lights.light(1.0).to_bits());
        }
    }
}
