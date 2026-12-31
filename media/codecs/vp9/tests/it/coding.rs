//! Small partitions from a 16 by 16 black clip encoded with libvpx-vp9 at CRF 32.

use media_vp9::{Error, Frame, Header, Headers, ReferenceMode, TransformMode};

pub(super) const KEY: &[u8] = &[
    130, 73, 131, 66, 0, 0, 240, 0, 244, 0, 56, 36, 28, 24, 74, 0, 0, 48, 96, 0, 0, 16, 191, 255,
    253, 72, 140, 0,
];
pub(super) const NEXT: &[u8] = &[134, 0, 64, 146, 152, 0, 80, 0, 0, 3, 32, 0, 0, 66, 64];

fn frame<'a>(h: &mut Headers, bytes: &'a [u8]) -> Frame<'a> {
    let Header::New(f) = h.read(bytes).unwrap() else {
        panic!()
    };
    f
}

#[test]
fn coding_describes_each_new_frame_independently() {
    let (key, next) = {
        let mut headers = Headers::new();
        (frame(&mut headers, KEY), frame(&mut headers, NEXT))
    };
    let inter = next.coding().unwrap();
    assert_eq!(inter.transforms, TransformMode::UpTo8);
    assert_eq!(inter.transforms.maximum(), 8);
    assert_eq!(inter.references, Some(ReferenceMode::Single));
    let first = key.coding().unwrap();
    assert_eq!(first.transforms, TransformMode::UpTo32);
    assert_eq!(first.references, None);
}

#[test]
fn only_the_compressed_header_is_checked_here() {
    let mut headers = Headers::new();
    let mut key = frame(&mut headers, KEY);
    assert_eq!(key.compressed, [96, 0, 0]);
    key.compressed = &[96];
    assert_eq!(key.coding(), Err(Error::Short));
    key.compressed = &[128, 0];
    assert_eq!(key.coding(), Err(Error::Value("marker")));
    key.compressed = &[96, 0, 1];
    assert_eq!(key.coding(), Err(Error::Value("padding")));
    key.compressed = &[96, 0, 0, 0, 0];
    assert!(key.coding().is_ok());
    assert_eq!(headers.slot(0), Some(key.image));
    assert!(frame(&mut headers, NEXT).coding().is_ok());
}
