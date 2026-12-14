//! Framed list boundaries, progress, offsets and shared encoder state.
use super::byte_runs::LAYOUTS;
use crate::codecs::prefixed::{read_list, write_list};
use crate::{BitEncode, BitError, BitReader, BitWriter, ErrorKind, Sink, bin, u24};

#[test]
fn only_nonempty_byte_regions_charge_depth_for_integer_runs() {
    use crate::{BitDecode, MAX_DECODE_DEPTH, Source};

    let mut reader = BitReader::new(&[0, 1, 42]);
    *reader.__bnb_depth() = u16::try_from(MAX_DECODE_DEPTH).unwrap();
    assert_eq!(read_list::<_, u8, u8>(&mut reader).unwrap(), [] as [u8; 0]);
    let error = read_list::<_, u8, u8>(&mut reader).unwrap_err();
    assert_eq!((error.kind, error.at), (ErrorKind::TooDeep, 16));
    assert_eq!(u8::decode_vec(&mut reader, 1).unwrap(), [42]);
}

#[test]
fn integer_lists_match_scalar_layouts() {
    for layout in LAYOUTS {
        let values = [0x0123_4567u32, 0x89ab_cdef];
        let mut scalar = BitWriter::with_layout(layout);
        scalar.write(8u16).unwrap();
        for value in values {
            scalar.write(value).unwrap();
        }
        let wire = scalar.into_bytes();
        let mut encoded = BitWriter::with_layout(layout);
        write_list::<_, u16, _>(&values, &mut encoded).unwrap();
        assert_eq!(encoded.into_bytes(), wire);
        let mut r = BitReader::with_layout(&wire, layout);
        assert_eq!(read_list::<_, u16, u32>(&mut r).unwrap(), values);
        assert_eq!(r.remaining_bits(), 0);
    }
}

/// Encode the absolute offset and increment a shared call counter.
struct At;

impl BitEncode for At {
    fn bit_encode<K: Sink>(&self, writer: &mut K) -> Result<(), BitError> {
        let calls = writer.scratch().unwrap().downcast_mut::<usize>().unwrap();
        *calls += 1;
        writer.write(u8::try_from(writer.bit_pos()).unwrap())
    }
}

#[test]
fn list_body_observes_absolute_offsets_and_shared_state_once() {
    let mut writer = BitWriter::new().with_scratch(Box::new(0usize));
    writer.write(0xabu8).unwrap();
    write_list::<_, u16, _>(&[At, At], &mut writer).unwrap();
    assert_eq!(writer.scratch().unwrap().downcast_ref::<usize>(), Some(&2));
    assert_eq!(writer.into_bytes(), [0xab, 0, 2, 24, 32]);
}

#[test]
fn invalid_list_never_commits_a_prefix() {
    let mut writer = BitWriter::new();
    let err = write_list::<_, u8, _>(&[Empty {}], &mut writer).unwrap_err();
    assert!(matches!(err.kind, ErrorKind::NoProgress));
    let err = write_list::<_, u8, _>(&[true], &mut writer).unwrap_err();
    assert!(matches!(err.kind, ErrorKind::NotByteAligned));
    assert_eq!(writer.bit_len(), 0);
    writer.write_bits(0, 1).unwrap();
    assert!(write_list::<_, u8, _>(&[1u8], &mut writer).is_err());
    assert_eq!(writer.bit_len(), 1);
}

/// An item that decodes from no bits.
#[bin(big)]
#[derive(Debug, PartialEq)]
struct Empty {}

#[test]
fn item_that_consumes_nothing_is_an_error_not_an_endless_list() {
    let mut reader = BitReader::new(&[0, 2, 0xaa, 0xbb]);
    let error = read_list::<_, u16, Empty>(&mut reader).unwrap_err();
    assert!(matches!(error.kind, ErrorKind::NoProgress), "{error}");
}

#[test]
fn list_is_read_up_to_its_byte_length_and_no_further() {
    let mut reader = BitReader::new(&[0, 4, 0, 1, 0, 2, 0xff]);
    assert_eq!(read_list::<_, u16, u16>(&mut reader).unwrap(), [1, 2]);
    assert_eq!(reader.read::<u8>().unwrap(), 0xff);
}

#[test]
fn uint24_length_is_three_big_endian_bytes() {
    let mut written = BitWriter::new();
    write_list::<_, u24, _>(&[0x0102_u16, 0x0304], &mut written).unwrap();
    let wire = written.into_bytes();
    assert_eq!(wire, [0, 0, 4, 1, 2, 3, 4]);
    let mut reader = BitReader::new(&wire);
    assert_eq!(
        read_list::<_, u24, u16>(&mut reader).unwrap(),
        [0x0102, 0x0304]
    );
}

#[test]
fn list_too_long_for_its_prefix_is_refused_not_truncated() {
    let items = vec![0_u16; 0x8000];
    let mut writer = BitWriter::new();
    writer.write(5u8).unwrap();
    let err = write_list::<_, u16, _>(&items, &mut writer).unwrap_err();
    assert_eq!(err.at, 8);
    assert!(matches!(
        err.kind,
        ErrorKind::CountOutOfRange {
            count: 65536,
            bits: 16
        }
    ));
    assert_eq!(writer.into_bytes(), [5]);
}
