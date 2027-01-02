//! Opens Ogg files that are put down here page by page.

use std::fs::OpenOptions;
use std::iter;

use media::media_ogg::{ErrorKind as Unreadable, Reason};
use media::media_opus::Error as OpusFault;
use media::media_types::{Clock, Span};
use media::{
    Codec, Coverage, ErrorKind, Fault, Format, FrameRate, Kind, Length, Moment, Note, Ogg,
    OggFault, Source, Stored, Track,
};

use proptest::prelude::*;

use crate::clip::Clip;
use crate::plan::Folder;

/// The first packet of the page started on the one before.
pub(crate) const GOES_ON: u8 = 1;
pub(crate) const FIRST: u8 = 2;
pub(crate) const LAST: u8 = 4;

/// What a page says if no packet ends on it.
pub(crate) const NEVER: u64 = u64::MAX;

/// Samples that [`PACKET`] lasts, and those at the start that [`head`] says not to play.
pub(crate) const LONG: u64 = 960;
const SKIP: u64 = 312;

/// An Opus packet with one empty frame of 20 ms.
pub(crate) const PACKET: &[u8] = &[0xF8];

pub(crate) type Packets<'a> = &'a [&'a [u8]];

/// A page of stream 7 with these packets, all of them whole.
pub(crate) fn page(flags: u8, number: u32, position: u64, packets: &[&[u8]]) -> Vec<u8> {
    page_of(7, flags, number, position, packets)
}

pub(crate) fn page_of(
    serial: u32,
    flags: u8,
    number: u32,
    position: u64,
    packets: &[&[u8]],
) -> Vec<u8> {
    let sizes = packets.iter().flat_map(|packet| {
        let rest = u8::try_from(packet.len() % 255).expect("less than 255");
        iter::repeat_n(255, packet.len() / 255).chain([rest])
    });
    raw(
        serial,
        flags,
        number,
        position,
        &sizes.collect::<Vec<_>>(),
        &packets.concat(),
    )
}

/// A page whose segments are these.
pub(crate) fn raw(
    serial: u32,
    flags: u8,
    number: u32,
    position: u64,
    sizes: &[u8],
    body: &[u8],
) -> Vec<u8> {
    let count = u8::try_from(sizes.len()).expect("at most 255 segments");
    let mut page = [b"OggS\0", &[flags][..], &position.to_le_bytes()].concat();
    page.extend([serial.to_le_bytes(), number.to_le_bytes(), [0; 4]].concat());
    page.push(count);
    page.extend([sizes, body].concat());
    let mut sum = 0_u32;
    for &byte in &page {
        sum ^= u32::from(byte) << 24;
        for _ in 0..8 {
            sum = (sum << 1) ^ ((sum >> 31) * 0x04C1_1DB7);
        }
    }
    page[22..26].copy_from_slice(&sum.to_le_bytes());
    page
}

/// How a stereo stream of Opus starts.
pub(crate) fn head() -> Vec<u8> {
    let skip = u16::try_from(SKIP).expect("small").to_le_bytes();
    let rate = 44_100_u32.to_le_bytes();
    [b"OpusHead\x01\x02", &skip[..], &rate, &[0, 0, 0]].concat()
}

pub(crate) fn tags() -> Vec<u8> {
    [&b"OpusTags"[..], &[0; 8]].concat()
}

/// The two pages with them, which have 47 and 44 bytes.
fn headers() -> Vec<u8> {
    [page(FIRST, 0, 0, &[&head()]), page(0, 1, 0, &[&tags()])].concat()
}

/// A page of Opus: flags, position and number of packets.
pub(crate) type Leaf = (u8, u64, usize);

/// A file of Opus, with these pages after the headers.
pub(crate) fn opus(pages: &[Leaf]) -> Clip {
    let pages = (2..).zip(pages).map(|(number, &(flags, position, count))| {
        page(flags, number, position, &vec![PACKET; count])
    });
    Clip([headers(), pages.collect::<Vec<_>>().concat()].concat())
}

/// Two pages with two packets each.
pub(crate) fn plain() -> Clip {
    opus(&[(0, 2 * LONG, 2), (LAST, 4 * LONG, 2)])
}

/// Where the first page with sound is.
pub(crate) const SOUND: u64 = 47 + 44;

fn damage(at: u64, kind: OggFault) -> Note {
    Note::Damaged(Fault::Ogg { at, kind })
}

fn not_read(name: &str, at: u64) -> Note {
    Note::NotRead {
        name: name.into(),
        at,
        count: 1,
    }
}

#[track_caller]
fn open(clip: &Clip) -> Source {
    let source = clip.open().expect("it opens");
    assert_eq!(source.format(), Format::Ogg);
    source
}

fn stored(source: &Source) -> &Ogg {
    let Stored::Ogg(ogg) = source.stored() else {
        panic!("not Ogg");
    };
    ogg
}

fn only(source: &Source) -> &Track {
    let [track] = source.tracks() else {
        panic!("not one track");
    };
    track
}

/// Samples a second, channels, and bits of a sample.
fn sound(track: &Track) -> Option<(f64, u32, Option<u32>)> {
    let sound = track.setups[0].sound?;
    Some((sound.rate?, sound.channels, sound.bits))
}

/// Ticks of a second with `rate` of them.
fn span(ticks: u64, rate: u32) -> Length {
    let clock = Clock::per_second(rate);
    Length::Declared(Span::new(ticks, clock))
}

/// Opus counts 48,000 whatever it was made of.
fn start(ticks: i64) -> Moment {
    Moment::new(ticks, Clock::per_second(48_000))
}

#[test]
fn a_file_of_opus() {
    let source = open(&plain());
    let track = only(&source);
    assert_eq!((track.index, track.kind), (0, Kind::Audio));
    let [setup] = &track.setups[..] else {
        panic!("not one setup");
    };
    assert_eq!(
        (setup.codec, &setup.stored_name[..], &setup.codec_string),
        (Codec::Opus, "OpusHead", &Some("opus".into()))
    );
    assert_eq!(sound(track), Some((48_000.0, 2, None)));
    assert_eq!(track.length, Some(span(4 * LONG - SKIP, 48_000)));
    assert_eq!(source.length(), track.length);
    // The second page with sound is not needed, but for its position at the end.
    let at = SOUND + 27 + 2 + 2;
    assert_eq!(source.coverage(), &Coverage::UpTo { at });
    assert_eq!(source.notes(), [not_read("OpusTags", 47 + 28)]);
    let [stream] = &stored(&source).streams[..] else {
        panic!("not one stream");
    };
    assert_eq!((stream.stream.serial, stream.stream.at), (7, 0));
    assert_eq!(stream.first, head());
    assert!(stream.end.expect("it has one").is_last);

    let folder = Folder::with("a.opus", &plain());
    let text = folder.open("a.opus").to_string();
    let (_, text) = text.split_once("a.opus").expect("its name");
    assert_eq!(
        text,
        "  Ogg  0:00.074  153 bytes  17 kb/s
  0  audio  Opus  48000 Hz, 2 channels  0:00.074
the frames were not read: lengths and rates are what the file says
not read: OpusTags at byte 75
"
    );
}

/// The positions of pages say when they end, and so the packets before count back from there.
#[test]
fn how_long_opus_plays() {
    let long = 1_000_000;
    let cases: [(&str, &[Leaf], i64, u64); 7] = [
        ("whole", &[(0, 1920, 2), (LAST, 3840, 2)], 0, 3840),
        ("trimmed", &[(0, 1920, 2), (LAST, 3000, 2)], 0, 3000),
        ("one page", &[(LAST, 1920, 2)], 0, 1920),
        ("one page, trimmed", &[(LAST, 1000, 2)], 0, 1000),
        (
            "an empty last page",
            &[(0, 1920, 2), (LAST, 1920, 0)],
            0,
            1920,
        ),
        ("without its end", &[(0, 1920, 2), (0, 3840, 2)], 0, 3840),
        // Internet radio starts somewhere.
        (
            "a part of a longer one",
            &[(0, long + 1920, 2), (LAST, long + 3840, 2)],
            1_000_000,
            3840,
        ),
    ];
    for (name, pages, first, length) in cases {
        let source = open(&opus(pages));
        let track = only(&source);
        assert_eq!(stored(&source).streams[0].start, Some(first), "{name}");
        // What plays first is the start of a file.
        assert_eq!(track.start, Some(start(0)), "{name}");
        assert_eq!(track.length, Some(span(length - SKIP, 48_000)), "{name}");
        let is_last = stored(&source).streams[0].end.map(|end| end.is_last);
        assert_eq!(is_last, Some(name != "without its end"), "{name}");
        let mut expected = vec![not_read("OpusTags", 75)];
        if name == "without its end" {
            expected.insert(0, Note::NoEnd { track: 0 });
        }
        assert_eq!(source.notes(), expected, "{name}");
    }

    // There has to be some, and a page to say when.
    for pages in [&[][..], &[(0, NEVER, 0)], &[(LAST, 0, 0)]] {
        let source = open(&opus(pages));
        let track = only(&source);
        assert_eq!((track.start, track.length), (None, None), "{pages:?}");
    }
}

/// More than there is time for before the first position. It is all there, so it plays.
#[test]
fn a_position_that_is_too_early() {
    let source = open(&opus(&[(0, 1000, 2), (LAST, 2920, 2)]));
    let track = only(&source);
    assert_eq!(stored(&source).streams[0].start, Some(1000 - 1920));
    assert_eq!(
        (track.start, track.length),
        (Some(start(0)), Some(span(3840 - SKIP, 48_000)))
    );
    assert_eq!(source.notes()[0], damage(SOUND, OggFault::Position));
}

/// RFC 7845, section 4.5, calls such streams invalid. They are described as far as that goes.
#[test]
fn positions_that_are_impossible() {
    let below = 5000_u64.wrapping_neg();
    let second = SOUND + 27 + 2 * 2;
    let cases: [(&str, &[Leaf], u64, _, _); 5] = [
        // Less than what is not to be played.
        (
            "nothing to hear",
            &[(LAST, SKIP - 1, 1)],
            SOUND,
            Some(0),
            Some(0),
        ),
        (
            "nothing to hear on a later page",
            &[(0, 100 + LONG, 1), (LAST, 99 + SKIP, 1)],
            SOUND + 29,
            Some(100),
            Some(0),
        ),
        (
            "an end before the start",
            &[(0, 100_000, 2), (LAST, 5000, 2)],
            second,
            Some(100_000 - 2 * 960),
            None,
        ),
        ("below zero", &[(LAST, below, 2)], SOUND, None, None),
        (
            "below zero at the end",
            &[(0, 1920, 2), (LAST, below, 2)],
            second,
            Some(0),
            None,
        ),
    ];
    for (name, pages, at, first, ticks) in cases {
        let source = open(&opus(pages));
        assert_eq!(stored(&source).streams[0].start, first, "{name}");
        let length = ticks.map(|ticks| span(ticks, 48_000));
        assert_eq!(only(&source).length, length, "{name}");
        let expected = [damage(at, OggFault::Position), not_read("OpusTags", 75)];
        assert_eq!(source.notes(), expected, "{name}");
    }

    // Exactly nothing is left, or it was cut off before that. Neither is wrong.
    let source = open(&opus(&[(LAST, SKIP, 1)]));
    assert_eq!(only(&source).length, Some(span(0, 48_000)));
    assert_eq!(source.notes(), [not_read("OpusTags", 75)]);
    let source = open(&opus(&[(0, 120, 1)]));
    let expected = [
        damage(SOUND, OggFault::Position),
        Note::NoEnd { track: 0 },
        not_read("OpusTags", 75),
    ];
    assert_eq!(source.notes(), expected);
}

/// With a picture in them they are long. A page in the middle that is damaged is one thing to say, and one that is
/// not there at all is another.
#[test]
fn tags_that_go_over_pages() {
    let long = [&tags()[..], &[0; 1000]].concat();
    let (first, rest) = long.split_at(510);
    let (second, third) = rest.split_at(255);
    let whole = || {
        vec![
            page(FIRST, 0, 0, &[&head()]),
            raw(7, 0, 1, NEVER, &[255, 255], first),
            raw(7, GOES_ON, 2, NEVER, &[255], second),
            raw(7, GOES_ON, 3, 0, &[251], third),
            page(LAST, 4, 1920, &[PACKET, PACKET]),
        ]
    };
    let source = open(&Clip(whole().concat()));
    assert_eq!(source.notes(), [not_read("OpusTags", 47 + 29)]);
    for place in [1, 2, 3] {
        let mut pages = whole();
        let at = pages[..place].concat().len() as u64;
        let size = pages[place].len() as u64;
        pages[place][100] ^= 1;
        let source = open(&Clip(pages.concat()));
        let reason = Reason::Checksum;
        let expected = [damage(at, OggFault::Skipped { size, reason })];
        assert_eq!(source.notes(), expected, "{place}");
        assert_eq!(only(&source).length, Some(span(1920 - SKIP, 48_000)));

        let sound = pages[..4].concat().len() as u64 - size + 29;
        pages.remove(place);
        let source = open(&Clip(pages.concat()));
        assert_eq!(source.notes(), [damage(sound, OggFault::NoTags)], "{place}");
    }
}

/// Its pages are passed over, and the other stream is described as if they weren't there.
#[test]
fn a_stream_whose_first_page_is_damaged() {
    let one = stream(1, &[&head(), &tags()], 2 * LONG, &[PACKET, PACKET]);
    let mut two = stream(2, &[&head(), &tags()], LONG, &[PACKET]);
    two[0][30] ^= 1;
    let pages = [&one[0], &two[0], &one[1], &two[1], &one[2], &two[2]];
    let pages = pages.map(Clone::clone).concat();
    let source = open(&Clip(pages));
    assert!(!stored(&source).has_more_files);
    assert_eq!(only(&source).length, Some(span(2 * LONG - SKIP, 48_000)));
    let skipped = |size, reason| OggFault::Skipped { size, reason };
    let expected = [
        damage(47, skipped(47, Reason::Checksum)),
        damage(47 + 47 + 44, skipped(44, Reason::NoStream)),
        not_read("OpusTags", 47 + 47 + 28),
    ];
    assert_eq!(source.notes(), expected);
}

/// A packet that goes over pages counts for the one it ends on.
#[test]
fn a_first_packet_over_three_pages() {
    let part = [&[0xF8][..], &[0; 254]].concat();
    let pages = [
        headers(),
        raw(7, 0, 2, NEVER, &[255], &part),
        raw(7, GOES_ON, 3, NEVER, &[255], &part),
        raw(7, GOES_ON | LAST, 4, 2 * LONG, &[1, 1], &[0, 0xF8]),
    ];
    let source = open(&Clip(pages.concat()));
    assert_eq!(stored(&source).streams[0].start, Some(0));
    assert_eq!(only(&source).length, Some(span(2 * LONG - SKIP, 48_000)));
    assert_eq!(source.notes(), [not_read("OpusTags", 75)]);
}

/// The rest of the file is still described.
#[test]
fn damaged_opus() {
    let notes = |pages: &[Vec<u8>]| {
        let source = open(&Clip(pages.concat()));
        let track = only(&source);
        assert_eq!(track.setups[0].codec, Codec::Opus);
        (source.notes().to_vec(), track.start, track.length)
    };
    let first = |head: &[u8]| page(FIRST, 0, 0, &[head]);
    let tags = || page(0, 1, 0, &[&tags()]);
    let sound = |number, packets: &[&[u8]]| page(LAST, number, 1920, packets);
    let two = || sound(2, &[PACKET, PACKET]);
    let length = || Some(span(1920 - SKIP, 48_000));

    // It ends too early to know anything.
    let (found, begins, lasts) = notes(&[first(b"OpusHead"), tags(), two()]);
    let expected = [damage(0, OggFault::Header), not_read("OpusTags", 36 + 28)];
    assert_eq!((&found[..], begins, lasts), (&expected[..], None, None));

    // The second packet is sound.
    let (found, begins, lasts) = notes(&[first(&head()), sound(1, &[PACKET, PACKET])]);
    let expected = [damage(47 + 29, OggFault::NoTags)];
    assert_eq!((&found[..], begins), (&expected[..], Some(start(0))));
    assert_eq!(lasts, length());

    // The page with the tags is damaged, so they are not missing. That is one thing to say, not two.
    let mut broken = tags();
    broken[40] ^= 1;
    let (found, begins, lasts) = notes(&[first(&head()), broken, two()]);
    let skipped = OggFault::Skipped {
        size: 44,
        reason: Reason::Checksum,
    };
    assert_eq!(found, [damage(47, skipped)]);
    assert_eq!((begins, lasts), (Some(start(0)), length()));

    // One that says it has several frames, but not how many. How long it lasts is anybody's guess.
    let (found, ..) = notes(&[first(&head()), tags(), sound(2, &[&[0xFB], PACKET])]);
    let fault = OggFault::Packet(OpusFault::Short);
    assert_eq!(found[0], damage(SOUND + 29, fault));
}

/// The version of the header counts, as RFC 7845 says, and a family of channels that nobody knows is no damage.
#[test]
fn opus_of_a_kind_that_is_not_known() {
    for (at, value) in [(8, 0x10), (18, 3)] {
        let mut head = head();
        head[at] = value;
        let pages = [page(FIRST, 0, 0, &[&head]), page(LAST, 1, 960, &[PACKET])];
        let source = open(&Clip(pages.concat()));
        let setup = &only(&source).setups[0];
        assert_eq!((setup.codec, setup.sound), (Codec::Opus, None), "{at}");
        assert_eq!(source.notes(), [], "{at}");
    }
}

#[test]
fn a_file_that_ends_early() {
    let clip = plain();
    // In its last page. The end is that of the page before.
    let source = open(&Clip(clip.0[..clip.0.len() - 1].to_vec()));
    assert_eq!(only(&source).length, Some(span(2 * LONG - SKIP, 48_000)));
    let end = stored(&source).streams[0].end.expect("it has one");
    assert_eq!((end.position, end.is_last), (2 * LONG, false));
    // It is not looked at, so nobody can say that it is damaged. But the end is missing.
    let expected = [Note::NoEnd { track: 0 }, not_read("OpusTags", 75)];
    assert_eq!(source.notes(), expected);
    let text = source.to_string();
    assert!(text.contains("\nno end: track 0 does not say"), "{text}");

    // In the first one with sound.
    let source = open(&Clip(
        clip.0[..usize::try_from(SOUND).unwrap() + 28].to_vec(),
    ));
    let skipped = OggFault::Skipped {
        size: 28,
        reason: Reason::Truncated,
    };
    assert_eq!(source.notes()[0], damage(SOUND, skipped));
    assert_eq!(source.coverage(), &Coverage::Whole);

    // Before anything can be known of it.
    let error = Clip(clip.0[..40].to_vec()).open().expect_err("no stream");
    let ErrorKind::NoTrackList(Fault::Ogg { kind, .. }) = error.kind else {
        panic!("{error:?}");
    };
    assert_eq!(kind, OggFault::Unreadable(Unreadable::NoStream));
}

/// Only the first is described, and nobody can say how long that is without reading all of it.
#[test]
fn files_that_were_joined() {
    // The second has another number, or the same.
    for serial in [8, 7] {
        let second = [
            page_of(serial, FIRST, 0, 0, &[&head()]),
            page_of(serial, 0, 1, 0, &[&tags()]),
            page_of(serial, LAST, 2, LONG, &[PACKET]),
        ];
        let source = open(&Clip([plain().0, second.concat()].concat()));
        let track = only(&source);
        assert_eq!((track.start, track.length), (Some(start(0)), None));
        let expected = [Note::MoreFiles, not_read("OpusTags", 75)];
        assert_eq!(source.notes(), expected);
        assert!(stored(&source).has_more_files);
        let text = source.to_string();
        let line = "not read: all files after the first in this one\n";
        assert!(text.contains(line), "{text}");
    }

    // The second starts before there was sound in the first.
    let source = open(&Clip([headers(), plain().0].concat()));
    assert_eq!(only(&source).start, None);
    assert_eq!(source.notes()[0], Note::MoreFiles);
}

/// A first packet of Vorbis with blocks of 256 and 2048 samples.
pub(crate) fn vorbis(rate: u32) -> Vec<u8> {
    let fields = [&[0; 4][..], &[1], &rate.to_le_bytes(), &[0; 12]].concat();
    [b"\x01vorbis", &fields[..], &[0xB8, 1]].concat()
}

/// One scalar codebook, a floor 1 with no partitions, a residue with no books,
/// one mapping, and one mode for each block size.
pub(crate) fn vorbis_setup() -> Vec<u8> {
    vorbis_setup_with_floors(1)
}

/// A setup with enough floor definitions can span pages without changing its modes.
fn vorbis_setup_with_floors(floors: u32) -> Vec<u8> {
    vorbis_setup_with_book(floors, 1, &[(1, 0), (1, 0), (5, 0)])
}

/// Builds setup with caller-supplied codeword length fields.
fn vorbis_setup_with_book(floors: u32, entries: u32, lengths: &[(usize, u32)]) -> Vec<u8> {
    let mut packet = b"\x05vorbis".to_vec();
    let mut at = packet.len() * 8;
    let mut put = |width, value: u32| {
        for bit in 0..width {
            if at.is_multiple_of(8) {
                packet.push(0);
            }
            packet[at / 8] |= u8::from(value & (1 << bit) != 0) << (at % 8);
            at += 1;
        }
    };
    for (width, value) in [(8, 0), (24, 0x56_43_42), (16, 1), (24, entries)] {
        put(width, value);
    }
    for &(width, value) in lengths {
        put(width, value);
    }
    for (width, value) in [
        // Scalar codebook, one time transform, and the floor count.
        (4, 0),
        // One time transform and the floor count.
        (6, 0),
        (16, 0),
        (6, floors - 1),
    ] {
        put(width, value);
    }
    for _ in 0..floors {
        // Floor 1 with no partitions.
        for (width, value) in [(16, 1), (5, 0), (2, 0), (4, 8)] {
            put(width, value);
        }
    }
    for (width, value) in [
        // One residue, covering no bins, with one classification and no stage books.
        (6, 0),
        (16, 0),
        (24, 0),
        (24, 0),
        (24, 0),
        (6, 0),
        (8, 0),
        (4, 0),
        // One mapping, no coupling, one implicit submap, floor and residue zero.
        (6, 0),
        (16, 0),
        (1, 0),
        (1, 0),
        (2, 0),
        (24, 0),
        // Two modes, differing only in block size, and the framing bit.
        (6, 1),
        (1, 0),
        (16, 0),
        (16, 0),
        (8, 0),
        (1, 1),
        (16, 0),
        (16, 0),
        (8, 0),
        (1, 1),
    ] {
        put(width, value);
    }
    packet
}

#[test]
fn vorbis_packet_modes_determine_initial_offset() {
    let identification = vorbis(44_100);
    let setup = vorbis_setup();
    // A short and a long block contribute (256 + 2048) / 4 = 576 samples.
    // The third, short block would add another 576, but the end trims 76.
    for (position, offset, length) in [(500, -76, 1000), (676, 100, 1076)] {
        let mut pages = stream(1, &[&identification, b"\x03vorbis", &setup], 0, &[]);
        pages[3] = page_of(1, 0, 3, position, &[&[0], &[2]]);
        pages.push(page_of(1, LAST, 4, position + 500, &[&[0]]));
        let source = open(&Clip(pages.concat()));
        assert_eq!(stored(&source).streams[0].start, Some(offset));
        assert_eq!(only(&source).length, Some(span(length, 44_100)));
        assert_eq!(source.notes().len(), 1);
    }
}

/// Named codebook fixture with an entry count and packed length fields.
type VorbisBook<'a> = (&'a str, u32, &'a [(usize, u32)]);

#[test]
fn vorbis_rejects_invalid_codeword_lengths() {
    let identification = vorbis(44_100);
    let cases: &[VorbisBook<'_>] = &[
        (
            "dense oversubscribed",
            3,
            &[(1, 0), (1, 0), (5, 0), (5, 0), (5, 0)],
        ),
        ("dense incomplete", 2, &[(1, 0), (1, 0), (5, 1), (5, 1)]),
        ("empty sparse", 2, &[(1, 0), (1, 1), (1, 0), (1, 0)]),
        (
            "sparse long singleton",
            2,
            &[(1, 0), (1, 1), (1, 0), (1, 1), (5, 1)],
        ),
        ("ordered oversubscribed", 3, &[(1, 1), (5, 0), (2, 3)]),
        ("ordered incomplete", 2, &[(1, 1), (5, 1), (2, 2)]),
        ("ordered count overrun", 2, &[(1, 1), (5, 0), (2, 3)]),
        (
            "ordered length overrun",
            2,
            &[(1, 1), (5, 31), (2, 1), (1, 1)],
        ),
    ];
    for &(name, entries, lengths) in cases {
        let setup = vorbis_setup_with_book(1, entries, lengths);
        let headers: Packets = &[&identification, b"\x03vorbis", &setup];
        let source = open(&Clip(stream(1, headers, 500, &[&[0], &[2]]).concat()));
        assert_eq!(only(&source).length, None, "{name}");
        assert!(
            source.notes().iter().any(|note| {
                matches!(
                    note,
                    Note::Damaged(Fault::Ogg {
                        kind: OggFault::VorbisSetup,
                        ..
                    })
                )
            }),
            "{name}"
        );
    }
}

#[test]
fn vorbis_accepts_valid_codeword_lengths() {
    let identification = vorbis(44_100);
    let mut deep = vec![(1, 1), (5, 0)];
    for remaining in (3u32..=33).rev() {
        deep.push((remaining.bit_width() as usize, 1));
    }
    deep.push((2, 2));
    let cases: &[VorbisBook<'_>] = &[
        ("dense singleton", 1, &[(1, 0), (1, 0), (5, 0)]),
        (
            "dense unordered",
            3,
            &[(1, 0), (1, 0), (5, 1), (5, 0), (5, 1)],
        ),
        (
            "sparse singleton",
            2,
            &[(1, 0), (1, 1), (1, 0), (1, 1), (5, 0)],
        ),
        (
            "sparse complete",
            3,
            &[(1, 0), (1, 1), (1, 1), (5, 0), (1, 0), (1, 1), (5, 0)],
        ),
        ("ordered gap", 4, &[(1, 1), (5, 0), (3, 0), (3, 4)]),
        ("ordered depth 32", 33, &deep),
        (
            "ordered large run",
            1 << 23,
            &[(1, 1), (5, 22), (24, 1 << 23)],
        ),
    ];
    for &(name, entries, lengths) in cases {
        let setup = vorbis_setup_with_book(1, entries, lengths);
        let headers: Packets = &[&identification, b"\x03vorbis", &setup];
        let source = open(&Clip(stream(1, headers, 500, &[&[0], &[2]]).concat()));
        assert_eq!(only(&source).length, Some(span(500, 44_100)), "{name}");
    }
}

#[test]
fn vorbis_without_timing_evidence_has_unknown_length() {
    let identification = vorbis(44_100);
    let setup = vorbis_setup();
    let cases: [(Packets, Packets, OggFault); 3] = [
        (&[&identification], &[&[0], &[0]], OggFault::VorbisSetup),
        (
            &[&identification, b"\x03vorbis", &setup[..setup.len() - 1]],
            &[&[0], &[0]],
            OggFault::VorbisSetup,
        ),
        (
            &[&identification, b"\x03vorbis", &setup],
            &[&[0], &[]],
            OggFault::VorbisBlock,
        ),
    ];
    for (headers, audio, fault) in cases {
        let source = open(&Clip(stream(1, headers, 100, audio).concat()));
        assert_eq!(stored(&source).streams[0].start, None, "{fault:?}");
        assert_eq!(only(&source).length, None, "{fault:?}");
        assert!(
            source.notes().iter().any(|note| {
                matches!(note, Note::Damaged(Fault::Ogg { kind, .. }) if *kind == fault)
            }),
            "{:?}",
            source.notes()
        );
    }
}

#[test]
fn vorbis_setup_can_span_pages_but_has_a_size_limit() {
    let identification = vorbis(44_100);
    let setup = vorbis_setup_with_floors(64);
    for oversized in [false, true] {
        let mut pages = stream(1, &[&identification, b"\x03vorbis"], 0, &[]);
        let body = if oversized {
            let mut padded = setup.clone();
            padded.resize(255 * 255, 0);
            padded
        } else {
            setup[..255].to_vec()
        };
        let at: usize = pages[..2].iter().map(Vec::len).sum();
        pages[2] = raw(1, 0, 2, NEVER, &vec![255; body.len() / 255], &body);
        let mut number = 3;
        if oversized {
            for _ in 0..16 {
                pages.push(raw(1, GOES_ON, number, NEVER, &[255; 255], &body));
                number += 1;
            }
        }
        pages.push(page_of(1, GOES_ON, number, 0, &[&setup[255..]]));
        pages.push(page_of(1, LAST, number + 1, 500, &[&[0], &[2]]));
        let source = open(&Clip(pages.concat()));
        let length = (!oversized).then(|| span(500, 44_100));
        assert_eq!(only(&source).length, length);
        if oversized {
            assert!(
                source
                    .notes()
                    .contains(&damage((at + 27 + 255) as u64, OggFault::VorbisSetup))
            );
        } else {
            assert_eq!(source.notes().len(), 1);
        }
    }
}

#[test]
fn vorbis_cannot_anchor_after_losing_an_audio_page() {
    let identification = vorbis(44_100);
    let setup = vorbis_setup();
    let mut pages = stream(1, &[&identification, b"\x03vorbis", &setup], 0, &[]);
    pages[3] = page_of(1, 0, 3, 0, &[&[0]]);
    let at: usize = pages.iter().map(Vec::len).sum();
    pages.push(page_of(1, LAST, 5, 500, &[&[0], &[2]]));
    let source = open(&Clip(pages.concat()));
    assert_eq!(stored(&source).streams[0].start, None);
    assert_eq!(only(&source).length, None);
    assert!(
        source
            .notes()
            .contains(&damage(at as u64, OggFault::Position))
    );
}

#[test]
fn vorbis_priming_packet_cannot_anchor_a_positive_granule() {
    let identification = vorbis(44_100);
    let setup = vorbis_setup();
    let headers: Packets = &[&identification, b"\x03vorbis", &setup];
    for (position, packets, length) in [
        (100, &[&[0][..]][..], None),
        (0, &[&[0][..]][..], Some(span(0, 44_100))),
        (500, &[&[0][..], &[2][..]][..], Some(span(500, 44_100))),
    ] {
        let pages = stream(1, headers, position, packets);
        let at: usize = pages[..3].iter().map(Vec::len).sum();
        let source = open(&Clip(pages.concat()));
        assert_eq!(only(&source).length, length);
        assert_eq!(stored(&source).streams[0].start, length.map(|_| 0));
        assert_eq!(
            source
                .notes()
                .contains(&damage(at as u64, OggFault::Position)),
            length.is_none()
        );
    }

    let mut pages = stream(1, headers, 0, &[]);
    pages[3] = page_of(1, 0, 3, 0, &[&[0]]);
    pages.push(page_of(1, LAST, 4, 676, &[&[2]]));
    let source = open(&Clip(pages.concat()));
    assert_eq!(stored(&source).streams[0].start, Some(100));
    assert_eq!(only(&source).length, Some(span(576, 44_100)));
}

/// A first packet of FLAC with blocks of 4096 samples: 44,100 of 16 bits for one channel.
pub(crate) fn flac() -> Vec<u8> {
    let sizes = [&[0x10, 0, 0x10, 0][..], &[0; 6]].concat();
    // 20 bits of rate, three of channels less one, five of bits less one, and 36 for the number of samples.
    let sound = (44_100_u64 << 44) | (15 << 36);
    let info = [&sizes[..], &sound.to_be_bytes(), &[0; 16]].concat();
    [b"\x7FFLAC\x01\0\0\x01fLaC\0\0\0\x22", &info[..]].concat()
}

fn speex() -> Vec<u8> {
    let version = [&b"1.2.0"[..], &[0; 15]].concat();
    let numbers = [1_u32, 80, 16_000, 1, 4, 1, u32::MAX, 320, 0, 1, 0, 0, 0];
    let numbers = numbers.map(u32::to_le_bytes).concat();
    [b"Speex   ", &version[..], &numbers].concat()
}

/// 320 by 180 pixels to show, of 320 by 192, at 29.97 a second.
pub(crate) fn theora() -> Vec<u8> {
    let sizes = [0, 20, 0, 12, 0, 1, 0x40, 0, 0, 180, 0, 0];
    let rate = [30_000_u32, 1001].map(u32::to_be_bytes).concat();
    [b"\x80theora\x03\x02\x01", &sizes[..], &rate, &[0; 12]].concat()
}

fn vp8() -> Vec<u8> {
    let sizes = [1, 0x40, 0, 180, 0, 0, 1, 0, 0, 1];
    let rate = [25_u32, 1].map(u32::to_be_bytes).concat();
    [b"OVP80\x01\x01\0", &sizes[..], &rate].concat()
}

/// One stream with these packets before its sound or pictures, each on a page of its own.
pub(crate) fn stream(
    serial: u32,
    headers: &[&[u8]],
    position: u64,
    packets: &[&[u8]],
) -> Vec<Vec<u8>> {
    let mut pages: Vec<_> = (0..)
        .zip(headers)
        .map(|(number, header)| {
            let flags = if number == 0 { FIRST } else { 0 };
            page_of(serial, flags, number, 0, &[header])
        })
        .collect();
    let number = u32::try_from(headers.len()).expect("few");
    pages.push(page_of(serial, LAST, number, position, packets));
    pages
}

#[test]
fn what_other_codecs_say() {
    let comment: &[u8] = b"\x03vorbis";
    let setup = vorbis_setup();
    let cases: [(Packets, u64, Packets, _); 3] = [
        // The first packet of sound makes none.
        (
            &[&vorbis(44_100), comment, &setup],
            1024,
            &[&[2], &[2]],
            (Codec::Vorbis, "vorbis", (44_100.0, 1, None), 1024),
        ),
        (
            &[&flac(), b"\x84\0\0\0"],
            8000,
            &[&[0xFF, 0xF8], &[0xFF, 0xF8]],
            (Codec::Flac, "FLAC", (44_100.0, 1, Some(16)), 8000),
        ),
        (
            &[&speex(), b"\0\0\0\0\0\0\0\0"],
            640,
            &[&[0; 40]],
            (Codec::Speex, "Speex", (16_000.0, 1, None), 0),
        ),
    ];
    for (headers, position, packets, (codec, name, numbers, ticks)) in cases {
        let source = open(&Clip(stream(1, headers, position, packets).concat()));
        let track = only(&source);
        let setup = &track.setups[0];
        assert_eq!((track.kind, setup.codec), (Kind::Audio, codec));
        assert_eq!(
            (&setup.stored_name[..], sound(track)),
            (name, Some(numbers))
        );
        // How long a packet of Speex lasts isn't looked up.
        let length = (ticks > 0).then(|| span(ticks, 44_100));
        assert_eq!(track.length, length, "{codec:?}");
        assert_eq!(track.start.is_some(), length.is_some(), "{codec:?}");
        // Two of them start with a page of 27 bytes and one more for the segment.
        let at = 28 + headers[0].len() as u64 + 28;
        assert_eq!(source.notes(), [not_read("Vorbis comment", at)]);
    }

    let frame = |ticks, rate| {
        Some(FrameRate::Declared(Span::new(
            ticks,
            Clock::per_second(rate),
        )))
    };
    let cases: [(Packets, &[u8], _); 2] = [
        (
            &[&theora(), b"\x81theora", b"\x82theora"],
            &[0x30],
            (Codec::Theora, "theora", frame(1001, 30_000)),
        ),
        (
            &[&vp8(), b"OVP80\x02 "],
            &[0x10],
            (Codec::Vp8, "OVP80", frame(1, 25)),
        ),
    ];
    for (headers, packet, (codec, name, rate)) in cases {
        let source = open(&Clip(stream(1, headers, 1, &[packet]).concat()));
        let track = only(&source);
        let setup = &track.setups[0];
        assert_eq!((track.kind, setup.codec), (Kind::Video, codec));
        assert_eq!(&setup.stored_name[..], name);
        let picture = setup.picture.expect("it says so");
        assert_eq!((picture.width, picture.height), (320, 180));
        assert_eq!(track.frame_rate, rate);
        assert_eq!((track.start, track.length), (None, None));
        let at = 28 + headers[0].len() as u64 + 28;
        assert_eq!(source.notes(), [not_read("Vorbis comment", at)]);
    }
}

#[test]
fn flac_that_starts_later() {
    let most = 2 * 4096;
    for (position, is_known) in [(most, true), (most + 1, false)] {
        let pages = stream(1, &[&flac()], position, &[&[0xFF], &[0xFF]]);
        let source = open(&Clip(pages.concat()));
        let track = only(&source);
        assert_eq!(track.start.is_some(), is_known);
        assert_eq!(track.length.is_some(), is_known);
    }
}

/// What is in the comments can look like anything, so they are only known by coming second.
#[test]
fn speex_without_its_comments() {
    let mut pages = stream(1, &[&speex(), &[0; 8]], 640, &[&[0; 40]]);
    pages[1][30] ^= 1;
    let source = open(&Clip(pages.concat()));
    let skipped = OggFault::Skipped {
        size: 36,
        reason: Reason::Checksum,
    };
    assert_eq!(source.notes(), [damage(28 + 80, skipped)]);
}

#[test]
fn headers_with_impossible_values() {
    let with = |mut first: Vec<u8>, at: usize, bytes: &[u8]| {
        first[at..at + bytes.len()].copy_from_slice(bytes);
        first
    };
    let cases = [
        ("a version of Vorbis", with(vorbis(8000), 7, &[1])),
        ("no channels of Vorbis", with(vorbis(8000), 11, &[0])),
        ("no rate of Vorbis", vorbis(0)),
        ("no rate of Speex", with(speex(), 36, &[0; 4])),
        ("no channels of Speex", with(speex(), 48, &[0; 4])),
        ("three channels of Speex", with(speex(), 48, &[3])),
        ("no width of VP8", with(vp8(), 8, &[0; 2])),
        ("no height of Theora", with(theora(), 17, &[0; 3])),
    ];
    for (name, first) in cases {
        let source = open(&Clip(stream(1, &[&first], 0, &[&[0; 4]]).concat()));
        assert_eq!(source.notes()[0], damage(0, OggFault::Header), "{name}");
    }
}

#[test]
fn damaged_headers_of_other_codecs() {
    for first in [vorbis(44_100), flac(), speex(), theora(), vp8()] {
        let short = &first[..first.len().min(20)];
        let source = open(&Clip(stream(1, &[short], 0, &[&[0; 4]]).concat()));
        assert_eq!(source.notes()[0], damage(0, OggFault::Header), "{first:?}");
        let track = only(&source);
        assert_ne!(track.setups[0].codec, Codec::Other);
        assert_eq!(track.setups[0].sound, None);
        assert_eq!((track.start, track.length), (None, None));
    }
}

/// The clocks differ, so what is between their starts is worked out in nanoseconds.
#[test]
fn a_stream_that_starts_later_than_one_with_another_clock() {
    let mut one = stream(1, &[&vorbis(44_100), &vorbis_setup()], 1024, &[&[2], &[2]]);
    let late = 72_000 + 2 * LONG;
    let mut two = stream(2, &[&head(), &tags()], late, &[PACKET, PACKET]);
    let mut pages = vec![one.remove(0), two.remove(0)];
    pages.extend([two, one].concat());
    let source = open(&Clip(pages.concat()));
    let [first, second] = source.tracks() else {
        panic!("not two tracks");
    };
    let after = Moment::new(1_500_000_000, Clock::NANOSECONDS);
    assert_eq!(
        (first.start, second.start),
        (Some(Moment::new(0, Clock::per_second(44_100))), Some(after))
    );
}

/// Streams start one after the other before any goes on, and end when they like.
#[test]
fn several_streams() {
    // Opus that starts half a second after Vorbis does.
    let mut one = stream(1, &[&vorbis(8000), &vorbis_setup()], 1024, &[&[2], &[2]]);
    let late = 24_000 + 2 * LONG;
    let mut two = stream(2, &[&head(), &tags()], late, &[PACKET, PACKET]);
    let mut bone = stream(3, &[b"fishead\0\x04\0"], 0, &[b"fisbone\0"]);
    let mut other = stream(4, &[b"\0kate\0\0\0"], 0, &[&[0x7F]]);
    let mut pages = vec![
        bone.remove(0),
        one.remove(0),
        two.remove(0),
        other.remove(0),
    ];
    let at = pages[0].len() + pages[1].len() + pages[2].len() + pages[3].len();
    pages.extend([bone, two, other, one].concat());
    let source = open(&Clip(pages.concat()));
    let [first, second, third] = source.tracks() else {
        panic!("not three tracks: Skeleton describes the others");
    };
    assert_eq!([first.index, second.index, third.index], [0, 1, 2]);
    assert_eq!(first.setups[0].codec, Codec::Vorbis);
    assert_eq!(first.length, Some(span(1024, 8000)));
    assert_eq!(second.setups[0].codec, Codec::Opus);
    assert_eq!(second.length, Some(span(2 * LONG - SKIP, 48_000)));
    let setup = &third.setups[0];
    assert_eq!((third.kind, setup.codec), (Kind::Other, Codec::Other));
    assert_eq!(setup.stored_name, "kate");
    // One says nothing of when it starts, so the zero of the others is that of their positions.
    assert_eq!(second.start, Some(start(24_000)));
    // Its second page is the first after those that streams start with.
    let bone = pages[4].len();
    let expected = [
        not_read("Skeleton", 0),
        not_read("OpusTags", (at + bone + 28) as u64),
    ];
    assert_eq!(source.notes(), expected);
}

/// What starts first is at zero, and the others keep their distance.
#[test]
fn streams_from_the_middle_of_a_recording() {
    let first = 10 * 48_000;
    let mut one = stream(1, &[&head(), &tags()], first + 1000 + LONG, &[PACKET]);
    let mut two = stream(2, &[&head(), &tags()], first + LONG, &[PACKET]);
    let pages = [vec![one.remove(0), two.remove(0)], one, two].concat();
    let source = open(&Clip(pages.concat()));
    let starts: Vec<_> = source.tracks().iter().map(|track| track.start).collect();
    assert_eq!(starts, [Some(start(1000)), Some(start(0))]);
}

#[test]
fn a_file_from_a_pipe() {
    let source = media::spool(&plain().0[..]).expect("it opens");
    let file = open(&plain());
    assert_eq!(source.tracks(), file.tracks());
    assert_eq!(source.notes(), file.notes());
}

proptest! {
    /// Whatever the pages say, it opens, and what plays is never before the start.
    #[test]
    fn positions_that_make_no_sense(
        pages in prop::collection::vec(
            (
                0_u8..16,
                prop_oneof![0..5000_u64, any::<u64>(), Just(i64::MAX.cast_unsigned())],
                0..5_usize,
            ),
            0..6,
        ),
    ) {
        let source = opus(&pages).open().expect("it opens");
        for track in source.tracks() {
            prop_assert!(track.start.is_none_or(|start| start.ticks >= 0));
        }
        prop_assert!(!source.to_string().is_empty());
    }
}

/// Headers can have pictures in them, so there may be a lot before the first sound. But that has an end.
#[test]
fn a_file_with_nothing_but_holes() {
    let folder = Folder::with("a.opus", &Clip(headers()));
    let path = folder.path("a.opus");
    let file = OpenOptions::new().write(true).open(path).expect("open");
    file.set_len(1 << 40).expect("a file with a hole");
    let source = folder.open("a.opus");
    let Coverage::UpTo { at } = *source.coverage() else {
        panic!("{:?}", source.coverage());
    };
    assert!((1 << 27..1 << 28).contains(&at), "{at}");
    assert_eq!(only(&source).length, None);
}

/// Sound can be converted or sent over RTP. These file-to-file copies remain unsupported.
#[test]
fn no_copy_is_made_of_one() {
    let folder = Folder::with("a.opus", &plain());
    let source = folder.open("a.opus");
    for name in ["new.mkv", "new.mp4"] {
        let error = source.plan(folder.path(name)).expect_err("refused");
        let expected = "from Ogg, use audio conversion to make a new file";
        assert_eq!(error.kind.to_string(), expected, "{name}");
    }
}
