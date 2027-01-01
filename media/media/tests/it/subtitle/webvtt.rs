//! Native Matroska `WebVTT` preserves syntax and restores inline times.

use super::{
    Clip, Duration, ErrorKind, Fault, Refusal, SubtitleFormat, cue, element, entry, group, movie,
    plan, refused, text,
};

fn native(header: &[u8], blocks: &[Vec<u8>]) -> Clip {
    let track = [entry(17, "S_TEXT/WEBVTT"), element(&[0x63, 0xa2], header)].concat();
    movie(&[track], 1_000_000, 0, blocks)
}

fn addition(id: u8, body: &[u8]) -> Vec<u8> {
    let more = [element(&[0xee], &[id]), element(&[0xa5], body)].concat();
    element(&[0x75, 0xa1], &element(&[0xa6], &more))
}

fn with(at: i16, body: &[u8], extra: &[u8]) -> Vec<u8> {
    let length = element(&[0x9b], &1000_u16.to_be_bytes());
    group(1, at, 0, body, &[&length[..], extra].concat())
}

fn failure(error: &media::Error) -> Fault {
    let ErrorKind::Refused {
        reason: Refusal::Subtitle { kind, .. },
        ..
    } = error.kind
    else {
        panic!("{error:?}")
    };
    kind
}

#[test]
fn native_text_preserves_markup_settings_comments_and_rebases_timestamps() {
    let clip = native(
        b"WEBVTT training\r\n\r\nSTYLE\r\n::cue {color: lime}\r\n\r\nNOTE Global",
        &[
            with(0, b"old", &addition(1, b"\nold\nNOTE skip this")),
            with(
                1500,
                b"<v Alex>Hi &amp; <00:00.250><i>bye</i></v>",
                &addition(
                    1,
                    b"line:10% align:start\r\nintro\r\nNOTE One\r\nline two\r\n\r\nNOTE Two",
                ),
            ),
            with(2000, "雪".as_bytes(), &addition(1, b"position:20%\n\n")),
            cue(2100, 100, b"last"),
        ],
    );
    let full = plan(&clip, SubtitleFormat::WebVtt).unwrap();
    assert_eq!(full.cues(), 4);
    assert!(text(&full).contains("<00:00:01.750>"));
    let source = media::spool(&clip.0[..]).unwrap();
    let ms = Duration::from_millis;
    let result = source
        .keep([0])
        .range(ms(1550)..ms(2300))
        .subtitles_as(SubtitleFormat::WebVtt)
        .unwrap();
    assert_eq!(result.first(), Duration::ZERO);
    assert_eq!(result.end(), ms(750));
    assert_eq!(
        text(&result),
        concat!(
            "WEBVTT training\n\nSTYLE\n::cue {color: lime}\n\nNOTE Global\n\n",
            "NOTE One\nline two\n\nNOTE Two\n\nintro\n",
            "00:00:00.000 --> 00:00:00.750 line:10% align:start\n",
            "<v Alex>Hi &amp; <00:00:00.200><i>bye</i></v>\n\n",
            "00:00:00.450 --> 00:00:00.750 position:20%\n雪\n\n",
            "00:00:00.550 --> 00:00:00.650\nlast\n\n",
        )
    );
    let error = plan(&clip, SubtitleFormat::SubRip).unwrap_err();
    assert_eq!(failure(&error), Fault::WebVttOutput);
}

#[test]
fn timestamps_must_strictly_fit_both_clocks() {
    let item = |s: &str| native(b"WEBVTT", &[cue(1000, 1000, s.as_bytes())]);
    for tag in [
        "<00:00.000>",
        "<00:01.000>",
        "<00:00.500><00:00.499>",
        "<00:00.500><00:00.500>",
        "<00:60.500>",
        "<00:00.2>",
        "<1:02.345>",
        "<00:00:00.00x>",
        "<18446744073709551615:00:00.001>",
        "<01:02:03:04.000>",
    ] {
        assert_eq!(refused(&item(tag)), Fault::Timestamp, "{tag}");
    }
    let clip = item("one <00:00:00.500>two");
    let source = media::spool(&clip.0[..]).unwrap();
    for (a, b) in [(1500, 2000), (1600, 2000), (0, 1500), (0, 1300)] {
        let error = source
            .keep([0])
            .range(Duration::from_millis(a)..Duration::from_millis(b))
            .subtitles_as(SubtitleFormat::WebVtt)
            .unwrap_err();
        assert_eq!(failure(&error), Fault::ClippedTimestamp);
    }
}

#[test]
fn malformed_globals_and_additions_are_never_silently_discarded() {
    for header in [
        b"".as_slice(),
        b"WEBVTTT",
        b"WEBVTT\ntext",
        b"WEBVTT\n\nother",
        b"WEBVTT\n\nNOTE not --> a cue",
        b"WEBVTT\0",
        b"WEBVTT\n\nSTYLE",
    ] {
        assert_eq!(refused(&native(header, &[cue(0, 1, b"ok")])), Fault::Header);
    }
    for extra in [
        addition(1, b"\n"),
        addition(1, b"\nname"),
        addition(1, b"\nid --> more\n"),
        addition(1, b"\nid\rNOTE hidden\n"),
        addition(1, b"size:10%\rname\nNOTE hidden\n"),
        addition(1, b"\nid\nunknown"),
        addition(1, b"align:start align:end\n\n"),
        addition(1, b"line\n\n"),
        addition(1, b"\n\xff\n"),
        addition(2, b"\n\n"),
        [addition(1, b"\n\n"), addition(1, b"\n\n")].concat(),
    ] {
        let clip = native(b"WEBVTT", &[with(10, b"cue", &extra)]);
        assert_eq!(refused(&clip), Fault::Addition);
    }
    assert_eq!(
        refused(&native(b"WEBVTT", &[cue(0, 1, b"more --> text")])),
        Fault::WebVttText
    );
}

#[test]
fn cue_identifiers_cannot_be_confused_with_block_types() {
    for id in [
        "NOTE x",
        "STYLED",
        "REGION",
        "WEBVTT-id",
        "\u{feff}WEBVTT-id",
        "  ",
    ] {
        let extra = addition(1, format!("\n{id}\n").as_bytes());
        let clip = native(b"WEBVTT", &[with(0, b"words", &extra)]);
        assert_eq!(refused(&clip), Fault::CueId);
    }
}

#[test]
fn native_text_keeps_permitted_whitespace_and_annotation_characters() {
    let clip = native(
        b"WEBVTT source --> destination\n\nSTYLE\n \t",
        &[cue(0, 10, b"<v A < B>first\n  \nthird</v>")],
    );
    let export = plan(&clip, SubtitleFormat::WebVtt).unwrap();
    assert_eq!(
        text(&export),
        concat!(
            "WEBVTT source --> destination\n\nSTYLE\n \t\n\n",
            "00:00:00.000 --> 00:00:00.010\n<v A < B>first\n  \nthird</v>\n\n",
        )
    );
}

#[test]
fn settings_use_exact_percentages_and_named_regions() {
    let header = b"WEBVTT\n\nREGION\nid:left width:30% lines:2\nregionanchor:00%,100.0% viewportanchor:5%,95% scroll:up";
    let line = |s: &str| with(0, b"text", &addition(1, format!("{s}\n\n").as_bytes()));
    for settings in [
        "region:left position:5.5%,line-left align:center",
        "line:-1,end size:0100.0% vertical:rl",
    ] {
        let file = native(header, &[line(settings)]);
        let ok = plan(&file, SubtitleFormat::WebVtt).unwrap();
        assert!(text(&ok).contains(settings));
    }
    for settings in [
        "region:right",
        "size:100.0000000000000001%",
        "size:0.%",
        "position:101%",
        "align:unknown",
        "line:-5%",
        "line:+1",
        "line:1,right",
        "vertical:tb",
    ] {
        assert_eq!(refused(&native(header, &[line(settings)])), Fault::Addition);
    }
    for bad in [
        "REGION\nwidth:50%",
        "REGION\nid:a\n\nREGION\nid:a",
        "REGION\nid:a width:120%",
        "REGION\nid:a regionanchor:1%,11",
        "REGION\nid:a id:b",
    ] {
        let header = format!("WEBVTT\n\n{bad}");
        assert_eq!(
            refused(&native(header.as_bytes(), &[line("")])),
            Fault::Header
        );
    }
}

#[test]
fn skipped_cues_still_participate_in_validation() {
    let named = addition(1, b"\nfoo\n");
    let first = with(0, b"ok", &named);
    for (last, why) in [
        (with(1500, b"duplicate", &named), Fault::DuplicateId),
        (cue(1500, 10, b"outside <00:00.123>"), Fault::Timestamp),
        (
            with(1500, b"malformed", &addition(2, b"\n\n")),
            Fault::Addition,
        ),
        (
            with(1500, b"large", &addition(1, &vec![b'x'; 1 << 20])),
            Fault::Size,
        ),
    ] {
        let clip = native(b"WEBVTT", &[first.clone(), last]);
        let error = media::spool(&clip.0[..])
            .unwrap()
            .range(..Duration::from_secs(1))
            .subtitles_as(SubtitleFormat::WebVtt)
            .unwrap_err();
        assert_eq!(failure(&error), why);
    }
}
