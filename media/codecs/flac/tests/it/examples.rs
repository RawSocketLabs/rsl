//! The three files that appendix D of RFC 9639 takes apart.

use md5::{Digest, Md5};
use media_flac::{Block, BlockKind, Decoder, Number, Setup};

/// Appendix D.1.1.
const FIRST: &str = "664c6143800000221000100000000f00000f0ac442f0000000013e84b41807dc690307586a3d\
    ad1a2e0ffff869180000bf0358fd03128baa9a";

/// Appendix D.2.1.
const SECOND: &str = "664c614300000022001000100000170000440ac442f000000013d5b0564975e98b8d8b930422\
    757b8103030000120000000000000000000000000000000000100400003a200000007265666572656e6365206c6962\
    464c414320312e332e33203230313930383034010000000e0000005449544c453dd7a9d79cd795d79d810000060000\
    00000000fff86998000f9912086701623d1442998f5df70d6fe00c17caeb21000ee7a77a24a1590c1217b603097b78\
    4faa9a33d285e070ad5b1b4851b4010d99d2cd1a68f1e6b810fff869180102a402c382c40bc14a03ee48dd03b67c13\
    30";

/// Appendix D.3.1.
const THIRD: &str = "664c6143800000221000100000001f00001f07d0007000000018f8f9e396f5cbcfc6dc807f99\
    77906b32fff868020017e944004f6f313d1047d227cb6d090831452bdc2822228057a3";

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
        .collect()
}

/// Decodes the file, checks its checksum and gives the samples of each frame.
fn decode(file: &[u8]) -> Vec<Block> {
    let setup = Setup::read(file).unwrap();
    let mut decoder = Decoder::new(setup.info);
    let mut blocks = Vec::new();
    let mut input = Vec::new();
    let mut rest = &file[setup.size..];
    while !rest.is_empty() {
        let mut block = Block::new();
        let size = decoder.decode_prefix(rest, &mut block).unwrap();
        block.put_md5_input(&mut input);
        blocks.push(block);
        rest = &rest[size..];
    }
    assert_eq!(setup.info.md5.unwrap()[..], Md5::digest(&input)[..]);
    blocks
}

/// Changes each bit after the setup in turn, which the checksums have to notice.
fn check_every_bit(file: &[u8]) {
    let setup = Setup::read(file).unwrap();
    let mut decoder = Decoder::new(setup.info);
    let mut block = Block::new();
    let frame = &file[setup.size..];
    let size = decoder.decode_prefix(frame, &mut block).unwrap();
    for bit in 0..size * 8 {
        let mut damaged = frame[..size].to_vec();
        damaged[bit / 8] ^= 0x80 >> (bit % 8);
        decoder.decode_packet(&damaged, &mut block).unwrap_err();
        assert!(block.is_empty(), "bit {bit}");
        decoder.decode_prefix(&damaged, &mut block).unwrap_err();
        assert!(block.is_empty(), "bit {bit}");
    }
}

#[test]
fn the_first_example() {
    let file = bytes(FIRST);
    let blocks = decode(&file);
    let [block] = &blocks[..] else {
        panic!("{} frames", blocks.len())
    };
    // From tables 36 and 37.
    assert_eq!(
        (block.channel(0), block.channel(1)),
        (&[25_588][..], &[10_416][..])
    );
    assert_eq!(block.channel(2), [0_i32; 0]);
    check_every_bit(&file);
}

#[test]
fn the_second_example() {
    let file = bytes(SECOND);
    let setup = Setup::read(&file).unwrap();
    let kinds: Vec<_> = setup.blocks.iter().map(|block| block.kind).collect();
    let expected = [BlockKind::SeekTable, BlockKind::Comment, BlockKind::Padding];
    assert_eq!(kinds, expected);
    assert!(file[setup.blocks[1].at..].starts_with(b"\x20\0\0\0reference libFLAC"));

    let blocks = decode(&file);
    let sizes: Vec<_> = blocks.iter().map(Block::len).collect();
    assert_eq!(sizes, [16, 3]);
    assert_eq!(blocks[1].header().unwrap().number, Number::Frame(1));
    check_every_bit(&file);
}

#[test]
fn the_third_example() {
    let file = bytes(THIRD);
    let blocks = decode(&file);
    assert_eq!(blocks[0].len(), 24);
    assert_eq!(blocks[0].channel(0)[..3], [0, 79, 111]);
    check_every_bit(&file);
}
