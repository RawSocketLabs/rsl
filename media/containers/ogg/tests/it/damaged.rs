//! Files that are damaged, cut off, or none at all.

use media_ogg::{ErrorKind, Event, Reader, Step};

use crate::sheet::{FIRST, GOES_ON, LAST, NEVER, Sheet, drive, file, lines, place, read};

/// Five pages of one stream, where a packet starts on the second and ends on the fourth.
fn pages() -> Vec<Vec<u8>> {
    let part = [b'x'; 255];
    let pages = [
        Sheet::new(FIRST, 0, 0, &[b"head"]),
        Sheet::new(0, 1, 5, &[b"a"]).open(&part),
        Sheet::new(GOES_ON, 2, NEVER, &[]).open(&part),
        Sheet::new(GOES_ON, 3, 9, &[b"end", b"b"]),
        Sheet::new(LAST, 4, 12, &[b"c"]),
    ];
    pages.iter().map(Sheet::bytes).collect()
}

#[test]
fn what_a_missing_page_takes_with_it() {
    let left = |missing: usize| {
        let mut pages = pages();
        pages.remove(missing);
        lines(&pages.concat())
    };
    // The start of the packet, so its end is of no use.
    assert_eq!(
        left(1)[2..],
        [
            "0.2 [] gap broken",
            "0.3 to 9 ['b'] broken",
            "0.4 to 12 ['c'] last"
        ]
    );
    // The middle: what is there of both sides must not be put together.
    assert_eq!(
        left(2)[2..],
        [
            "0.1 to 5 ['a'] goes on",
            "0.3 to 9 ['b'] gap broken",
            "0.4 to 12 ['c'] last"
        ]
    );
    // The end, and `b` too, which only the number can tell.
    assert_eq!(
        left(3)[2..],
        [
            "0.1 to 5 ['a'] goes on",
            "0.2 [] goes on",
            "0.4 to 12 ['c'] gap broken last"
        ]
    );
    assert_eq!(left(4).len(), 5);
}

#[test]
fn no_page_is_lost_but_a_packet_is() {
    // It is said to go on, and the next page doesn't.
    let part = [b'x'; 255];
    let pages = [
        Sheet::new(FIRST, 0, 0, &[b"head"]).open(&part),
        Sheet::new(0, 1, 5, &[b"a"]),
        // This one goes on with nothing.
        Sheet::new(GOES_ON, 2, 9, &[b"b", b"c"]),
    ];
    assert_eq!(
        lines(&file(&pages))[1..],
        [
            "0.0 to 0 ['head'] goes on",
            "0.1 to 5 ['a'] broken",
            "0.2 to 9 ['c'] broken"
        ]
    );
}

#[test]
fn a_page_with_a_wrong_checksum_is_passed_over() {
    let whole = pages();
    let start = whole[0].len() + whole[1].len();
    let end = start + whole[2].len();
    // Every byte of a page counts, but in its first four it isn't one any more.
    for at in 0..whole[2].len() {
        let mut pages = whole.clone();
        pages[2][at] ^= 0x10;
        let found = lines(&pages.concat());
        // These are the version, and sizes that go past the end of the file.
        let reason = match at {
            0..5 => "NoPage",
            26 => "Truncated",
            _ => "Checksum",
        };
        assert_eq!(
            found[3],
            format!("skipped {start}..{end} {reason}"),
            "byte {at}"
        );
        assert_eq!(found[4], "0.3 to 9 ['b'] gap broken", "byte {at}");
    }
}

#[test]
fn bytes_between_pages_are_reported_once() {
    let [head, .., last] = &pages()[..] else {
        panic!("five pages")
    };
    // Things that look like the start of a page.
    for junk in [
        &b"x"[..],
        b"OggS",
        b"OggOggS\0",
        b"OggS\0\0OggS\x01",
        &[0; 1000],
        b"OOOgg",
    ] {
        let whole = [junk, head, junk, last, junk].concat();
        let (events, error) = read(&whole);
        assert_eq!(error, None);
        let skipped: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Skipped(skipped) => Some(place(&skipped.range)),
                _ => None,
            })
            .collect();
        let [one, two] = [junk.len(), junk.len() * 2 + head.len()];
        let expected = [
            0..one,
            one + head.len()..two,
            whole.len() - one..whole.len(),
        ];
        assert_eq!(skipped, expected, "{junk:?}");
        let at = whole.len() - last.len() * 2 - junk.len();
        let ends = |at: usize| {
            let mut reader = Reader::new(whole.len() as u64);
            while !matches!(reader.read(0, &whole), Ok(Step::Event(Event::Page(_)))) {}
            reader.ends(at as u64, &whole[at..]).expect("one file")[0].map(|end| end.position)
        };
        assert_eq!(ends(at), Some(12), "{junk:?}");
    }
}

#[test]
fn a_page_inside_a_damaged_one_is_found() {
    // The size of the second is wrong and covers others, up to somewhere in the file or past its end.
    for (segments, reason) in [(3, "Checksum"), (200, "Truncated")] {
        let mut whole = pages();
        whole[1][26] = segments;
        let found = lines(&whole.concat());
        assert!(found[2].ends_with(reason), "{found:?}");
        assert_eq!(found[3], "0.2 [] gap broken");
    }
}

#[test]
fn only_what_goes_on_after_the_file_is_truncated() {
    let [head, second, ..] = &pages()[..] else {
        panic!("five pages")
    };
    let cut = &second[..28];
    for (junk, reason) in [
        // Another version, and a page that is all there but has a wrong checksum.
        (&[&b"OggS\x01"[..], &[0; 100]].concat()[..], "NoPage"),
        (&[&b"OggS"[..], &[0; 23]].concat(), "Checksum"),
        (cut, "Truncated"),
        (&cut[..27], "Truncated"),
        (&cut[..26], "Truncated"),
        (b"OggS", "Truncated"),
    ] {
        let found = lines(&[head, junk].concat());
        let end = head.len() + junk.len();
        let expected = format!("skipped {}..{end} {reason}", head.len());
        assert_eq!(found.last(), Some(&expected));
    }
}

#[test]
fn a_page_in_a_packet_is_part_of_it() {
    let inner = Sheet::new(FIRST, 0, 0, &[b"inner"]).of(9).bytes();
    let whole = Sheet::new(FIRST, 0, 0, &[&inner]).bytes();
    assert_eq!(lines(&whole), ["stream 0 at 0, serial 7", "0.0 to 0 [33]"]);
}

#[test]
fn pages_of_a_stream_without_a_start_are_passed_over() {
    let [head, _, _, _, last] = &pages()[..] else {
        panic!("five pages")
    };
    let other = Sheet::new(0, 5, 5, &[b"a"]).of(3).bytes();
    let whole = [&other[..], head, &other, &other, last].concat();
    assert_eq!(
        lines(&whole),
        [
            "skipped 0..29 NoStream",
            "stream 0 at 29, serial 7",
            "0.0 to 0 ['head']",
            "skipped 61..119 NoStream",
            "0.4 to 12 ['c'] gap last",
        ]
    );
}

#[test]
fn a_file_can_end_anywhere() {
    let pages = pages();
    let whole = pages.concat();
    let ends: Vec<_> = (1..=pages.len())
        .map(|count| pages[..count].concat().len())
        .collect();
    for len in 1..whole.len() {
        let (events, error) = read(&whole[..len]);
        let count = ends.iter().filter(|&&end| end <= len).count();
        let start = count.checked_sub(1).map_or(0, |last| ends[last]);
        let found = events
            .iter()
            .filter(|event| matches!(event, Event::Page(_)))
            .count();
        assert_eq!(found, count, "{len}");
        if start < len {
            let Some(Event::Skipped(skipped)) = events.last() else {
                panic!("{len}: {events:?}")
            };
            assert_eq!(place(&skipped.range), start..len);
            // Even fewer than four bytes are the start of a page, but they could be anything.
            let reason = if len - start < 4 {
                "NoPage"
            } else {
                "Truncated"
            };
            assert_eq!(format!("{:?}", skipped.reason), reason, "{len}");
        }
        assert_eq!(error.is_some(), count == 0, "{len}");
    }
}

#[test]
fn what_is_no_ogg_file_is_an_error() {
    let (events, error) = read(b"");
    let error = error.expect("no stream");
    assert_eq!(
        (events.len(), error.at, error.kind),
        (0, 0, ErrorKind::NoStream)
    );
    let (events, error) = read(&[b'O'; 1000]);
    let error = error.expect("no stream");
    assert_eq!(
        (events.len(), error.at, error.kind),
        (1, 1000, ErrorKind::NoStream)
    );
    assert_eq!(
        error.to_string(),
        "byte 1000: no Ogg stream starts before here"
    );
}

#[test]
fn a_file_is_known_by_its_first_bytes() {
    for start in [&b""[..], b"Ogg", b"OggS", b"OggS\0\x02"] {
        assert!(Reader::may_start_with(start), "{start:?}");
    }
    for start in [&b"O_"[..], b"RIFF", b"ID3\x04"] {
        assert!(!Reader::may_start_with(start), "{start:?}");
    }
}

#[test]
fn a_file_made_to_take_long_is_given_up() {
    // A page of 65,307 bytes could start at each header, and none has the right checksum.
    let header = [&b"OggS"[..], &[0; 22], &[255]].concat();
    let table = vec![255; 255];
    let unit = [&header[..], &table].concat();
    let whole = unit.repeat((1 << 19) / unit.len());
    // That a file claims to be larger, which costs nothing, doesn't change when.
    for size in [whole.len() as u64, 1 << 40] {
        let bytes = |range| whole.get(place(&range)).unwrap_or_default().to_vec();
        let (events, error) = drive(size, bytes);
        let error = error.expect("it takes too long");
        let [Event::Skipped(skipped)] = &events[..] else {
            panic!("{events:?}")
        };
        assert_eq!(skipped.range, 0..error.at);
        assert_eq!(error.kind, ErrorKind::TooDamaged);
        let summed = (error.at / unit.len() as u64 + 1) * Reader::MOST;
        let most = error.at * 16 + (1 << 24);
        assert!((most..most + Reader::MOST).contains(&summed), "{summed}");
    }

    let start = pages().remove(0);
    let mut reader = Reader::new(1 << 40);
    assert!(matches!(reader.read(0, &start), Ok(Step::Need(_))));
    assert_eq!(reader.ends(0, &whole), None);
}
