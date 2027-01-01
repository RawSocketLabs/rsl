//! Files made at random: every packet has to come back, and from a damaged one nothing that never was in it.

use std::collections::BTreeMap;

use media_ogg::{Event, Page, Reader, Step};
use proptest::prelude::*;

use crate::sheet::{FIRST, GOES_ON, LAST, NEVER, Sheet, bytes, file, place, read, segments};

/// The packets of a stream, and after how many segments a page ends each time.
#[derive(Clone, Debug)]
struct Plan {
    packets: Vec<Vec<u8>>,
    breaks: Vec<usize>,
}

/// Each packet starts with its place, so that none is like another.
fn plan() -> impl Strategy<Value = Plan> {
    let size = prop_oneof![0..20_usize, 250..260_usize, 505..515_usize, 0..3000_usize];
    let packets = prop::collection::vec((size, any::<u8>()), 1..20);
    let breaks = prop::collection::vec(1..=12_usize, 1..10);
    (packets, breaks).prop_map(|(sizes, breaks)| {
        let packets = sizes.iter().enumerate().map(|(place, &(size, byte))| {
            let mut packet = format!("{place:02}").into_bytes();
            // What a page starts with is in there now and then, too.
            let filler = [&b"OggS\0\0"[..], &[byte; 90]].concat();
            packet.extend(filler.iter().cycle().take(size));
            packet
        });
        Plan {
            packets: packets.collect(),
            breaks,
        }
    })
}

impl Plan {
    /// Its pages, the first with one packet only. The position is how many packets are over.
    fn pages(&self, serial: u32) -> Vec<Sheet> {
        let mut pages = vec![Sheet::new(FIRST, 0, 1, &[&self.packets[0]]).of(serial)];
        let mut page = Sheet::new(0, 1, NEVER, &[]).of(serial);
        let mut breaks = self.breaks.iter().cycle();
        let mut most = *breaks.next().unwrap();
        for (place, packet) in self.packets.iter().enumerate().skip(1) {
            let mut left = &packet[..];
            let sizes: Vec<_> = segments(packet.len()).collect();
            for (index, &size) in sizes.iter().enumerate() {
                if page.segments.len() == most {
                    let flags = if index == 0 { 0 } else { GOES_ON };
                    let next = Sheet::new(flags, page.number + 1, NEVER, &[]).of(serial);
                    pages.push(std::mem::replace(&mut page, next));
                    most = *breaks.next().unwrap();
                }
                let (now, rest) = left.split_at(size.into());
                page.segments.push(size);
                page.body.extend(now);
                left = rest;
            }
            page.position = place as u64 + 1;
        }
        page.flags |= LAST;
        pages.push(page);
        pages
    }
}

/// The pages of all streams, first those that start one, then one of whichever `order` says.
fn mixed(plans: &[Plan], order: &[usize]) -> Vec<Sheet> {
    let mut streams: Vec<_> = (1..)
        .zip(plans)
        .map(|(serial, plan)| plan.pages(serial).into_iter())
        .collect();
    let mut pages: Vec<_> = streams.iter_mut().filter_map(Iterator::next).collect();
    let mut order = order.iter().cycle();
    while streams.iter().any(|stream| stream.len() > 0) {
        let count = streams.len();
        pages.extend(streams[order.next().unwrap() % count].next());
        // So that every stream gets on, whatever the order.
        pages.extend(streams.iter_mut().find_map(Iterator::next));
    }
    pages
}

fn pages(events: &[Event]) -> impl Iterator<Item = &Page> {
    events.iter().filter_map(|event| match event {
        Event::Page(page) => Some(page),
        _ => None,
    })
}

/// All pages and all that was passed over have to be the whole file, in order.
fn covers(events: &[Event], len: usize) -> bool {
    let mut at = 0;
    for event in events {
        let range = match event {
            Event::Page(page) => page.range.clone(),
            Event::Skipped(skipped) => skipped.range.clone(),
            _ => continue,
        };
        if range.start != at || range.is_empty() {
            return false;
        }
        at = range.end;
    }
    at == len as u64
}

/// The last position of each stream, and whether its last page says so, from the pages that start at `at` or later.
fn last(events: &[Event], count: usize, at: u64) -> Vec<Option<(u64, bool)>> {
    let mut ends = vec![None; count];
    for page in pages(events).filter(|page| page.range.start >= at) {
        let end = &mut ends[page.stream as usize];
        let position = page.position.or(end.map(|(position, _)| position));
        *end = position.map(|position| (position, page.is_last));
    }
    ends
}

/// What `ends` says from `at` on, once all of the file was read.
fn ends(file: &[u8], at: usize) -> Option<Vec<Option<(u64, bool)>>> {
    let mut reader = Reader::new(file.len() as u64);
    while matches!(reader.read(0, file), Ok(Step::Event(_))) {}
    let ends = reader.ends(at as u64, &file[at..])?;
    let ends = ends.into_iter();
    Some(
        ends.map(|end| end.map(|end| (end.position, end.is_last)))
            .collect(),
    )
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn every_packet_comes_back(
        plans in prop::collection::vec(plan(), 1..4),
        order in prop::collection::vec(any::<usize>(), 1..10),
        tail in any::<prop::sample::Index>(),
    ) {
        let whole = file(&mixed(&plans, &order));
        let (events, error) = read(&whole);
        prop_assert_eq!(error, None);
        prop_assert!(covers(&events, whole.len()));
        let mut found = vec![Vec::new(); plans.len()];
        for page in pages(&events) {
            prop_assert!(!page.is_after_gap && !page.is_after_broken);
            let stream = &mut found[page.stream as usize];
            stream.extend(page.packets.iter().map(|packet| bytes(&whole, packet)));
            let count = (!page.packets.is_empty()).then_some(stream.len() as u64);
            prop_assert_eq!(page.position, count);
        }
        let expected: Vec<_> = plans.iter().map(|plan| plan.packets.clone()).collect();
        prop_assert_eq!(found, expected);
        let at = tail.index(whole.len());
        prop_assert_eq!(ends(&whole, at), Some(last(&events, plans.len(), at as u64)));
    }

    #[test]
    fn damage_makes_nothing_up(
        plans in prop::collection::vec(plan(), 1..4),
        order in prop::collection::vec(any::<usize>(), 1..10),
        damage in prop::collection::vec((any::<prop::sample::Index>(), 0..3, any::<u8>()), 1..6),
        tail in any::<prop::sample::Index>(),
    ) {
        let mut whole = file(&mixed(&plans, &order));
        for (at, kind, value) in damage {
            let at = at.index(whole.len());
            match kind {
                0 => whole[at] = value,
                1 => whole.insert(at, value),
                _ => {
                    whole.drain(at..whole.len().min(at + usize::from(value)));
                    if whole.is_empty() {
                        break;
                    }
                }
            }
        }
        let (events, error) = read(&whole);
        prop_assert!(covers(&events, whole.len()));
        // One that lost its first page is not among them.
        let mut serials = BTreeMap::new();
        for event in &events {
            match event {
                Event::Stream(stream) => {
                    serials.insert(stream.index, stream.serial);
                }
                Event::NextFile { .. } => prop_assert!(false, "there is only one"),
                _ => {}
            }
        }
        prop_assert_eq!(error.is_some(), events.is_empty() || serials.is_empty());
        let mut next = vec![0; plans.len()];
        let mut is_told = vec![false; plans.len()];
        for page in pages(&events) {
            let stream = serials[&page.stream] as usize - 1;
            is_told[stream] |= page.is_after_gap || page.is_after_broken;
            for packet in &page.packets {
                let bytes = bytes(&whole, packet);
                let packets = &plans[stream].packets;
                let place = packets.iter().position(|packet| *packet == bytes);
                prop_assert!(place.is_some(), "{:?} never was in there", bytes);
                let place = place.unwrap();
                prop_assert!(place == next[stream] || place > next[stream] && is_told[stream]);
                next[stream] = place + 1;
                is_told[stream] = false;
            }
        }
        if error.is_none() {
            let at = tail.index(whole.len());
            // A page of a stream that lost its start is one of a stream that is not known.
            let from = |start: u64| start >= at as u64;
            let is_known = !events.iter().any(|event| match event {
                Event::Skipped(skipped) => {
                    let after = &whole[place(&(skipped.range.start.max(at as u64)..skipped.range.end.max(at as u64)))];
                    from(skipped.range.end) && after.windows(4).any(|four| four == b"OggS")
                }
                _ => false,
            });
            let ends = ends(&whole, at);
            prop_assert!(ends.is_some() || !is_known);
            if let Some(ends) = ends {
                prop_assert_eq!(ends, last(&events, serials.len(), at as u64));
            }
        }
    }

    #[test]
    fn nothing_panics(parts in prop::collection::vec(prop_oneof![
        Just(b"OggS\0".to_vec()),
        prop::collection::vec(any::<u8>(), 0..40),
        prop::collection::vec(0..3_u8, 0..40),
        (0..8_u8, 0..4_u32, 0..4_u64, 0..3_u32, 0..3_usize).prop_map(|(flags, number, position, serial, count)| {
            Sheet::new(flags, number, position, &vec![&b"abc"[..]; count]).of(serial).bytes()
        }),
    ], 0..30)) {
        let whole = parts.concat();
        let (events, error) = read(&whole);
        prop_assert!(error.is_some() || covers(&events, whole.len()));
        ends(&whole, 0);
    }
}
