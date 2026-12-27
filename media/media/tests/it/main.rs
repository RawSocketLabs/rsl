//! Opens small clips made with ffmpeg, as they are and with a few bytes changed. The expected values are
//! those that ffprobe gives, unless a test says otherwise.

mod clip;
mod codecs;
mod damage;
mod describe;
mod show;
