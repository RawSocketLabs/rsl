//! Timed text must not invent cue boundaries or lose selected words.

mod timed;
mod webvtt;

use std::fs;
use std::time::Duration;

use media::{ErrorKind, Kind, Refusal, SubtitleFault as Fault, SubtitleFormat, SubtitlePlan};

use crate::clip::{Clip, element, entry, matroska_about};
use crate::plan::Folder;

fn track() -> Vec<u8> {
    entry(17, "S_TEXT/UTF8")
}

fn group(track: u8, at: i16, flags: u8, body: &[u8], extra: &[u8]) -> Vec<u8> {
    let data = [&[0x80 | track][..], &at.to_be_bytes(), &[flags], body].concat();
    element(&[0xa0], &[&element(&[0xa1], &data)[..], extra].concat())
}

fn cue(at: i16, duration: u32, text: &[u8]) -> Vec<u8> {
    group(1, at, 0, text, &element(&[0x9b], &duration.to_be_bytes()))
}

fn movie(tracks: &[Vec<u8>], scale: u32, base: u32, groups: &[Vec<u8>]) -> Clip {
    let info = element(&[0x2a, 0xd7, 0xb1], &scale.to_be_bytes());
    let time = element(&[0xe7], &base.to_be_bytes());
    let cluster = element(&[0x1f, 0x43, 0xb6, 0x75], &[time, groups.concat()].concat());
    matroska_about("matroska", &info, tracks, &cluster)
}

fn plan(clip: &Clip, format: SubtitleFormat) -> Result<SubtitlePlan<()>, media::Error> {
    media::spool(&clip.0[..])?
        .only(Kind::Subtitle)
        .subtitles_as(format)
}

fn text(plan: &SubtitlePlan<()>) -> String {
    let mut bytes = Vec::new();
    plan.write(&mut bytes).unwrap();
    assert_eq!(plan.size(), bytes.len() as u64);
    String::from_utf8(bytes).unwrap()
}

fn refused(clip: &Clip) -> Fault {
    let error = plan(clip, SubtitleFormat::WebVtt).unwrap_err();
    let ErrorKind::Refused {
        track: Some(0),
        reason: Refusal::Subtitle { at, kind },
    } = error.kind
    else {
        panic!("{error:?}")
    };
    assert!(at > 0);
    kind
}

#[test]
fn delayed_overlapping_cues_keep_millisecond_boundaries_and_unicode() {
    let delay = element(&[0x56, 0xaa], &12_000_000_u32.to_be_bytes());
    let clip = movie(
        &[[track(), delay].concat()],
        1_000_000,
        3_600_000,
        &[
            cue(-1, 4_000, "été\r\n雪 & <a> --> 🎤\r".as_bytes()),
            cue(200, 100, b"next"),
        ],
    );
    let srt = plan(&clip, SubtitleFormat::SubRip).unwrap();
    assert_eq!(srt.track(), 0);
    assert_eq!(srt.cues(), 2);
    assert_eq!(srt.first(), Duration::from_millis(3_599_987));
    assert_eq!(srt.end(), Duration::from_millis(3_603_987));
    assert_eq!(
        text(&srt),
        concat!(
            "1\n00:59:59,987 --> 01:00:03,987\nété\n雪 & <a> --> 🎤\n\n",
            "2\n01:00:00,188 --> 01:00:00,288\nnext\n\n",
        )
    );
    let vtt = plan(&clip, SubtitleFormat::WebVtt).unwrap();
    assert_eq!(
        text(&vtt),
        concat!(
            "WEBVTT\n\n00:59:59.987 --> 01:00:03.987\nété\n雪 &amp; &lt;a&gt; --&gt; 🎤\n\n",
            "01:00:00.188 --> 01:00:00.288\nnext\n\n",
        )
    );
    assert_eq!(text(&vtt), text(&vtt.clone()));
    crate::pipe::stops_on_error(|sink| vtt.write(sink));
}

#[test]
fn range_clips_both_edges_rebases_and_renumbers() {
    let clip = movie(
        &[track()],
        1_000_000,
        0,
        &[
            cue(0, 200, b"before"),
            cue(110, 200, b"left"),
            cue(300, 200, b"right"),
            cue(450, 100, b"after"),
        ],
    );
    let source = media::spool(&clip.0[..]).unwrap();
    let part = source.keep([0]);
    let ms = Duration::from_millis;
    let selected = part
        .clone()
        .range(ms(200)..ms(450))
        .subtitles_as(SubtitleFormat::SubRip)
        .unwrap();
    assert_eq!(
        text(&selected),
        concat!(
            "1\n00:00:00,000 --> 00:00:00,110\nleft\n\n",
            "2\n00:00:00,100 --> 00:00:00,250\nright\n\n",
        )
    );
    for range in [ms(1)..ms(1), Duration::from_nanos(1)..ms(1)] {
        let error = part
            .clone()
            .range(range)
            .subtitles_as(SubtitleFormat::WebVtt)
            .unwrap_err();
        assert!(matches!(error.kind, ErrorKind::SubtitleRange));
    }
    let error = part
        .range(ms(550)..)
        .subtitles_as(SubtitleFormat::SubRip)
        .unwrap_err();
    assert!(matches!(error.kind, ErrorKind::NothingPlays));
}

#[test]
fn exactly_one_supported_track_must_be_selected() {
    let clip = movie(
        &[entry(17, "S_TEXT/ASS"), track()],
        1_000_000,
        0,
        &[
            cue(0, 200, b"not this track"),
            group(2, 1, 0, b"right", &element(&[0x9b], &[10])),
        ],
    );
    let source = media::spool(&clip.0[..]).unwrap();
    for selection in [source.only(Kind::Subtitle), source.keep([0])] {
        let error = selection.subtitles_as(SubtitleFormat::SubRip).unwrap_err();
        assert!(matches!(error.kind, ErrorKind::SubtitleInput));
    }
    let chosen = source
        .keep([1])
        .subtitles_as(SubtitleFormat::WebVtt)
        .unwrap();
    assert_eq!(chosen.track(), 1);
    assert_eq!(
        text(&chosen),
        "WEBVTT\n\n00:00:00.001 --> 00:00:00.011\nright\n\n"
    );
}

#[test]
fn missing_ends_and_lossy_timelines_are_errors() {
    let single = |scale, group| movie(&[track()], scale, 0, &[group]);
    assert_eq!(refused(&single(500_000, cue(1, 2, b"a"))), Fault::Precision);
    assert_eq!(refused(&single(500_000, cue(2, 1, b"a"))), Fault::Precision);
    assert_eq!(refused(&single(1_000_000, cue(-1, 4, b"a"))), Fault::Time);
    assert_eq!(
        refused(&single(1_000_000, cue(0, 0, b"a"))),
        Fault::Duration
    );
    let default = element(&[0x23, 0xe3, 0x83], &42_000_000_u32.to_be_bytes());
    let implicit = movie(
        &[[track(), default].concat()],
        1_000_000,
        0,
        &[group(1, 0, 0, b"a", &[])],
    );
    assert_eq!(refused(&implicit), Fault::Duration);
    let reversed = movie(
        &[track()],
        1_000_000,
        0,
        &[cue(2, 4, b"a"), cue(1, 3, b"b")],
    );
    assert_eq!(refused(&reversed), Fault::Order);
}

#[test]
fn bad_text_or_framing_at_the_end_prevents_any_plan() {
    let with = |last| movie(&[track()], 1_000_000, 0, &[cue(0, 10, b"first"), last]);
    for invalid in [
        b"x\0".as_slice(),
        b"\xff",
        b"\nleading",
        b"middle\r\n\r\nx",
        b"x\n \t\ny",
        b"\n",
    ] {
        assert_eq!(refused(&with(cue(20, 10, invalid))), Fault::Text);
    }
    let time = element(&[0x9b], &[15]);
    for (flags, data, extra) in [
        (8, b"x".as_slice(), vec![]),
        (4, b"\x01ab", vec![]),
        (0, b"x", element(&[0xa4], b"state")),
        (0, b"x", element(&[0x75, 0xa1], b"extra")),
        (0, b"x", element(&[0x75, 0xa2], &[1])),
    ] {
        assert_eq!(
            refused(&with(group(
                1,
                20,
                flags,
                data,
                &[time.clone(), extra].concat()
            ))),
            Fault::Block
        );
    }
    let bare = element(&[0xa1], b"\x81\x00\x14\x00lost");
    assert_eq!(refused(&with(bare)), Fault::Segment);
    for nested in [cue(12, 2, b"lost"), element(&[0xa3], b"\x81\0\x0c\x80lost")] {
        let extra = [time.clone(), nested].concat();
        assert_eq!(
            refused(&with(group(1, 11, 0, b"outer", &extra))),
            Fault::Segment
        );
        let other = movie(
            &[track(), entry(17, "S_TEXT/ASS")],
            1_000_000,
            0,
            &[cue(0, 10, b"first"), group(2, 11, 0, b"other", &extra)],
        );
        let error = media::spool(&other.0[..])
            .unwrap()
            .keep([0])
            .subtitles_as(SubtitleFormat::SubRip)
            .unwrap_err();
        assert!(matches!(
            error.kind,
            ErrorKind::Refused {
                reason: Refusal::Subtitle {
                    kind: Fault::Segment,
                    ..
                },
                ..
            }
        ));
    }
    let mut partial = with(cue(20, 15, b"oops"));
    partial.0.pop();
    assert_eq!(refused(&partial), Fault::Segment);
}

#[test]
fn misplaced_timing_fields_cannot_fall_back_to_the_default_clock() {
    let mut clip = movie(
        &[track()],
        2_000_000,
        0,
        &[cue(1000, 500, b"one"), cue(2000, 500, b"two")],
    );
    let first = plan(&clip, SubtitleFormat::WebVtt).unwrap().first();
    assert_eq!(first, Duration::from_secs(2));

    // Empty Info leaves TimestampScale in Segment, where it would be ignored.
    let at = clip
        .0
        .windows(4)
        .position(|s| s == [0x15, 0x49, 0xa9, 0x66])
        .unwrap();
    clip.0[at + 11] = 0;
    assert_eq!(refused(&clip), Fault::Segment);
    for field in [
        element(&[0x23, 0x31, 0x4f], &2_f32.to_be_bytes()),
        element(&[0x56, 0xaa], &1_000_000_u32.to_be_bytes()),
        element(&[0x53, 0x7f], &[1]),
    ] {
        let clip = movie(&[track()], 1_000_000, 0, &[field, cue(10, 5, b"ok")]);
        assert_eq!(refused(&clip), Fault::Segment);
    }
}

#[test]
fn a_cluster_swallowed_by_the_tracks_element_cannot_disappear() {
    let cluster = |at| {
        element(
            &[0x1f, 0x43, 0xb6, 0x75],
            &[element(&[0xe7], &[at]), cue(0, 1, b"text")].concat(),
        )
    };
    let first = cluster(0);
    let both = [first.as_slice(), &cluster(1)].concat();
    let mut clip = matroska_about("matroska", &[], &[track()], &both);
    assert_eq!(plan(&clip, SubtitleFormat::SubRip).unwrap().cues(), 2);

    // Extend the Tracks size over the first Cluster. Both are still
    // valid EBML elements, but the first is no longer a Segment child.
    let at = clip
        .0
        .windows(4)
        .position(|s| s == [0x16, 0x54, 0xae, 0x6b])
        .unwrap();
    let field = &mut clip.0[at + 8..at + 12];
    let length =
        u32::from_be_bytes(field[..].try_into().unwrap()) + u32::try_from(first.len()).unwrap();
    field.copy_from_slice(&length.to_be_bytes());
    assert_eq!(refused(&clip), Fault::Segment);
}

#[test]
fn a_time_line_inside_the_payload_cannot_start_a_second_cue() {
    for body in [
        "first\n00:00:02,000 --> 00:00:03,000\nlast",
        "  +0:0:2.0-->0:0:3.0\rlast",
    ] {
        let clip = movie(&[track()], 1_000_000, 0, &[cue(0, 10, body.as_bytes())]);
        let error = plan(&clip, SubtitleFormat::SubRip).unwrap_err();
        assert!(matches!(
            error.kind,
            ErrorKind::Refused {
                reason: Refusal::Subtitle {
                    kind: Fault::TimingLine,
                    ..
                },
                ..
            }
        ));
        let vtt = plan(&clip, SubtitleFormat::WebVtt).unwrap();
        assert_eq!(vtt.cues(), 1);
        assert!(text(&vtt).contains("--&gt;"));
    }
}

#[test]
fn subrip_reader_line_limit_is_measured_in_bytes() {
    let full = "雪".repeat(1365);
    let clip = |s: &str| movie(&[track()], 1_000_000, 0, &[cue(0, 10, s.as_bytes())]);
    let boundary = clip(&format!("{full}\n{full}"));
    assert!(plan(&boundary, SubtitleFormat::SubRip).is_ok());
    for suffix in ["x", "00:00:02,000 --> 00:00:03,000\nlast"] {
        let long = clip(&format!("{full}{suffix}"));
        let error = plan(&long, SubtitleFormat::SubRip).unwrap_err();
        assert!(matches!(
            error.kind,
            ErrorKind::Refused {
                reason: Refusal::Subtitle {
                    kind: Fault::LongLine,
                    ..
                },
                ..
            }
        ));
        let vtt = plan(&long, SubtitleFormat::WebVtt).unwrap();
        assert!(text(&vtt).contains(&full));
    }
}

#[test]
fn named_output_checks_the_source_and_never_overwrites() {
    let clip = movie(&[track()], 1_000_000, 0, &[cue(1, 200, b"hello")]);
    let folder = Folder::with("recording.mkv", &clip);
    let input = folder.open("recording.mkv");
    let plan = input
        .keep([0])
        .subtitles_as(SubtitleFormat::SubRip)
        .unwrap();
    let output = folder.path("out.srt");
    let file = plan.clone().named(&output).unwrap();
    file.run().unwrap();
    assert_eq!(fs::read_to_string(&output).unwrap(), text(&plan));
    assert!(matches!(file.run().unwrap_err().kind, ErrorKind::Exists));
    assert!(matches!(
        plan.clone().named(&output).unwrap_err().kind,
        ErrorKind::Exists
    ));
    let stale = plan.named(folder.path("stale.srt")).unwrap();
    fs::write(folder.path("recording.mkv"), b"edited").unwrap();
    assert!(matches!(stale.run().unwrap_err().kind, ErrorKind::Changed));
    assert_eq!(folder.names(), ["out.srt", "recording.mkv"]);
}

#[test]
fn every_layer_of_a_stripped_header_must_reach_the_reader() {
    let settings = element(&[0x42, 0x55], b"NO ");
    let compression = element(
        &[0x50, 0x34],
        &[element(&[0x42, 0x54], &[3]), settings.clone()].concat(),
    );
    let step = element(&[0x62, 0x40], &compression);
    let packing = element(&[0x6d, 0x80], &step);
    let source = |data| {
        movie(
            &[[track(), data].concat()],
            1_000_000,
            0,
            &[cue(10, 30, b"entry")],
        )
    };
    let valid = plan(&source(packing.clone()), SubtitleFormat::WebVtt).unwrap();
    assert!(text(&valid).ends_with("NO entry\n\n"));

    // An empty list leaves ContentEncoding beside its former parent.
    // A shortened compression likewise exposes the stripped bytes.
    let mut empty = packing.clone();
    empty[9] = 0;
    let mut short = packing;
    short[29] -= u8::try_from(settings.len()).unwrap();
    for malformed in [empty, short, compression, settings] {
        assert_eq!(refused(&source(malformed)), Fault::Segment);
    }
}

#[test]
fn restore_stripped_headers_before_validating_and_counting_text() {
    let compression = element(
        &[0x50, 0x34],
        &[
            element(&[0x42, 0x54], &[3]),
            element(&[0x42, 0x55], b"\xc3"),
        ]
        .concat(),
    );
    let packing = element(&[0x6d, 0x80], &element(&[0x62, 0x40], &compression));
    let tracks = [[track(), packing].concat()];
    let clip = movie(&tracks, 1_000_000, 0, &[cue(10, 30, b"\xa9t\xc3\xa9")]);
    let sub = plan(&clip, SubtitleFormat::SubRip).unwrap();
    assert_eq!(text(&sub), "1\n00:00:00,010 --> 00:00:00,040\nété\n\n");

    let mut text = vec![b'x'; 1 << 20];
    text[0] = 0xa9;
    let large = movie(&tracks, 1_000_000, 0, &[cue(0, 5, &text)]);
    assert_eq!(refused(&large), Fault::Size);
    text.pop();
    let boundary = movie(&tracks, 1_000_000, 0, &[cue(0, 5, &text)]);
    let plan = plan(&boundary, SubtitleFormat::WebVtt).unwrap();
    assert_eq!(plan.cues(), 1);
    assert!(plan.size() > 1 << 20);
}

#[test]
fn a_clip_cannot_bypass_a_late_error_or_invent_setup() {
    let end = movie(
        &[track()],
        1_000_000,
        0,
        &[cue(0, 30, b"ok"), cue(90, 1, b"\xff")],
    );
    let source = media::spool(&end.0[..]).unwrap();
    let result = source
        .range(..Duration::from_millis(30))
        .subtitles_as(SubtitleFormat::WebVtt);
    assert!(matches!(
        result.unwrap_err().kind,
        ErrorKind::Refused {
            reason: Refusal::Subtitle {
                kind: Fault::Text,
                ..
            },
            ..
        }
    ));

    let mut extra = movie(&[track()], 1_000_000, 0, &[cue(0, 30, b"ok")]);
    extra.0.extend_from_slice(&end.0);
    assert_eq!(refused(&extra), Fault::Segment);
    for unsupported in [
        element(&[0x63, 0xa2], b"setup"),
        element(&[0x53, 0x7f], &[1]),
        element(&[0xe2], &[]),
    ] {
        let entry = [track(), unsupported].concat();
        let clip = movie(&[entry], 1_000_000, 0, &[cue(0, 30, b"ok")]);
        assert_eq!(refused(&clip), Fault::Track);
    }
}
