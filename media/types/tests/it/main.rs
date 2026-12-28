//! The packet model against timing read from real files.
//!
//! `raw/*.txt` is the output of `media/scripts/raw_dump.py` on the clips `media/scripts/corpus.sh` makes.
//! Expected values come from the original MP4 or from the source length, never from the model.

use std::ops::Range;
use std::time::Duration;

use media_types::{
    Clock, DecodeTimes, Discard, Edit, Grid, Packet, Packing, Payload, Pcm, Span, Track, Values,
};

const BFRAMES_MP4: &str = include_str!("raw/bframes.mp4.txt");
const BFRAMES_MKV: &str = include_str!("raw/from_mp4.mkv.txt");
const FFMPEG_ROUND_TRIP: &str = include_str!("raw/back.mp4.txt");
const EDITED_MP4: &str = include_str!("raw/edited.mp4.txt");
const OPUS_WEBM: &str = include_str!("raw/opus.webm.txt");
const LACED_MKV: &str = include_str!("raw/bframes_mm.mkv.txt");
const STRIPPED_MKV: &str = include_str!("raw/stripped.mkv.txt");
const VFR_MKV: &str = include_str!("raw/vfr.mkv.txt");

const NTSC: Grid = Grid::new(Clock::per_second(30_000), 1001);
const AAC: Grid = Grid::new(Clock::per_second(48_000), 1024);
const OPUS_20_MS: Grid = Grid::new(Clock::per_second(48_000), 960);

/// Loads one track of a raw dump into the model.
fn load(dump: &str, wanted: &str) -> (Track, Vec<Packet>) {
    let mut found = None;
    let mut packets = Vec::new();
    for line in dump.lines() {
        let field: Vec<&str> = line.split(' ').collect();
        if field[1] != wanted {
            continue;
        }
        let int = |i: usize| field[i].parse::<i64>().ok();
        let count = |i: usize| field[i].parse::<u64>().ok();
        let named = |key: &str| field.iter().find_map(|f| f.strip_prefix(key));
        let number = |key: &str| named(key).map(|v| v.parse::<u64>().expect("a number"));
        match field[0] {
            "track" => {
                let prefix = named("prefix=").filter(|hex| !hex.is_empty()).map(from_hex);
                let mut track = Track::new(Clock::per_second(field[2].parse().expect("a rate")));
                track.grain = number("grain=").map_or(1, |g| u32::try_from(g).expect("fits"));
                track.frame = number("frame=").filter(|&f| f > 0);
                track.delay = number("delay=").unwrap_or(0);
                track.preroll = number("preroll=").unwrap_or(0);
                track.packing = prefix.map_or(Packing::Whole, Packing::Stripped);
                found = Some(track);
            }
            "edit" => {
                let clock = Clock::per_second(field[4].parse().expect("a rate"));
                let length = Span::new(count(3).expect("a length"), clock);
                let edit = match (int(2), field[5]) {
                    (None, _) => Edit::Empty(length),
                    (Some(start), "1.0") => Edit::Play {
                        start,
                        length: Some(length),
                    },
                    (Some(at), "0.0") => Edit::Hold { at, length },
                    (_, speed) => panic!("edit at speed {speed}"),
                };
                found.as_mut().expect("track line first").edits.push(edit);
            }
            _ => {
                let (offset, size) = (count(6).expect("an offset"), count(7).expect("a size"));
                let payload = Payload::contiguous(offset, size).expect("inside a file");
                let padding = int(8).expect("a discard");
                let ticks = padding.unsigned_abs();
                let (start, end) = if padding < 0 { (ticks, 0) } else { (0, ticks) };
                let mut packet = Packet::new(field[1].parse().expect("a track"), payload);
                packet.pts = int(2);
                packet.dts = int(3);
                packet.duration = count(4);
                packet.key = field[5] == "1";
                packet.discard = Discard { start, end };
                packets.push(packet);
            }
        }
    }
    (found.expect("the track exists"), packets)
}

fn from_hex(hex: &str) -> Vec<u8> {
    let byte = |i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex");
    (0..hex.len()).step_by(2).map(byte).collect()
}

fn times(packets: &[Packet]) -> Vec<i64> {
    packets
        .iter()
        .map(|p| p.pts.expect("a stored time"))
        .collect()
}

/// Packet time of the first moment played.
fn first_played(track: &Track) -> i64 {
    match track.edits.first() {
        Some(Edit::Play { start, .. }) => *start,
        Some(other) => panic!("starts with {other:?}"),
        None => 0,
    }
}

/// Times relative to the first moment played.
fn played(track: &Track, packets: &[Packet]) -> Vec<i64> {
    let start = first_played(track);
    times(packets).iter().map(|pts| pts - start).collect()
}

#[test]
fn b_frame_video_survives_matroska_with_its_decode_times() {
    let (mp4, original) = load(BFRAMES_MP4, "0");
    let (mkv, blocks) = load(BFRAMES_MKV, "0");
    let recovered = NTSC.snap(&mkv, 0, &times(&blocks)).expect("evenly spaced");
    assert_eq!(recovered, played(&mp4, &original));

    // Matroska stored no decode times: rebuilt ones are spaced as the original's and never late.
    let DecodeTimes { times: dts, delay } =
        DecodeTimes::from_presentation(&recovered).expect("fits");
    let gaps = |d: &[i64]| d.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>();
    let original_dts: Vec<i64> = original
        .iter()
        .map(|p| p.dts.expect("MP4 has dts"))
        .collect();
    assert_eq!(gaps(&dts), gaps(&original_dts));
    assert!(dts.iter().zip(&recovered).all(|(d, p)| d <= p));
    // The original allows three frames of delay, one more than its frame order needs.
    assert_eq!((delay, first_played(&mp4)), (2 * 1001, 3 * 1001));
}

/// A recording of a screen may stand still for an hour, between pictures that are stored out of order.
#[test]
fn a_pause_does_not_move_the_decode_times_before_it() {
    let hour = 3_600_000;
    let pts = [0, 120, 40, 80, 160 + hour, 160, 200 + hour, 240 + hour];
    let decoded = DecodeTimes::from_presentation(&pts).expect("fits");
    let expected = [-40, 0, 40, 80, 120, 160, 160 + hour, 200 + hour];
    assert_eq!((&decoded.times[..], decoded.delay), (&expected[..], 40));
}

#[test]
fn packets_are_decoded_in_order_and_never_late() {
    let nothing = DecodeTimes {
        times: vec![],
        delay: 0,
    };
    assert_eq!(DecodeTimes::from_presentation(&[]), Some(nothing));
    // Every order of six times, two of which are the same.
    let times = [-7, 0, 10, 10, 500, 510];
    for order in 0..times.len().pow(6) {
        let places: Vec<_> = (0..6).map(|digit| order / 6_usize.pow(digit) % 6).collect();
        if (0..6).any(|place| !places.contains(&place)) {
            continue;
        }
        let pts: Vec<_> = places.iter().map(|&place| times[place]).collect();
        let DecodeTimes { times: dts, delay } = DecodeTimes::from_presentation(&pts).expect("fits");
        assert!(dts.is_sorted(), "{pts:?}: {dts:?}");
        assert!(
            dts.iter().zip(&pts).all(|(dts, pts)| dts <= pts),
            "{pts:?}: {dts:?}"
        );
        assert_eq!(dts[0], times[0] - i64::try_from(delay).expect("small"));
        // Decoding is ahead by whole packets, which are 10 apart at most times.
        assert!(delay <= 50 && delay % 10 == 0, "{pts:?}: {delay}");
        assert_eq!(delay == 0, pts.is_sorted(), "{pts:?}");
    }
}

#[test]
fn ffmpegs_round_trip_leaves_the_frame_grid() {
    let (track, packets) = load(FFMPEG_ROUND_TRIP, "0");
    assert_eq!(
        NTSC.snap(&track, first_played(&track), &times(&packets)),
        None
    );
}

#[test]
fn a_track_that_starts_late_is_measured_from_its_first_frame() {
    // mkvmerge stored no audio delay and moved the video 21 ms later instead.
    let (mp4, original) = load(BFRAMES_MP4, "0");
    let (mkv, blocks) = load(LACED_MKV, "0");
    let stored = times(&blocks);
    assert_eq!(NTSC.snap(&mkv, 0, &stored), None);

    let first = *stored.iter().min().expect("not empty");
    assert_eq!(
        NTSC.snap(&mkv, first, &stored),
        Some(played(&mp4, &original))
    );
}

#[test]
fn aac_priming_survives_matroska() {
    let (mp4, original) = load(BFRAMES_MP4, "1");
    let (mkv, blocks) = load(BFRAMES_MKV, "1");
    assert_eq!(AAC.snap(&mkv, 0, &times(&blocks)), Some(times(&original)));

    let delay = Span::new(mkv.delay, mkv.clock);
    assert_eq!(delay.ticks_of(mp4.clock), Some(first_played(&mp4)));
}

#[test]
fn frames_laced_into_one_block_get_their_own_times_back() {
    let (_, original) = load(BFRAMES_MP4, "1");
    let (mkv, frames) = load(LACED_MKV, "1");
    assert_eq!(AAC.snap(&mkv, 0, &times(&frames)), Some(times(&original)));
}

#[test]
fn opus_trims_leave_exactly_the_source_length() {
    let (webm, blocks) = load(OPUS_WEBM, "0");
    let pts = OPUS_20_MS
        .snap(&webm, 0, &times(&blocks))
        .expect("evenly spaced");

    let samples = |ticks| Span::new(ticks, webm.clock).ticks_of(OPUS_20_MS.clock);
    let delay = samples(webm.delay).expect("fits");
    let padding = samples(blocks.last().expect("not empty").discard.end).expect("fits");
    assert_eq!(delay, 312, "the encoder's pre-skip");
    let end = pts.last().expect("not empty") + 960 - padding;
    assert_eq!(
        end - delay,
        4 * 48_000,
        "the source tone is four seconds long"
    );
}

#[test]
fn a_cut_between_keyframes_is_visible_before_a_remux_drops_it() {
    // `-ss 1.3 -c copy`: 1.3 s is 39,000 ticks of the 30,000 Hz clock.
    let (cut, packets) = load(EDITED_MP4, "0");
    assert_eq!(cut.hidden_lead(&packets), Some(39_000));

    for (dump, track) in [(BFRAMES_MP4, "0"), (OPUS_WEBM, "0")] {
        let (whole, packets) = load(dump, track);
        assert_eq!(whole.hidden_lead(&packets), Some(0), "nothing was cut");
    }
}

#[test]
fn a_lead_shown_by_a_later_edit_is_not_hidden() {
    let (mut track, packets) = load(BFRAMES_MP4, "0");
    let length = Some(Span::new(1, Clock::per_second(1)));
    track.edits = [60_000, 3003]
        .map(|start| Edit::Play { start, length })
        .to_vec();
    assert_eq!(track.hidden_lead(&packets), Some(0));
}

#[test]
fn a_track_whose_edits_show_nothing_is_not_reported_as_uncut() {
    let (mut track, packets) = load(BFRAMES_MP4, "0");
    track.edits = vec![Edit::Empty(Span::new(1, Clock::per_second(1)))];
    assert_eq!(track.hidden_lead(&packets), None);
}

#[test]
fn a_stripped_start_code_is_put_back() {
    let (track, _) = load(STRIPPED_MKV, "0");
    // ISO/IEC 14496-2 frames open with the start code 00 00 01.
    let frame = track.packing.unpack(b"\xb6rest").expect("not compressed");
    assert_eq!(*frame, *b"\x00\x00\x01\xb6rest");
}

#[test]
fn times_that_fit_no_grid_are_left_alone() {
    let (vfr, packets) = load(VFR_MKV, "0");
    assert_eq!(NTSC.snap(&vfr, 0, &times(&packets)), None);

    // One frame just over a grain out is enough to refuse.
    let (mkv, blocks) = load(BFRAMES_MKV, "0");
    let mut stored = times(&blocks);
    stored[1] += 2 * i64::from(mkv.grain);
    assert_eq!(NTSC.snap(&mkv, 0, &stored), None);
}

#[test]
fn a_grid_is_refused_when_it_would_match_anything() {
    // TrueHD: 40 samples at 48 kHz is 0.83 ms, finer than a millisecond timestamp.
    let (mut mkv, _) = load(BFRAMES_MKV, "0");
    mkv.frame = None;
    let truehd = Grid::new(Clock::per_second(48_000), 40);
    assert_eq!(
        truehd.snap(&mkv, 0, &[0, 1_000_000, 2_000_000, 3_000_000]),
        None
    );

    // Opus at 2.5 ms: every whole millisecond is within one of a multiple of it.
    let opus = Grid::new(Clock::per_second(48_000), 120);
    let every_ms: Vec<i64> = (0..12).map(|ms| ms * 1_000_000).collect();
    assert_eq!(opus.snap(&mkv, 0, &every_ms), None);

    // A declared 2.5 ms frame is the confirmation that was missing.
    mkv.frame = Some(2_500_000);
    let rounded = [0, 3_000_000, 5_000_000, 8_000_000];
    assert_eq!(opus.snap(&mkv, 0, &rounded), Some(vec![0, 120, 240, 360]));
}

#[test]
fn a_declared_frame_duration_rules_out_a_close_rate() {
    let (mkv, blocks) = load(BFRAMES_MKV, "0");
    let thirty = Grid::new(Clock::per_second(30), 1);
    let mut start = times(&blocks);
    start.sort_unstable();
    start.truncate(10);
    assert_eq!(thirty.snap(&mkv, 0, &start), None);

    // Without the declaration these ten frames fit 30 fps as well as 30000/1001.
    let mut undeclared = mkv;
    undeclared.frame = None;
    assert!(thirty.snap(&undeclared, 0, &start).is_some());
}

#[test]
fn a_payload_is_its_bytes_however_they_were_divided() {
    let of = |pieces: &[Range<u64>]| Payload::of_pieces(pieces.iter().cloned());
    let two = of(&[10..20, 50..55]).expect("two pieces");
    assert_eq!(two.ranges().collect::<Vec<_>>(), [10..20, 50..55]);
    assert_eq!(two.stored_len(), 15);
    assert_eq!(
        of(&[3..3, 10..14, 14..20, 30..30, 50..55, 55..55]).as_ref(),
        Some(&two)
    );
    // The order counts, not where they are.
    let turned = of(&[50..55, 10..20]).expect("two pieces");
    assert_eq!(turned.ranges().collect::<Vec<_>>(), [50..55, 10..20]);

    assert_eq!(of(&[10..14, 14..20]), Payload::contiguous(10, 10));
    assert_eq!(of(&[7..7, 9..9]), Payload::contiguous(7, 0));
    assert_eq!(of(&[]), None);
    let backwards = Range { start: 5, end: 4 };
    assert_eq!(of(&[0..4, backwards]), None);
    assert_eq!(of(&[0..u64::MAX, 5..6]), None);
}

#[test]
fn hostile_sizes_and_times_are_refused_instead_of_wrapping() {
    assert_eq!(Payload::contiguous(u64::MAX, 1), None);
    assert_eq!(DecodeTimes::from_presentation(&[i64::MAX, i64::MIN]), None);
    let far = Span::new(u64::MAX, Clock::NANOSECONDS);
    assert_eq!(far.ticks_of(Clock::NANOSECONDS), None);
    assert_eq!(far.ticks_of(Clock::per_second(1)), Some(18_446_744_074));

    let track = Track::new(Clock::NANOSECONDS);
    assert_eq!(NTSC.snap(&track, i64::MIN, &[i64::MAX]), None);
    // On the grid, but past what the finer grid clock can count.
    let coarse = Track::new(Clock::per_second(1));
    let fine = Grid::new(Clock::per_second(1_000), 5_000);
    assert_eq!(fine.snap(&coarse, 0, &[i64::MAX / 5 * 5]), None);
    let no_step = Grid::new(Clock::per_second(1), 0);
    assert_eq!(no_step.snap(&track, 0, &[0]), None);
}

#[test]
fn a_length_in_nanoseconds_is_the_nearest() {
    let length = |ticks, rate| Span::new(ticks, Clock::per_second(rate)).to_duration();
    // 2002 / 30,000 s is 66,733,333.3 ns, and 1001 / 24,000 s is 41,708,333.3 ns.
    assert_eq!(length(2002, 30_000), Duration::from_nanos(66_733_333));
    assert_eq!(length(5, 3), Duration::from_nanos(1_666_666_667));
    let last = u32::MAX;
    assert_eq!(length(u64::from(last) - 1, last), Duration::from_secs(1));
    assert_eq!(length(u64::MAX, 1), Duration::from_secs(u64::MAX));
}

#[test]
fn lengths_on_two_clocks_add_up_exactly() {
    let length = |ticks, rate| Span::new(ticks, Clock::per_second(rate));
    // 1/600 s + 1/1000 s = 8/3000 s.
    assert_eq!(length(1, 600).plus(length(1, 1000)), Some(length(8, 3000)));
    assert_eq!(
        length(7, 90_000).plus(length(5, 90_000)),
        Some(length(12, 90_000))
    );
    let nanoseconds = Span::new(1, Clock::NANOSECONDS);
    assert_eq!(
        nanoseconds.plus(length(1, 44_100)),
        None,
        "no clock counts both"
    );
    assert_eq!(length(u64::MAX, 1).plus(length(1, 1)), None);
    // 1/600 s − 1/1000 s = 2/3000 s.
    assert_eq!(length(1, 600).minus(length(1, 1000)), Some(length(2, 3000)));
    assert_eq!(length(1, 1000).minus(length(1, 600)), None);
}

#[test]
fn a_half_tick_rounds_away_from_zero() {
    let halves = Clock::per_second(2);
    let round = |ticks| halves.convert(ticks, Clock::per_second(1));
    assert_eq!((round(1), round(-1)), (Some(1), Some(-1)));
}

#[test]
fn an_edit_at_another_speed_says_where_it_starts_and_how_long_it_lasts() {
    let edit = Edit::Scaled {
        start: 90,
        length: None,
        rate: -65_536,
    };
    assert_eq!((edit.start(), edit.length()), (Some(90), None));
    let second = Span::new(1, Clock::per_second(1));
    let limited = edit.with_length(second);
    assert_eq!(limited.length(), Some(second));
    assert_eq!(limited.start(), Some(90), "nothing else is changed");
    let wait = Span::new(3, Clock::per_second(2));
    let edit = Edit::Empty(wait);
    assert_eq!((edit.start(), edit.length()), (None, Some(wait)));
}

#[test]
fn values_of_uncompressed_sound_have_whole_bytes() {
    for bits in 0..=u8::MAX {
        let whole = Pcm::new(Values::Signed, bits, true);
        assert_eq!(
            whole.is_some(),
            [8, 16, 24, 32, 64].contains(&bits),
            "{bits}"
        );
        assert!(whole.is_none_or(|pcm| pcm.bytes() * 8 == bits));
        let float = Pcm::new(Values::Float, bits, true);
        assert_eq!(float.is_some(), [32, 64].contains(&bits), "{bits}");
    }
}

/// So that two ways to say the same are equal.
#[test]
fn a_single_byte_has_no_order() {
    let pcm = |bits, big_endian| Pcm::new(Values::Unsigned, bits, big_endian);
    assert_eq!(pcm(8, true), pcm(8, false));
    assert_ne!(pcm(16, true), pcm(16, false));
}
