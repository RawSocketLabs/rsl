//! Sequential Vorbis I PCM synthesis for mono and stereo.
//!
//! Setup and synthesis follow the [July 2020 Vorbis I specification](https://xiph.org/vorbis/doc/Vorbis_I_spec.html).
//! Floor 0 and large setup tables are outside the synthesis profile.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod setup;
mod spectral;
mod transform;

pub use setup::Modes;

use alloc::{vec, vec::Vec};
use setup::{Bits, Tables};

/// Failure to initialize or synthesize a Vorbis packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// Synthesis requires a mono or stereo stream.
    Channels,
    /// The block sizes are not valid Vorbis I sizes.
    BlockSize,
    /// The setup is malformed or exceeds the synthesis profile.
    Setup,
    /// An audio packet could not be synthesized.
    Packet,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Channels => "Vorbis synthesis supports mono and stereo",
            Self::BlockSize => "invalid Vorbis block sizes",
            Self::Setup => "invalid or unsupported Vorbis setup (synthesis requires floor 1 and bounded codebooks)",
            Self::Packet => "invalid Vorbis audio packet",
        })
    }
}

impl core::error::Error for Error {}

/// State for one continuous sequence of Vorbis audio packets.
pub struct Decoder {
    /// Block sizes in short, long order.
    sizes: [usize; 2],

    /// Number of channels in Vorbis output order.
    channels: usize,

    /// Audio packet modes.
    modes: Modes,

    /// Spectral synthesis tables.
    tables: Tables,

    /// Windowed right half of the preceding block, in channel order.
    previous: Vec<Vec<f64>>,
}

impl Decoder {
    /// Initializes synthesis from the complete setup packet and identification fields.
    ///
    /// # Errors
    /// Returns an error for invalid identification fields or an unsupported setup.
    pub fn new(setup: &[u8], channels: u8, short: u32, long: u32) -> Result<Self, Error> {
        if !(1..=2).contains(&channels) {
            return Err(Error::Channels);
        }
        if !(64..=8192).contains(&short)
            || !(short..=8192).contains(&long)
            || !short.is_power_of_two()
            || !long.is_power_of_two()
        {
            return Err(Error::BlockSize);
        }
        let mut tables = Tables::default();
        let modes = Modes::parse(setup, channels, Some(&mut tables)).ok_or(Error::Setup)?;
        Ok(Self {
            sizes: [short as usize, long as usize],
            modes,
            tables,
            channels: usize::from(channels),
            previous: Vec::new(),
        })
    }

    /// Synthesizes planar floating-point PCM in Vorbis channel order.
    /// The first packet initializes overlap and has no output.
    ///
    /// # Errors
    /// Returns an error for an invalid audio packet. The preceding overlap is retained.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Vec<Vec<f64>>, Error> {
        self.synthesize(packet).ok_or(Error::Packet)
    }

    fn synthesize(&mut self, packet: &[u8]) -> Option<Vec<Vec<f64>>> {
        let mut bits = Bits {
            bytes: packet,
            at: 0,
        };
        let mode = self.modes.packet_mode(&mut bits)?;
        let long = self.modes.is_long(mode);
        let size = self.sizes[usize::from(long)];
        let mut left = size;
        let mut right = size;
        if long {
            left = self.sizes[bits.read(1)?];
            right = self.sizes[bits.read(1)?];
        }
        let half = size / 2;
        let mapping = &self.tables.mappings[self.tables.mode_maps[mode]];
        let books = &self.tables.books;
        let mut floors = Vec::with_capacity(self.channels);
        for &mux in &mapping.mux {
            match self.tables.floors[mapping.submaps[mux].0].decode(&mut bits, books, half) {
                Some(floor) => floors.push(floor),
                None if bits.exhausted() => {
                    // §4.3.2: a truncated floor packet contributes silence to every channel.
                    return Some(self.silent_block(half));
                }
                None => return None,
            }
        }
        if floors.iter().all(Vec::is_empty) {
            return Some(self.silent_block(half));
        }
        let mut used: Vec<_> = floors.iter().map(|floor| !floor.is_empty()).collect();
        for &(magnitude, angle) in &mapping.coupling {
            let active = used[magnitude] || used[angle];
            used[magnitude] = active;
            used[angle] = active;
        }
        let mut spectrum = vec![vec![0.0; half]; self.channels];
        for (index, &(_, residue)) in mapping.submaps.iter().enumerate() {
            let channels: Vec<_> = (0..self.channels)
                .filter(|&channel| mapping.mux[channel] == index)
                .collect();
            let decoded = self.tables.residues[residue].decode(
                &mut bits,
                books,
                half,
                &channels,
                &used,
                &mut spectrum,
            );
            if decoded.is_none() {
                // §8.6.2: the decoded residue prefix survives end-of-packet.
                if bits.exhausted() {
                    break;
                }
                return None;
            }
        }
        inverse_coupling(&mapping.coupling, &mut spectrum);
        let mut next = Vec::with_capacity(self.channels);
        let mut output = Vec::with_capacity(self.channels);
        let window = transform::window(size, left, right);
        for (channel, (coefficients, floor)) in spectrum.iter_mut().zip(floors).enumerate() {
            let block = if floor.is_empty() {
                vec![0.0; size]
            } else {
                for (coefficient, gain) in coefficients.iter_mut().zip(floor) {
                    *coefficient *= gain;
                }
                let mut block = transform::imdct(coefficients);
                for (sample, gain) in block.iter_mut().zip(&window) {
                    *sample *= gain;
                    if !sample.is_finite() {
                        return None;
                    }
                }
                block
            };
            if let Some(previous) = self.previous.get(channel) {
                let distance = usize::midpoint(previous.len(), half);
                let samples = (0..distance)
                    .map(|i| {
                        let old = previous.get(i).copied().unwrap_or(0.0);
                        let new = (i + half).checked_sub(distance).map_or(0.0, |j| block[j]);
                        old + new
                    })
                    .collect();
                output.push(samples);
            }
            next.push(block[half..].to_vec());
        }
        self.previous = next;
        Some(output)
    }

    /// Emits the preceding overlap against a zero block and retains a zero tail.
    fn silent_block(&mut self, half: usize) -> Vec<Vec<f64>> {
        let mut output =
            core::mem::replace(&mut self.previous, vec![vec![0.0; half]; self.channels]);
        for channel in &mut output {
            channel.resize(usize::midpoint(channel.len(), half), 0.0);
        }
        output
    }
}

/// Uncouples the magnitude and angle channels in reverse mapping order.
fn inverse_coupling(coupling: &[(usize, usize)], spectrum: &mut [Vec<f64>]) {
    for &(magnitude, angle) in coupling.iter().rev() {
        for bin in 0..spectrum[magnitude].len() {
            let m = spectrum[magnitude][bin];
            let a = spectrum[angle][bin];
            let (m, a) = match (m > 0.0, a > 0.0) {
                (true, true) => (m, m - a),
                (true, false) => (m + a, m),
                (false, true) => (m, m + a),
                (false, false) => (m - a, m),
            };
            spectrum[magnitude][bin] = m;
            spectrum[angle][bin] = a;
        }
    }
}

#[cfg(test)]
mod tests;
