//! Files as they should be.

use media_ogg::{End, ErrorKind, Event, Reader, Step};

use crate::sheet::{FIRST, GOES_ON, LAST, NEVER, Sheet, file, lines, place, read};

#[test]
fn pages_of_other_programs_are_read() {
    // The first page of an Opus file and one of a Vorbis file, both by FFmpeg, whose checksums are its own.
    let opus = b"OggS\0\x02\0\0\0\0\0\0\0\0\x90|Kn\0\0\0\0\xB0D\xF3x\x01\x13OpusHead\x01\x028\x01\x80\xBB\0\0\0\0\0";
    let vorbis =
        b"OggS\0\x02\0\0\0\0\0\0\0\0z\x5C5\x08\0\0\0\0a\xA7yp\x01\x1E\x01vorbis\0\0\0\0\x02\
        D\xAC\0\0\0\0\0\0\x80\xB5\x01\0\0\0\0\0\xB8\x01";
    assert_eq!(
        lines(opus),
        [
            "stream 0 at 0, serial 1850440848",
            "0.0 to 0 ['OpusHead\u{1}\u{2}8\u{1}\u{FFFD}\u{FFFD}\0\0\0\0\0']"
        ]
    );
    assert_eq!(
        lines(vorbis),
        ["stream 0 at 0, serial 137714810", "0.0 to 0 [30]"]
    );
}

#[test]
fn a_packet_ends_with_a_segment_below_255_bytes() {
    let long = [b'x'; 255];
    let packets = [&b"a"[..], b"", &long, b"b", &long.repeat(2)[..509], b""];
    let sheet = Sheet::new(FIRST, 0, 5, &packets);
    assert_eq!(sheet.segments, [1, 0, 255, 0, 1, 255, 254, 0]);
    assert_eq!(
        lines(&sheet.bytes())[1..],
        ["0.0 to 5 ['a' '' 255 'b' 509 '']"]
    );
}

#[test]
fn a_page_can_be_as_long_as_the_table_allows() {
    let body = vec![b'x'; 254 * 255 + 254];
    let full = Sheet::new(FIRST, 0, 5, &[&body]).bytes();
    assert_eq!(full.len() as u64, Reader::MOST - 1);
    assert_eq!(lines(&full)[1..], ["0.0 to 5 [65024]"]);

    let body = vec![b'x'; 255 * 255];
    let pages = [
        Sheet::new(FIRST, 0, NEVER, &[]).open(&body),
        Sheet::new(GOES_ON, 1, 5, &[b""]),
    ];
    assert_eq!(pages[0].bytes().len() as u64, Reader::MOST);
    assert_eq!(
        lines(&file(&pages))[1..],
        ["0.0 [] goes on", "0.1 to 5 [65025]"]
    );
}

#[test]
fn packets_go_over_from_page_to_page() {
    let part = [b'x'; 510];
    let pages = [
        Sheet::new(FIRST, 0, 0, &[b"head"]),
        Sheet::new(0, 1, 3, &[b"a"]).open(&part),
        // One that is all of a page has two pages around it.
        Sheet::new(GOES_ON, 2, NEVER, &[]).open(&part),
        // A page can be empty in between.
        Sheet::new(GOES_ON, 3, NEVER, &[]),
        Sheet::new(GOES_ON, 4, 9, &[b"end", b"b"]).open(&part),
        Sheet::new(GOES_ON | LAST, 5, 12, &[b""]),
    ];
    let whole = file(&pages);
    assert_eq!(
        lines(&whole)[1..],
        [
            "0.0 to 0 ['head']",
            "0.1 to 3 ['a'] goes on",
            "0.2 [] goes on",
            "0.3 [] goes on",
            "0.4 to 9 [1023 'b'] goes on",
            "0.5 to 12 [510] last",
        ]
    );
    // Where the pieces are.
    let (events, _) = read(&whole);
    let Event::Page(page) = &events[5] else {
        panic!("{events:?}")
    };
    let starts: Vec<_> = pages
        .iter()
        .scan(0, |at, page| {
            let start = *at;
            *at += page.bytes().len() as u64;
            Some(start)
        })
        .collect();
    let pieces: Vec<_> = page.packets[0].ranges().collect();
    let first = starts[1] + 27 + 3 + 1;
    let second = starts[2] + 27 + 2;
    let third = starts[4] + 27 + 4;
    assert_eq!(
        pieces,
        [first..first + 510, second..second + 510, third..third + 3]
    );
}

#[test]
fn an_empty_page_does_not_end_a_packet() {
    // RFC 7845 (section 3) goes by the pages before and after that have some of a packet.
    let pages = [
        Sheet::new(FIRST, 0, 0, &[b"head"]),
        Sheet::new(0, 1, NEVER, &[]).open(&[b'x'; 255]),
        Sheet::new(0, 2, NEVER, &[]),
        Sheet::new(GOES_ON, 3, 9, &[b"end"]),
    ];
    assert_eq!(
        lines(&file(&pages))[1..],
        [
            "0.0 to 0 ['head']",
            "0.1 [] goes on",
            "0.2 [] goes on",
            "0.3 to 9 [258]",
        ]
    );
}

#[test]
fn a_last_page_can_be_empty() {
    let pages = [
        Sheet::new(FIRST, 0, 0, &[b"head"]),
        Sheet::new(LAST, 1, NEVER, &[]),
    ];
    assert_eq!(
        lines(&file(&pages))[1..],
        ["0.0 to 0 ['head']", "0.1 [] last"]
    );
}

#[test]
fn pages_after_the_last_one_are_still_given() {
    let pages = [
        Sheet::new(FIRST, 0, 0, &[b"head"]),
        Sheet::new(LAST, 1, 5, &[b"a"]),
        Sheet::new(0, 2, 9, &[b"b"]),
    ];
    assert_eq!(
        lines(&file(&pages))[1..],
        ["0.0 to 0 ['head']", "0.1 to 5 ['a'] last", "0.2 to 9 ['b']"]
    );
}

#[test]
fn page_numbers_can_start_anywhere_and_wrap() {
    let pages = [
        Sheet::new(FIRST, u32::MAX, 0, &[b"head"]),
        Sheet::new(0, 0, 5, &[b"a"]),
    ];
    assert_eq!(
        lines(&file(&pages))[1..],
        ["0.4294967295 to 0 ['head']", "0.0 to 5 ['a']"]
    );
}

#[test]
fn streams_run_side_by_side() {
    let part = [b'x'; 255];
    let pages = [
        Sheet::new(FIRST, 0, 0, &[b"one"]),
        Sheet::new(FIRST, 0, 0, &[b"two"]).of(3),
        Sheet::new(0, 1, 5, &[b"a"]).open(&part),
        Sheet::new(0, 1, 50, &[b"A"]).of(3).open(&part),
        Sheet::new(GOES_ON | LAST, 2, 9, &[b"bc"]),
        Sheet::new(GOES_ON | LAST, 2, 90, &[b"BCD"]).of(3),
    ];
    assert_eq!(
        lines(&file(&pages)),
        [
            "stream 0 at 0, serial 7",
            "0.0 to 0 ['one']",
            "stream 1 at 31, serial 3",
            "1.0 to 0 ['two']",
            "0.1 to 5 ['a'] goes on",
            "1.1 to 50 ['A'] goes on",
            "0.2 to 9 [257] last",
            "1.2 to 90 [258] last",
        ]
    );
}

#[test]
fn a_file_behind_another_starts_again() {
    let first = [
        Sheet::new(FIRST, 0, 0, &[b"one"]),
        Sheet::new(LAST, 1, 5, &[b"a"]),
    ];
    let second = [
        Sheet::new(FIRST, 0, 0, &[b"two"]),
        Sheet::new(LAST, 1, 5, &[b"b"]),
    ];
    // With another number, as RFC 3533 wants it, and with the same.
    for serial in [8, 7] {
        let second = second.clone().map(|page| page.of(serial));
        let whole = file(&[&first[..], &second].concat());
        let stream = format!("stream 0 at 60, serial {serial}");
        assert_eq!(
            lines(&whole),
            [
                "stream 0 at 0, serial 7",
                "0.0 to 0 ['one']",
                "0.1 to 5 ['a'] last",
                "next file at 60",
                &stream,
                "0.0 to 0 ['two']",
                "0.1 to 5 ['b'] last",
            ]
        );
    }
}

#[test]
fn a_stream_of_one_page_can_be_followed_by_another_file() {
    // Nothing but the number tells that these are two files.
    let pages = [
        Sheet::new(FIRST | LAST, 0, 5, &[b"one"]),
        Sheet::new(FIRST | LAST, 0, 5, &[b"two"]),
    ];
    assert_eq!(
        lines(&file(&pages)),
        [
            "stream 0 at 0, serial 7",
            "0.0 to 5 ['one'] last",
            "next file at 31",
            "stream 0 at 31, serial 7",
            "0.0 to 5 ['two'] last",
        ]
    );
}

#[test]
fn streams_are_limited() {
    let page = |serial| Sheet::new(FIRST, 0, 0, &[b"head"]).of(serial);
    let most: Vec<_> = (0..1024).map(page).collect();
    assert_eq!(lines(&file(&most)).len(), 2048);
    let more: Vec<_> = (0..1025).map(page).collect();
    let (events, error) = read(&file(&more));
    assert_eq!(events.len(), 2048);
    let error = error.expect("one too many");
    assert_eq!(
        (error.at, error.kind),
        (1024 * 32, ErrorKind::TooManyStreams)
    );
    assert_eq!(error.to_string(), "byte 32768: too many streams");
}

/// What `ends` says of the last `tail` bytes, once the reader has given `count` events.
fn ends(file: &[u8], count: usize, tail: usize) -> Option<Vec<Option<(u64, bool)>>> {
    let mut reader = Reader::new(file.len() as u64);
    for _ in 0..count {
        assert!(matches!(reader.read(0, file), Ok(Step::Event(_))));
    }
    let at = file.len() - tail;
    let ends = reader.ends(at as u64, &file[at..])?;
    let tell = |end: End| (end.position, end.is_last);
    Some(ends.into_iter().map(|end| end.map(tell)).collect())
}

#[test]
fn the_end_of_a_stream_is_in_the_last_part_of_a_file() {
    let pages = [
        Sheet::new(FIRST, 0, 0, &[b"one"]),
        Sheet::new(FIRST, 0, 0, &[b"two"]).of(3),
        Sheet::new(0, 1, 5, &[b"a"]),
        Sheet::new(0, 1, 50, &[b"A"]).of(3),
        Sheet::new(0, 2, 9, &[b"bc"]),
        Sheet::new(LAST, 3, NEVER, &[]),
    ];
    let whole = file(&pages);
    let all = Some(vec![Some((9, true)), Some((50, false))]);
    assert_eq!(ends(&whole, 4, whole.len()), all);
    let tail = pages[3..]
        .iter()
        .map(|page| page.bytes().len())
        .sum::<usize>();
    assert_eq!(ends(&whole, 4, tail), all);
    assert_eq!(ends(&whole, 4, tail + 5), all, "within a page");
    // One byte less, and the second stream has no page there.
    assert_eq!(ends(&whole, 4, tail - 1), Some(vec![Some((9, true)), None]));
    assert_eq!(
        ends(&whole, 4, 27),
        Some(vec![None, None]),
        "no page says when"
    );
    assert_eq!(ends(&whole, 4, 0), Some(vec![None, None]));
    assert_eq!(ends(&whole, 2, tail), None, "only one stream is known yet");

    let mut reader = Reader::new(whole.len() as u64);
    while !matches!(reader.read(0, &whole), Ok(Step::Done)) {}
    let at = whole.len() - tail;
    let ends = reader.ends(at as u64, &whole[at..]).expect("one file");
    let places = ends.iter().map(|end| end.map(|end| end.at));
    // The last page of the first one has no position, so it is the one before.
    let second = whole.len() as u64 - tail as u64;
    let first = whole.len() as u64 - 27 - pages[4].bytes().len() as u64;
    assert!(places.eq([Some(first), Some(second)]), "{ends:?}");
}

/// Its first page is damaged, so it isn't read. But it is no reason to believe that it is of another file.
#[test]
fn a_stream_without_a_start_is_not_another_file() {
    let mut pages = [
        Sheet::new(FIRST, 0, 0, &[b"one"]),
        Sheet::new(FIRST, 0, 0, &[b"two"]).of(3),
        Sheet::new(0, 1, 0, &[b"tags"]).of(3),
        Sheet::new(0, 1, 5, &[b"a"]),
        Sheet::new(LAST, 2, 50, &[b"A"]).of(3),
        Sheet::new(LAST, 2, 9, &[b"b"]),
    ]
    .map(|page| page.bytes());
    pages[1][28] ^= 1;
    let whole = pages.concat();
    // The first stream and its page, what is passed over, and the next page.
    assert_eq!(
        ends(&whole, 4, whole.len()),
        Some(vec![Some((9, true))]),
        "all of it"
    );
    let tail = pages[4].len() + pages[5].len();
    assert_eq!(ends(&whole, 4, tail), Some(vec![Some((9, true))]));
    // It was not come by yet.
    assert_eq!(ends(&whole, 2, tail), None);
    // It starts after all, which is only right for another file.
    let start = Sheet::new(FIRST, 0, 0, &[b"two"]).of(3).bytes();
    let joined = [whole, start].concat();
    assert_eq!(ends(&joined, 4, joined.len()), None);
}

#[test]
fn no_end_is_given_if_another_file_follows() {
    let first = file(&[
        Sheet::new(FIRST, 0, 0, &[b"one"]),
        Sheet::new(LAST, 1, 5, &[b"a"]),
    ]);
    let other = file(&[
        Sheet::new(FIRST, 0, 0, &[b"two"]).of(8),
        Sheet::new(LAST, 1, 9, &[b"b"]).of(8),
    ]);
    let twice = [first.clone(), other].concat();
    assert_eq!(ends(&twice, 2, twice.len()), None);
    assert_eq!(ends(&twice, 2, 29), None);
    let same = first.repeat(2);
    assert_eq!(ends(&same, 2, same.len()), None);
    assert_eq!(ends(&same, 2, 60), None);
    // As the docs say, this can't be told.
    assert_eq!(ends(&same, 2, 29), Some(vec![Some((5, true))]));
}

#[test]
fn flags_without_a_meaning_do_not_matter() {
    let pages = [
        Sheet::new(FIRST | 0x40, 0, 0, &[b"head"]),
        Sheet::new(LAST | 0x08, 1, 5, &[b"a"]),
    ];
    assert_eq!(
        lines(&file(&pages))[1..],
        ["0.0 to 0 ['head']", "0.1 to 5 ['a'] last"]
    );
}

#[test]
fn what_the_file_got_after_it_was_measured_is_left_out() {
    let pages = [
        Sheet::new(FIRST, 0, 0, &[b"head"]),
        Sheet::new(0, 1, 5, &[b"a"]),
        Sheet::new(0, 2, 9, &[b"b"]),
    ];
    let whole = file(&pages);
    let second = pages[0].bytes().len();
    let third = second + pages[1].bytes().len();
    for len in [third, third + 5] {
        let mut reader = Reader::new(len as u64);
        let mut ranges = Vec::new();
        while let Step::Event(event) = reader.read(0, &whole).expect("a stream") {
            match event {
                Event::Page(page) => ranges.push(place(&page.range)),
                Event::Skipped(skipped) => ranges.push(place(&skipped.range)),
                _ => {}
            }
        }
        let mut expected = vec![0..second, second..third];
        expected.extend((len > third).then_some(third..len));
        assert_eq!(ranges, expected);
    }
}
