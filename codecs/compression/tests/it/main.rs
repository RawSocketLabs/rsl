//! Tests of the decoders on streams put together at random as RFC 1951 allows, on what flate2 makes, and on some put
//! down by hand, and of the encoders on bytes of many kinds.

mod deflate;
mod encoder;
mod random;
mod stream;
mod zlib;
