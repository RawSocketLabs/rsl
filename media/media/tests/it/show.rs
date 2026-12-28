//! A file described as text.

use std::fs::File;

use tempfile::TempDir;

use crate::clip::{Clip, element, entry, matroska, words};

/// The lines about a clip after the first, which has its path.
fn lines(clip: &Clip) -> Vec<String> {
    let source = clip.open().expect("it opens");
    source.to_string().lines().skip(1).map(Into::into).collect()
}

#[test]
fn a_matroska_file_says_what_was_not_checked() {
    let expected = [
        "  0  video  H.264  160x90, 29.97 fps",
        "  1  audio  AAC    48000 Hz, 1 channel  eng",
        "the frames were not read: lengths and rates are what the file says",
        "not read: Tags at byte 509",
    ];
    assert_eq!(lines(&Clip::load("talk.mkv")), expected);
}

#[test]
fn encryption_is_shown() {
    let lines = lines(&Clip::load("talk.enc.mp4"));
    assert_eq!(
        lines[0],
        "  0  video  H.264, encrypted  160x90, 29.97 fps    0:02.002"
    );
}

#[test]
fn text_from_a_file_can_not_control_the_terminal() {
    // It would clear the screen, and then turn the direction of the text.
    let clip =
        Clip::load("talk.mkv").patch(b"V_MPEG4/ISO/AVC", "\u{1B}[2J\u{202E}/ISO/AVC".as_bytes());
    let line = &lines(&clip)[0];
    assert!(
        line.starts_with(r"  0  video  \u{1b}[2J\u{202e}/ISO/AVC  160x90"),
        "{line}"
    );
}

/// A line that ends early, or runs on, would look like something this crate said.
#[test]
fn a_name_stays_in_its_column() {
    let line = |name: &str| {
        let track = [entry(2, "A_OPUS"), element(&[0x53, 0x6E], name.as_bytes())].concat();
        lines(&matroska(&[track]))[0].clone()
    };
    let shown = line("a\nb\u{2028}c\u{61C}d");
    assert!(shown.ends_with(r"  a\u{a}b\u{2028}c\u{61c}d"), "{shown}");
    let long = "\u{E9}".repeat(80);
    assert!(line(&long).ends_with(&format!("  {long}")));
    assert!(line(&format!("{long}x")).ends_with(&format!("  {long}\u{2026}")));
}

#[test]
fn hours_are_shown_if_there_are_any() {
    let first_line = |milliseconds: u32| {
        let clip = Clip::load("talk.mp4").rewrite(&[b"moov", b"trak", b"edts", b"elst"], |table| {
            *table = words(&[0, 1, milliseconds * 240, 2002, 0x1_0000]);
        });
        lines(&clip)[0].clone()
    };
    assert!(first_line(3_723_120).ends_with("  1:02:03.120"));
    assert!(first_line(3_599_999).ends_with("  59:59.999"));
}

#[test]
fn sizes_are_in_the_unit_that_fits() {
    let folder = TempDir::new().expect("temporary folder");
    let path = folder.path().join("clip");
    std::fs::write(&path, Clip::load("talk.mkv").0).expect("written");
    // Past its end the file has zeros that take no room.
    let file = File::options().write(true).open(&path).expect("opened");
    for (size, text) in [
        (999_949, "  999.9 kB  "),
        (999_950, "  1.0 MB  "),
        (1_500_000_000, "  1.5 GB  "),
    ] {
        file.set_len(size).expect("made longer");
        let shown = media::open(&path).expect("it opens").to_string();
        assert!(
            shown.lines().next().expect("a line").contains(text),
            "{shown}"
        );
    }
}
