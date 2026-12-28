//! After how many samples a sound repeats itself.

use core::array;

use super::filter::{HISTORY, Lane};
use super::loss::Guess;

/// The longest period that is looked for.
const LONGEST: usize = 720;

/// The shortest one.
const SHORTEST: usize = 100;

/// How many samples are left with half the rate.
const HALF: usize = HISTORY / 2;

/// How often the sound is compared with an earlier one at half the rate.
const PLACES: usize = (LONGEST - SHORTEST) / 2;

/// Where the last samples are at half the rate, which are to be found again before that.
const LAST: usize = LONGEST / 2;

/// What makes the end of a sound the most like an earlier part of it. All channels have the same.
///
/// This looks at a quarter of the samples first, and then at half of them close to the two best places.
pub(super) fn find(lanes: &[Lane]) -> usize {
    let sound = halve(lanes);
    let quarter: [f32; HALF / 2] = array::from_fn(|index| sound[2 * index]);
    let last = &quarter[LAST / 2..];
    let products: [f32; PLACES / 2] = array::from_fn(|place| product(last, &quarter[place..]));
    let near = best(&products, &quarter, last.len()).map(|place| 2 * place);

    let last = &sound[LAST..];
    let products: [f32; PLACES] = array::from_fn(|place| {
        if near.iter().any(|near| near.abs_diff(place) <= 2) {
            product(last, &sound[place..]).max(-1.0)
        } else {
            0.0
        }
    });
    let [place, _] = best(&products, &sound, last.len());
    let start = 2 * place;
    // The products of its neighbours tell on which side of it the best place is.
    let start = match products.get(place.wrapping_sub(1)..=place + 1) {
        Some(&[before, at, after]) if after - before > 0.7 * (at - before) => start - 1,
        Some(&[before, at, after]) if before - after > 0.7 * (at - after) => start + 1,
        _ => start,
    };
    LONGEST - start
}

/// The sum of the products of each two samples, as long as there are two.
pub(super) fn product(one: &[f32], other: &[f32]) -> f32 {
    one.iter()
        .zip(other)
        .fold(0.0, |sum, (one, other)| sum + one * other)
}

pub(super) fn energy(sound: &[f32]) -> f32 {
    product(sound, sound)
}

/// Every second sample of all channels together. Bands that are louder than others are made quieter, so that they don't
/// hide what the others have.
fn halve(lanes: &[Lane]) -> [f32; HALF] {
    let mut sound = [0.0; HALF];
    for lane in lanes {
        let history = lane.history();
        for (index, sound) in sound.iter_mut().enumerate() {
            let middle = 2 * index;
            let before = if index == 0 { 0.0 } else { history[middle - 1] };
            *sound += 0.25 * before + 0.25 * history[middle + 1] + 0.5 * history[middle];
        }
    }

    let mut parts = *Guess::<4>::new(&sound).parts();
    let mut factor = 1.0;
    for part in &mut parts {
        factor *= 0.9;
        *part *= factor;
    }
    // What the guesses leave, and then less of the high sounds.
    let [one, two, three, four] = parts;
    let filter = [
        0.8 - one,
        -two - 0.8 * one,
        -three - 0.8 * two,
        -four - 0.8 * three,
        -0.8 * four,
    ];
    let mut before = [0.0; 5];
    for sound in &mut sound {
        let value = *sound;
        *sound += product(&filter, &before);
        before.copy_within(..4, 1);
        before[0] = value;
    }
    sound
}

/// The best place for what these are the products of, and the second best. The products are divided by how loud the
/// `len` samples from there on are.
fn best(products: &[f32], sound: &[f32], len: usize) -> [usize; 2] {
    let mut best = [(0, -1.0, 0.0), (1, -1.0, 0.0)];
    let mut loudness = 1.0 + energy(&sound[..len]);
    for (place, &product) in products.iter().enumerate() {
        if product > 0.0 {
            // Without the factor, the square could be too large.
            let product = 1e-12 * product;
            let square = product * product;
            let is_better = |(_, other, divisor)| square * divisor > other * loudness;
            if is_better(best[0]) {
                best = [(place, square, loudness), best[0]];
            } else if is_better(best[1]) {
                best[1] = (place, square, loudness);
            }
        }
        let (old, new) = (sound[place], sound[place + len]);
        loudness = (loudness + new * new - old * old).max(1.0);
    }
    best.map(|(place, ..)| place)
}
