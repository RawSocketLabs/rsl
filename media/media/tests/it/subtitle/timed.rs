//! Timed text with cue lengths and edit clocks independent of the exporter.

use super::{Duration, ErrorKind, Fault, Refusal, SubtitleFormat, plan, refused, text};
use crate::clip::atom;
use crate::movie::{Movie, Sample, Strip};

const SPEED: u32 = 1 << 16;

fn entry() -> Vec<u8> {
    let mut head = vec![0; 38];
    head[7] = 1;
    head[31] = 1;
    head[33] = 16;
    head[34..].fill(255);
    head.extend(atom(*b"ftab", b"\0\x01\0\x01\x05Arial"));
    head
}

fn strip(samples: Vec<Sample>) -> Strip {
    Strip::new(*b"text", atom(*b"tx3g", &entry()), 1_000, samples)
}

fn raw(ms: u32, data: &[u8]) -> Sample {
    Sample {
        body: data.to_vec(),
        ..Sample::new(0, ms, 0)
    }
}

fn sample(ms: u32, body: &[u8]) -> Sample {
    let n = u16::try_from(body.len()).unwrap().to_be_bytes();
    raw(ms, &[&n[..], body].concat())
}

fn utf16(s: &str, little: bool) -> Vec<u8> {
    let words = std::iter::once(0xfeff).chain(s.encode_utf16());
    words
        .flat_map(|w| {
            if little {
                w.to_le_bytes()
            } else {
                w.to_be_bytes()
            }
        })
        .collect()
}

fn speech() -> Strip {
    strip(vec![
        sample(125, b""),
        sample(1125, "First & last\n雪".as_bytes()),
        sample(250, b""),
        sample(500, &utf16("🎤\u{2028}next", false)),
        sample(50, &utf16("Café\r\nfin", true)),
        sample(0, b""),
    ])
}

#[test]
fn zero_length_strings_clear_the_display_and_advance_the_clock() {
    let clip = Movie::new(1000, [speech()]).clip();
    let srt = plan(&clip, SubtitleFormat::SubRip).unwrap();
    assert_eq!((srt.cues(), srt.track()), (3, 0));
    assert_eq!(srt.first(), Duration::from_millis(125));
    assert_eq!(srt.end(), Duration::from_millis(2050));
    assert_eq!(
        text(&srt),
        concat!(
            "1\n00:00:00,125 --> 00:00:01,250\nFirst & last\n雪\n\n",
            "2\n00:00:01,500 --> 00:00:02,000\n🎤\nnext\n\n",
            "3\n00:00:02,000 --> 00:00:02,050\nCafé\nfin\n\n",
        )
    );
    crate::pipe::stops_on_error(|sink| srt.write(sink));
}

#[test]
fn edits_precede_the_requested_window_even_with_a_different_movie_clock() {
    let other = Strip::video(1000, [2050]);
    let track = speech().with_edits(&[[400, u32::MAX, SPEED], [2700, 500, SPEED]]);
    let clip = Movie::new(2000, [other, track]).clip();
    let source = media::spool(&clip.0[..]).unwrap();
    let selected = source.keep([1]);
    let full = selected
        .clone()
        .subtitles_as(SubtitleFormat::WebVtt)
        .unwrap();
    assert_eq!(full.track(), 1);
    assert_eq!(full.first(), Duration::from_millis(200));
    assert_eq!(full.end(), Duration::from_millis(1550));
    let ms = Duration::from_millis;
    let cut = selected
        .range(ms(300)..ms(1450))
        .subtitles_as(SubtitleFormat::WebVtt)
        .unwrap();
    assert_eq!(
        text(&cut),
        concat!(
            "WEBVTT\n\n00:00:00.000 --> 00:00:00.650\nFirst &amp; last\n雪\n\n",
            "00:00:00.900 --> 00:00:01.150\n🎤\nnext\n\n",
        )
    );
}

#[test]
fn reject_damaged_late_samples_outside_the_window() {
    for (bad, expected) in [
        (raw(10, &[0]), Fault::Sample),
        (raw(10, &[0, 4, b'a']), Fault::Sample),
        (sample(10, &[0xff]), Fault::Sample),
        (sample(10, &[0xfe, 0xff, 0]), Fault::Sample),
        (sample(10, &[0xff, 0xfe, 0, 0xd8]), Fault::Sample),
        (sample(10, &[0]), Fault::Sample),
        (sample(0, b"no end"), Fault::Duration),
        (raw(10, b"\0\x01a\0\0\0\x0astyl\0\0"), Fault::Modifiers),
        (raw(10, b"\0\0\0\0\0\x08blnk"), Fault::Modifiers),
        (sample(10, b"early\n\nlate"), Fault::Text),
    ] {
        let clip = Movie::new(1000, [strip(vec![sample(10, b"first"), bad])]).clip();
        let source = media::spool(&clip.0[..]).unwrap();
        let error = source
            .keep([0])
            .range(..Duration::from_millis(10))
            .subtitles_as(SubtitleFormat::SubRip)
            .unwrap_err();
        let ErrorKind::Refused {
            track: Some(0),
            reason: Refusal::Subtitle { at, kind },
        } = error.kind
        else {
            panic!("{error:?}");
        };
        assert!(at > 0);
        assert_eq!(kind, expected);
    }
}

#[test]
fn check_entry_extensions_and_the_sample_clock() {
    let file = |entry: Vec<u8>| {
        Movie::new(
            1000,
            [Strip::new(
                *b"text",
                atom(*b"tx3g", &entry),
                1000,
                vec![sample(1, b"ok")],
            )],
        )
        .clip()
    };
    for index in [11, 26, 45, 50] {
        let mut head = entry();
        head[index] = 2;
        assert_eq!(refused(&file(head)), Fault::Description, "{index}");
    }
    let copied = [entry(), atom(*b"btrt", &[0; 12]), atom(*b"btrt", &[1; 12])].concat();
    assert_eq!(
        plan(&file(copied.clone()), SubtitleFormat::SubRip)
            .unwrap()
            .cues(),
        1
    );
    for extra in [atom(*b"sinf", &[]), atom(*b"btrt", &[0; 11]), vec![0]] {
        let entry = [copied.clone(), extra].concat();
        assert_eq!(refused(&file(entry)), Fault::Description);
    }
    let mut odd = strip(vec![sample(1001, b"between ticks")]);
    odd.clock = 1_000_000;
    assert_eq!(refused(&Movie::new(1000, [odd]).clip()), Fault::Precision);
    let repeated = speech().with_edits(&[[1000, 0, SPEED], [1000, 0, SPEED]]);
    assert_eq!(refused(&Movie::new(1000, [repeated]).clip()), Fault::Edits);
}

#[test]
fn a_clear_or_new_sample_cannot_interrupt_another() {
    for (index, shift) in [(0, -1), (1, -1), (2, -1), (3, -1)] {
        let mut track = speech();
        track.samples[index].shift = shift;
        assert_eq!(refused(&Movie::new(1000, [track]).clip()), Fault::Timeline);
    }
    let captions = speech().with_handler(*b"clcp");
    assert_eq!(
        refused(&Movie::new(1000, [captions]).clip()),
        Fault::Description
    );
    for handler in [*b"sbtl", *b"subt"] {
        let clip = Movie::new(1000, [speech().with_handler(handler)]).clip();
        assert_eq!(plan(&clip, SubtitleFormat::WebVtt).unwrap().cues(), 3);
    }
}

#[test]
fn visible_end_must_fit_the_movie_and_track_durations_after_editing() {
    for (code, offset) in [(b"mvhd", 20), (b"tkhd", 24)] {
        let edited = speech().with_edits(&[[200, u32::MAX, SPEED], [1350, 500, SPEED]]);
        let mut clip = Movie::new(1000, [edited]).clip();
        let i = clip.0.windows(4).position(|b| b == code).unwrap() + offset;
        clip.0[i..i + 4].copy_from_slice(&1550_u32.to_be_bytes());
        let plan = plan(&clip, SubtitleFormat::WebVtt).unwrap();
        assert_eq!(plan.end(), Duration::from_millis(1550));
        clip.0[i..i + 4].copy_from_slice(&1549_u32.to_be_bytes());
        assert_eq!(refused(&clip), Fault::Timeline);
    }
}

fn styled(data: &[u8], ranges: &[(u16, u16, u8)]) -> Sample {
    let mut result = sample(100, data);
    let mut runs = u16::try_from(ranges.len()).unwrap().to_be_bytes().to_vec();
    for &(start, end, face) in ranges {
        runs.extend(start.to_be_bytes());
        runs.extend(end.to_be_bytes());
        runs.extend([0, 1, face, 16, 255, 255, 255, 255]);
    }
    result.body.extend(atom(*b"styl", &runs));
    result
}

fn with_default(face: u8, samples: Vec<Sample>) -> super::Clip {
    let mut head = entry();
    head[32] = face;
    let track = Strip::new(*b"text", atom(*b"tx3g", &head), 1000, samples);
    Movie::new(1000, [track]).clip()
}

#[test]
fn style_offsets_count_scalars_before_line_ending_conversion() {
    let s = "A🎤e\u{301}é\r\n<&>\u{2028}end";
    for bytes in [s.as_bytes().to_vec(), utf16(s, true), utf16(s, false)] {
        let runs = [(1, 2, 2), (4, 5, 1), (6, 10, 7), (11, 14, 4)];
        let clip = with_default(0, vec![styled(&bytes, &runs)]);
        let vtt = plan(&clip, SubtitleFormat::WebVtt).unwrap();
        assert_eq!(
            text(&vtt),
            concat!(
                "WEBVTT\n\n00:00:00.000 --> 00:00:00.100\n",
                "A<i>🎤</i>e\u{301}<b>é</b>\n",
                "<b><i><u>&lt;&amp;&gt;</u></i></b>\n<u>end</u>\n\n",
            )
        );
        let srt = plan(&clip, SubtitleFormat::SubRip).unwrap_err();
        assert!(matches!(
            srt.kind,
            ErrorKind::Refused {
                reason: Refusal::Subtitle {
                    kind: Fault::Modifiers,
                    ..
                },
                ..
            }
        ));
    }
}

#[test]
fn styles_replace_the_default_and_never_inject_markup() {
    let default_bold = with_default(1, vec![sample(100, b"one")]);
    let srt = plan(&default_bold, SubtitleFormat::SubRip).unwrap_err();
    assert!(matches!(
        srt.kind,
        ErrorKind::Refused {
            reason: Refusal::Subtitle {
                kind: Fault::Modifiers,
                ..
            },
            ..
        }
    ));

    let clip = with_default(
        1,
        vec![
            sample(100, b"one\n<i>\n"),
            sample(100, b""),
            styled(b"apple", &[(1, 3, 0), (3, 4, 6)]),
        ],
    );
    let vtt = plan(&clip, SubtitleFormat::WebVtt).unwrap();
    assert_eq!(
        text(&vtt),
        concat!(
            "WEBVTT\n\n00:00:00.000 --> 00:00:00.100\n<b>one</b>\n<b>&lt;i&gt;</b>\n\n",
            "00:00:00.200 --> 00:00:00.300\n<b>a</b>pp<i><u>l</u></i><b>e</b>\n\n",
        )
    );
    assert_eq!(
        refused(&with_default(8, vec![sample(1, b"x")])),
        Fault::Description
    );
}

#[test]
fn reject_bad_runs_or_changed_appearance_even_after_the_cut() {
    let mut bad = vec![
        styled(b"x", &[(1, 0, 1)]),
        styled(b"xy", &[(0, 2, 1), (1, 2, 2)]),
        styled("🎤".as_bytes(), &[(0, 2, 2)]),
        styled(b"x", &[(0, 1, 8)]),
    ];
    // Count, font, size, color and alpha.
    for at in [12, 18, 20, 21, 24] {
        let mut changed = styled(b"x", &[(0, 1, 2)]);
        changed.body[at] ^= 1;
        bad.push(changed);
    }
    for last in bad {
        let clip = with_default(0, vec![sample(1, b"first"), last]);
        let error = media::spool(&clip.0[..])
            .unwrap()
            .keep([0])
            .range(..Duration::from_millis(1))
            .subtitles_as(SubtitleFormat::WebVtt)
            .unwrap_err();
        assert!(
            matches!(
                error.kind,
                ErrorKind::Refused {
                    reason: Refusal::Subtitle {
                        kind: Fault::Style,
                        ..
                    },
                    ..
                }
            ),
            "{error:?}"
        );
    }

    let mut twice = styled(b"x", &[(0, 1, 2)]);
    twice.body.extend(atom(*b"styl", &[0, 0]));
    assert_eq!(refused(&with_default(0, vec![twice])), Fault::Modifiers);
    for bytes in [&b" \nfirst"[..], b"one\n \t", b"two\r\n\n"] {
        assert_eq!(
            refused(&with_default(1, vec![sample(1, bytes)])),
            Fault::Text
        );
    }
}

#[test]
fn bound_markup_generated_by_many_short_styles() {
    let ranges = (0..u16::MAX)
        .map(|i| (i, i + 1, if i % 2 == 0 { 7 } else { 6 }))
        .collect::<Vec<_>>();
    let dense = styled(&vec![b'x'; usize::from(u16::MAX)], &ranges);
    assert_eq!(refused(&with_default(0, vec![dense])), Fault::Size);
}
