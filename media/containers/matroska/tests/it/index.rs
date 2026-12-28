//! Works out whole files with the index and reads them back.

use media_matroska::{Element, Entry, Event, Gone, Id, Index, Plan, Target, WriteError};
use proptest::collection::vec;
use proptest::prelude::*;

use crate::build::*;
use crate::copy::*;
use crate::hostile::{detoured, varied};
use crate::read::{Driver, Pick, Read};

/// The file that `plan` describes, given its source.
pub(crate) fn build(plan: &Plan, source: &[u8]) -> Bytes {
    let mut new = plan.bytes.as_slice();
    let mut out = Vec::new();
    for (i, piece) in plan.pieces.iter().enumerate() {
        let (first, rest) = new.split_at(piece.new);
        out.extend(first);
        out.extend(slice(source, piece.source.clone()));
        new = rest;
        let is_last = i + 1 == plan.pieces.len();
        assert!(
            !piece.source.is_empty() || is_last,
            "piece {i} copies nothing"
        );
        let joins = i > 0 && piece.new == 0 && plan.pieces[i - 1].source.end == piece.source.start;
        assert!(
            !joins || piece.source.is_empty(),
            "piece {i} should be part of the last"
        );
    }
    assert!(new.is_empty(), "{} new bytes belong nowhere", new.len());
    out
}

/// Copies the tracks of `file` that `keep` lists, with every time moved by `shift` nanoseconds. Everything
/// else is passed on, Tags only as far as they are about those tracks.
fn copy_tracks(file: &[u8], keep: &[u32], shift: i64) -> Result<Bytes, WriteError> {
    let (preface, entries, events) = front(file)?;
    let of_place = |place: usize| u32::try_from(place).unwrap();
    let gone = (0..entries.len()).filter(|&place| !keep.contains(&of_place(place)));
    let gone = Gone {
        tracks: gone.filter_map(|place| entries[place].uid()).collect(),
        time: false,
    };
    let entries = keep.iter().map(|&track| entries[track as usize].clone());
    let mut index = Index::new(preface, entries.collect())?;
    for event in &events {
        match event {
            Event::Block(block) => {
                if let Some(track) = (0..).zip(keep).find(|(_, track)| **track == block.track) {
                    index.add(track.0, block.pts.unwrap() + shift, block)?;
                }
            }
            Event::Element(element)
                if element.id == Id::TAGS && keep.len() != events.tracks().len() =>
            {
                index.pass_tags(slice(file, element.range()), &gone)?;
            }
            Event::Element(element)
                if matches!(element.id, Id::TAGS | Id::CHAPTERS | Id::ATTACHMENTS) =>
            {
                index.pass(element)?;
            }
            _ => {}
        }
    }
    Ok(build(&index.finish(), file))
}

pub(crate) fn copy_all(file: &[u8], shift: i64) -> Result<Bytes, WriteError> {
    let tracks = Read::with(file, Driver::Mapped).events.tracks().len();
    let all: Vec<_> = (0..u32::try_from(tracks).unwrap()).collect();
    copy_tracks(file, &all, shift)
}

/// The bytes of every `id` at the top of the Segment.
fn all(file: &[u8], id: Id) -> Vec<Bytes> {
    let (_, children) = segment(file);
    let found = children.iter().filter(|child| child.is(id));
    found
        .map(|child| file[child.at..child.body.end].to_vec())
        .collect()
}

/// Checks a copy against what the writer makes of the same source, which puts the index last.
fn check(made: &[u8], source: &[u8], shift: i64) {
    let expected = copy(source, Target::File, shift).unwrap();
    for id in [Id::TRACKS, Id::CLUSTER] {
        assert_eq!(all(made, id), all(&expected, id), "{id}");
    }
    // The writer leaves filler where a duration would go.
    let info = |file| Facts::info_of(Read::with(file, Driver::Mapped).events.info());
    assert_eq!(info(made), info(&expected));
    assert_eq!(cues(made), cues(&expected));
    let places = listed(made);
    let place = |id: Id| places.iter().position(|child| child.is(id));
    if let (Some(index), Some(cluster)) = (place(Id::CUES), place(Id::CLUSTER)) {
        assert_eq!(
            index + 1,
            cluster,
            "the index comes right before the blocks"
        );
    }
}

#[test]
fn nothing_is_lost() {
    let source = rich();
    let made = copy_all(&source, 0).unwrap();
    let read = Read::all(&made);
    assert_eq!(read.faults().len(), 0);
    assert_eq!(
        Facts::of(&made, &read),
        Facts::of(&source, &Read::all(&source))
    );
    check(&made, &source, 0);
    let ids: Vec<_> = listed(&made).iter().map(|child| child.id).collect();
    let expected = [
        Id::INFO,
        Id::TRACKS,
        Id::CHAPTERS,
        Id::ATTACHMENTS,
        Id::TAGS,
        Id::CUES,
        Id::CLUSTER,
        Id::CLUSTER,
        Id::SEEK_HEAD,
    ];
    assert_eq!(ids, expected.map(Id::get));
    assert_eq!(
        copy_all(&made, 0).unwrap(),
        made,
        "copying again changes nothing"
    );
}

#[test]
fn a_file_without_blocks_has_no_index() {
    let source = file(bytes![info(), tracks(track(5))]);
    let made = copy_all(&source, 0).unwrap();
    let ids: Vec<_> = listed(&made).iter().map(|child| child.id).collect();
    assert_eq!(ids, [Id::INFO, Id::TRACKS].map(Id::get));
    assert_eq!(Read::all(&made).info().duration, None);
}

/// How long the index is depends on how far on the Clusters are, and that on how long the index is.
#[test]
fn an_index_points_right_at_any_distance() {
    let blocks: Vec<_> = (0..30).map(|n| (1, n * 1000, true)).collect();
    let source = film(&[1], &blocks);
    let front = |padding: usize| {
        let (preface, entries, events) = front(&source).unwrap();
        let mut index = Index::new(preface, entries).unwrap();
        for block in events.blocks() {
            index.add(0, block.pts.unwrap(), block).unwrap();
        }
        let none = Gone::default();
        let tags = el(Id::TAGS, el(Id::TAG, el(Id::SEEK_ID, vec![0; padding])));
        index.pass_tags(&tags, &none).unwrap();
        build(&index.finish(), &source)
    };
    let before = |made: &[u8]| {
        let (segment, children) = segment(made);
        let first = children.iter().find(|child| child.is(Id::CLUSTER));
        first.unwrap().at - segment.body.start
    };
    // Every distance at which some of the positions take a byte more.
    let near = 65_536 - before(&front(500)) + 500;
    for padding in near - 1200..near + 200 {
        let made = front(padding);
        assert_eq!(cues(&made).len(), 30, "{padding}");
        listed(&made);
    }
}

#[test]
fn frames_that_were_together_stay_one_piece() {
    // Without lacing, a block's flags and frame are all that is copied from it.
    let source = blocks(bytes![simple(5, 0, 0x80, "a"), simple(5, 1, 0, "b")]);
    let (preface, entries, events) = front(&source).unwrap();
    let mut index = Index::new(preface, entries).unwrap();
    for block in events.blocks() {
        index.add(0, block.pts.unwrap(), block).unwrap();
    }
    let plan = index.finish();
    let lens: Vec<_> = plan
        .pieces
        .iter()
        .map(|piece| piece.source.clone().count())
        .collect();
    assert_eq!(lens, [2, 2, 0]);

    // The elements after a block follow it at once.
    let additions = [1, 2].map(|n| el(Id::BLOCK_ADDITIONS, [n; 9]));
    let group = bytes![el(Id::BLOCK, block(5, 0, 0, "a")), additions.concat()];
    let source = blocks(el(Id::BLOCK_GROUP, group));
    let (preface, entries, events) = front(&source).unwrap();
    let mut index = Index::new(preface, entries).unwrap();
    index.add(0, 0, events.blocks()[0]).unwrap();
    let plan = index.finish();
    assert_eq!(plan.pieces.len(), 2, "{:?}", plan.pieces);
}

/// Tags with a Tag for each list of tracks. Each has another target too, and a name for the test to find.
fn tags(about: &[&[u64]]) -> Bytes {
    let tags = about.iter().zip(0_u8..).map(|(uids, name)| {
        let uids: Vec<_> = uids
            .iter()
            .map(|&uid| uint(Id::TAG_TRACK_UID, uid))
            .collect();
        let level = [0x68, 0xCA, 0x81, 50];
        let targets = el(Id::TARGETS, bytes![level, uids.concat()]);
        el(
            Id::TAG,
            bytes![el(Id::CRC_32, [0; 4]), targets, el(Id::NAME, [name])],
        )
    });
    let tags: Vec<_> = tags.collect();
    el(Id::TAGS, tags.concat())
}

/// What [`tags`] was given, by name.
fn tagged(file: &[u8]) -> Vec<(u64, Vec<u64>)> {
    let (_, children) = segment(file);
    let tags = children.iter().filter(|child| child.is(Id::TAGS));
    let tags = tags.flat_map(|tags| {
        let list = tags.children(file);
        assert!(!list.is_empty(), "a Tags element has to have a Tag");
        list
    });
    let read = tags.map(|tag| {
        let targets = tag
            .children(file)
            .into_iter()
            .find(|child| child.is(Id::TARGETS));
        let targets = targets.unwrap().children(file);
        assert_eq!(targets[0].id, 0x68CA, "the level is kept");
        let uid = |target: &Node| {
            file[target.body.clone()]
                .iter()
                .fold(0, |n, &b| n << 8 | u64::from(b))
        };
        (
            tag.value(file, Id::NAME).unwrap(),
            targets[1..].iter().map(uid).collect(),
        )
    });
    read.collect()
}

#[test]
fn tags_of_other_tracks_are_left_out() {
    let mut source = film(&[1, 2, 2], &[(1, 0, true), (2, 0, true), (3, 0, true)]);
    let segment_at = ebml().len();
    let segment = source.split_off(segment_at);
    let with = |tags: Bytes| bytes![ebml(), el(Id::SEGMENT, bytes![&segment[12..], tags])];
    let source = with(tags(&[&[], &[0], &[1], &[2], &[1, 3], &[2, 0], &[9]]));
    let made = copy_tracks(&source, &[2, 0], 0).unwrap();
    let expected = [
        (0, vec![]),
        (1, vec![0]),
        (2, vec![1]),
        (4, vec![1, 3]),
        (5, vec![0]),
        // No track has this one, and that is not for a copy to judge.
        (6, vec![9]),
    ];
    assert_eq!(tagged(&made), expected);
    assert_eq!(Read::all(&made).faults().len(), 0);
    listed(&made);

    // Nothing is left of these.
    let source = with(tags(&[&[2], &[2, 2]]));
    let made = copy_tracks(&source, &[0], 0).unwrap();
    assert_eq!(all(&made, Id::TAGS).len(), 0);
    listed(&made);
}

/// A Tag about these targets with `SimpleTag`s of these names.
fn named_tag(targets: Bytes, names: &[&str]) -> Bytes {
    let simple = names
        .iter()
        .map(|name| el(Id::SIMPLE_TAG, el(Id::TAG_NAME, name)));
    let simple: Vec<_> = simple.collect();
    el(Id::TAG, bytes![el(Id::TARGETS, targets), simple.concat()])
}

/// Neither the counts of the source nor its chapters are those of a part of it.
#[test]
fn tags_that_a_cut_makes_wrong_are_left_out() {
    let source = blocks(simple(5, 0, 0, "x"));
    let of = |id, uid| uint(id, uid);
    let track = of(Id::TAG_TRACK_UID, 7);
    let mixed = [
        "TITLE",
        "BPS",
        "DURATION",
        "NUMBER_OF_FRAMES",
        "NUMBER_OF_BYTES",
        "_STATISTICS_TAGS",
        "bps",
    ];
    let tags = |list: &[Bytes]| el(Id::TAGS, list.concat());
    let all = tags(&[
        named_tag(vec![], &["TITLE"]),
        named_tag(track.clone(), &mixed),
        named_tag(track.clone(), &["BPS", "DURATION"]),
        named_tag(of(Id::TAG_CHAPTER_UID, 3), &["TITLE", "BPS"]),
        named_tag(
            bytes![track.clone(), of(Id::TAG_EDITION_UID, 1)],
            &["TITLE"],
        ),
        // That is what it is without the element.
        named_tag(of(Id::TAG_EDITION_UID, 0), &["ARTIST"]),
    ]);
    let pass = |bytes: &[u8], time| {
        let (preface, entries, _) = front(&source).unwrap();
        let mut index = Index::new(preface, entries).unwrap();
        let gone = Gone {
            time,
            ..Gone::default()
        };
        let passed = index.pass_tags(bytes, &gone).unwrap();
        let made = build(&index.finish(), &source);
        ((passed.any, passed.statistics), self::all(&made, Id::TAGS))
    };
    let plain = |tags: &Bytes| pass(tags, false).1;
    assert_eq!(pass(&all, false).0, (true, 0));
    let left = tags(&[
        named_tag(vec![], &["TITLE"]),
        named_tag(track.clone(), &["TITLE", "bps"]),
        named_tag(of(Id::TAG_EDITION_UID, 0), &["ARTIST"]),
    ]);
    assert_eq!(pass(&all, true), ((true, 7), plain(&left)));
    let none = tags(&[named_tag(track, &["BPS"])]);
    assert_eq!(pass(&none, true), ((false, 1), vec![]));
}

#[test]
fn a_file_that_lost_tracks_can_be_unlinked() {
    let links = bytes![
        el(Id::SEGMENT_UUID, [1; 16]),
        el(Id::PREV_FILENAME, "one.mkv"),
        el(Id::NEXT_UUID, [2; 16]),
        el(Id::SEGMENT_FAMILY, [3; 16]),
        el(Id::CHAPTER_TRANSLATE, [4; 3]),
    ];
    let own = [0x42, 0x99, 0x81, 7];
    let source = file(bytes![el(Id::INFO, bytes![links, own]), tracks(track(5))]);
    let others = |unlink: bool| {
        let (mut preface, entries, _) = front(&source).unwrap();
        if unlink {
            preface = preface.unlinked();
        }
        let names = preface.links().to_vec();
        let made = build(&Index::new(preface, entries).unwrap().finish(), &source);
        let ids: Vec<_> = Read::all(&made)
            .info()
            .other
            .iter()
            .map(|other| other.id.get())
            .collect();
        (ids, names)
    };
    let linked = [
        0x4299,
        Id::SEGMENT_UUID.get(),
        Id::PREV_FILENAME.get(),
        Id::NEXT_UUID.get(),
        Id::SEGMENT_FAMILY.get(),
        Id::CHAPTER_TRANSLATE.get(),
    ];
    // Its own name is no link.
    let named = [
        Id::PREV_FILENAME,
        Id::NEXT_UUID,
        Id::SEGMENT_FAMILY,
        Id::CHAPTER_TRANSLATE,
    ];
    assert_eq!(others(false), (linked.to_vec(), named.to_vec()));
    assert_eq!(others(true), (vec![0x4299], vec![]));
}

/// Pictures for each eye can be in tracks of their own, and what shows both is a third (RFC 9559 section 18.10).
#[test]
fn what_a_track_is_put_together_from() {
    let plane = |uid| el(Id::TRACK_PLANE, uint(Id::TRACK_PLANE_UID, uid));
    let planes = el(Id::TRACK_COMBINE_PLANES, bytes![plane(7), plane(8)]);
    let joined = el(Id::TRACK_JOIN_BLOCKS, uint(Id::TRACK_JOIN_UID, 9));
    // A size that ends past the end.
    let damaged = [0xE4, 0x8F];
    let parts = |content: Bytes| {
        let operation = el(Id::TRACK_OPERATION, content);
        let entry = el(Id::TRACK_ENTRY, bytes![track(5), operation]);
        Entry::copied(&entry).unwrap().parts().to_vec()
    };
    let sorted = |mut parts: Vec<u64>| {
        parts.sort_unstable();
        parts
    };
    let all = sorted(parts(bytes![planes.clone(), joined]));
    assert_eq!(all, [7, 8, 9]);
    assert_eq!(sorted(parts(bytes![planes, damaged])), [7, 8]);
    assert_eq!(parts(vec![]), Vec::<u64>::new());
}

/// A part of a longer recording starts where the one before it ended.
#[test]
fn it_lasts_from_its_first_frame() {
    let hour = 3_600_000 * MS;
    let source = film(&[1, 2], &[(1, 0, true), (2, 20, true), (1, 40, true)]);
    let duration = |file: &[u8]| Read::all(file).info().duration;
    let made = copy_all(&source, hour).unwrap();
    assert_eq!(duration(&made), duration(&copy_all(&source, 0).unwrap()));
    check(&made, &source, hour);
}

/// Every refusal leaves the index as it was.
#[test]
fn refusals() {
    let state = bytes![
        el(Id::BLOCK, block(5, 0, 0, "x")),
        el(Id::CODEC_STATE, "new")
    ];
    let source = blocks(bytes![simple(5, 0, 0, "good"), el(Id::BLOCK_GROUP, state)]);
    let (preface, entries, events) = front(&source).unwrap();
    let mut index = Index::new(preface.clone(), entries.clone()).unwrap();
    let (good, state) = (events.blocks()[0], events.blocks()[1]);
    index.add(0, 1000 * MS, good).unwrap();

    assert_eq!(index.add(2, 0, good), Err(WriteError::UnknownTrack(2)));
    assert_eq!(index.add(0, 0, state), Err(WriteError::CodecState));
    assert_eq!(index.add(0, 1, good), Err(WriteError::BetweenTicks));
    let below = index.add(0, i64::MIN / MS * MS, good);
    assert_eq!(below, Err(WriteError::TimeRange));
    let mut odd = good.clone();
    odd.element.at = odd.element.body.end;
    assert_eq!(
        index.add(0, 0, &odd),
        Err(WriteError::NotThis(Id::SIMPLE_BLOCK))
    );

    let element = |id, at, body| Element { id, at, body };
    let cues = index.pass(&element(Id::CUES, 0, 4..5));
    assert_eq!(cues, Err(WriteError::Misplaced(Id::CUES)));
    for (at, end) in [(0, u64::MAX), (0, 1 << 55), (10, 5)] {
        let passed = index.pass(&element(Id::TAGS, at, 5..end));
        assert_eq!(passed, Err(WriteError::TooLarge(Id::TAGS)), "{at}..{end}");
    }
    let none = Gone::default();
    let cut = el(Id::TAGS, [0x73, 0x73, 0x85]);
    assert!(matches!(
        index.pass_tags(b"no", &none),
        Err(WriteError::Damaged(_))
    ));
    assert!(matches!(
        index.pass_tags(&cut, &none),
        Err(WriteError::Damaged(_))
    ));
    let made = build(&index.finish(), &source);

    let mut plain = Index::new(preface, entries).unwrap();
    plain.add(0, 1000 * MS, good).unwrap();
    assert_eq!(made, build(&plain.finish(), &source));
}

/// The list at the front has room for so many, and what goes there may not be too long together.
#[test]
fn passing_has_limits() {
    let source = blocks(simple(5, 0, 0, "x"));
    let (preface, entries, _) = front(&source).unwrap();
    let index = || Index::new(preface.clone(), entries.clone()).unwrap();
    let mut full = index();
    let element = |id, at: u64, end| Element {
        id,
        at,
        body: at + 4..end,
    };
    let chapters = element(Id::CHAPTERS, 5, 10);
    assert_eq!(full.pass(&chapters), Ok(()));
    let again = full.pass(&chapters);
    assert_eq!(again, Err(WriteError::Duplicate(Id::CHAPTERS)));
    let passed = (0..100).take_while(|_| full.pass(&element(Id::TAGS, 0, 5)).is_ok());
    assert_eq!(passed.count(), 43);
    let one = tags(&[&[]]);
    let none = Gone::default();
    assert_eq!(
        full.pass_tags(&one, &none),
        Err(WriteError::TooMany(Id::TAGS))
    );
    let passed = bytes![el(Id::TAGS, []), el(Id::CHAPTERS, [])];
    listed(&build(&full.finish(), &passed));

    let mut long = index();
    let half = element(Id::TAGS, 0, 1 << 54);
    assert_eq!(long.pass(&half), Ok(()));
    assert_eq!(long.pass(&half), Ok(()));
    assert_eq!(long.pass(&half), Err(WriteError::TooLarge(Id::TAGS)));
}

proptest! {
    /// Whatever the reader makes of a damaged file, this makes the same of it as the writer does.
    #[test]
    fn a_damaged_file_is_copied_as_the_writer_does(
        which in 0_usize..3,
        shift in -2000_i64..5000,
        changes in vec((any::<prop::sample::Index>(), any::<u8>()), 0..6),
    ) {
        let mut source = [varied, detoured, rich][which]();
        for (at, byte) in changes {
            let at = at.index(source.len());
            source[at] = byte;
        }
        let read = Read::with(&source, Driver::Mapped);
        let events = &read.events;
        let timed = events.blocks().iter().all(|block| block.pts.is_some());
        if events.tracks().is_empty() || !timed {
            return Ok(());
        }
        let shift = shift * MS;
        let expected = copy(&source, Target::File, shift);
        let made = copy_all(&source, shift);
        match (expected, made) {
            (Ok(_), Ok(made)) => {
                check(&made, &source, shift);
                prop_assert_eq!(Read::with(&made, Driver::Mapped).error, None);
            }
            (expected, made) => prop_assert_eq!(expected.err(), made.err()),
        }
    }
}
