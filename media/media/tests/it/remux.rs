//! Copies Matroska and `WebM` files, all of them or some of their tracks.

use std::collections::BTreeSet;
use std::fs;
use std::time::Duration;

use media::media_matroska::{Event, Id, Reader, Step, WriteError};
use media::{Caveat, Coverage, ErrorKind, Format, Kind, Plan, Refusal, Selection};
use proptest::prelude::*;

use crate::clip::{Clip, element, entry, matroska_about, matroska_with};
use crate::plan::Folder;

/// Everything a reader finds in a file, up to where it can't go on.
pub(crate) fn events(file: &[u8]) -> Vec<Event> {
    let mut reader = Reader::new();
    reader.set_len(file.len() as u64);
    let mut events = Vec::new();
    while let Ok(Step::Event(event)) = reader.read(0, file) {
        events.push(event);
    }
    events
}

/// One frame of a file: the `TrackUID`, time, duration, whether decoding can start there, and its bytes.
pub(crate) type Frame = (Option<u64>, Option<i64>, Option<u64>, bool, Vec<u8>);

/// All frames of a file, in order.
pub(crate) fn frames(file: &[u8]) -> Vec<Frame> {
    let mut uids = Vec::new();
    let mut frames = Vec::new();
    for event in events(file) {
        match event {
            Event::Track(track) => uids.push(track.uid),
            Event::Block(block) => frames.extend(block.packets().map(|packet| {
                let index = |at: u64| usize::try_from(at).expect("small");
                let bytes = packet.payload.ranges();
                let bytes = bytes.flat_map(|range| &file[index(range.start)..index(range.end)]);
                (
                    uids[packet.track as usize],
                    packet.pts,
                    packet.duration,
                    packet.key,
                    bytes.copied().collect(),
                )
            })),
            _ => {}
        }
    }
    frames
}

/// The elements of a file that are not blocks, by name, without those that say where others are.
pub(crate) fn others(file: &[u8]) -> Vec<String> {
    let others = events(file).into_iter().filter_map(|event| match event {
        Event::Element(element) => Some(element.id),
        _ => None,
    });
    let structure = [Id::SEEK_HEAD, Id::CUES, Id::VOID];
    let others = others.filter(|id| !structure.contains(id));
    others.map(|id| id.to_string()).collect()
}

/// Carries out a plan and gives the new file, which must be what the plan said.
#[track_caller]
pub(crate) fn write(plan: &Plan) -> Vec<u8> {
    plan.run().expect("written");
    let planned = plan.result();
    let path = planned.path().expect("it was named");
    let written = media::open(path).expect("it opens");
    assert_eq!(written.size(), planned.size());
    assert_eq!(written.stored(), planned.stored());
    assert_eq!(written.notes(), planned.notes());
    assert_eq!(written.coverage(), planned.coverage());
    assert_eq!(written.to_string(), planned.to_string());
    fs::read(path).expect("read")
}

/// Plans to copy all of `clip`.
#[track_caller]
fn plan_all(folder: &Folder) -> Plan {
    let plan = folder.open("source").plan(folder.path("new.mkv"));
    plan.expect("planned")
}

/// A block of one frame, in the first Cluster of a file.
fn block(track: u8, time: u8, flags: u8, frame: &[u8]) -> Vec<u8> {
    element(&[0xA3], &[&[0x80 | track, 0, time, flags], frame].concat())
}

/// A Cluster at time 0 that holds this.
fn cluster(content: &[u8]) -> Vec<u8> {
    let time = element(&[0xE7], &[0]);
    element(&[0x1F, 0x43, 0xB6, 0x75], &[&time, content].concat())
}

/// A `WebM` file with one frame.
pub(crate) fn webm() -> Clip {
    let cluster = cluster(&block(1, 0, 0x80, b"frame"));
    matroska_with("webm", &[entry(2, "A_OPUS")], &cluster)
}

#[test]
fn a_whole_copy_has_everything() {
    let folder = Folder::with_clip("talk.mkv");
    let source = folder.open("talk.mkv");
    let plan = source.plan(folder.path("new.mkv")).expect("planned");
    assert_eq!(plan.caveats(), []);
    assert_eq!(plan.tracks(), [0, 1]);
    assert_eq!((plan.range(), plan.hidden()), (None, &[][..]));
    assert_eq!(plan.result().length(), source.length());
    assert_eq!(plan.result().tracks(), source.tracks());

    let old = Clip::load("talk.mkv").0;
    let new = write(&plan);
    assert_eq!(frames(&new), frames(&old));
    // 60 pictures, and 2 seconds of sound in packets of 1024 samples.
    assert!(frames(&new).len() > 150);
    assert_eq!(others(&new), ["Tags"]);
    // A player that gets it bit by bit can look things up from the start.
    let place = |id: Id| {
        let id = id.get().to_be_bytes();
        new.windows(4).rposition(|bytes| bytes == id)
    };
    assert!(place(Id::CUES) < place(Id::CLUSTER));
}

#[test]
fn a_copy_of_some_tracks_says_nothing_of_the_others() {
    let folder = Folder::with_clip("talk.mkv");
    let source = folder.open("talk.mkv");
    let sound = source.only(Kind::Audio).plan(folder.path("new.mka"));
    let sound = sound.expect("planned");
    assert_eq!(sound.tracks(), [1]);
    assert_eq!(sound.caveats(), []);
    let old = Clip::load("talk.mkv").0;
    let new = write(&sound);
    let mut expected = frames(&old);
    expected.retain(|&(uid, ..)| uid == Some(2));
    assert_eq!(frames(&new), expected);
    let has = |text: &[u8]| new.windows(text.len()).any(|bytes| bytes == text);
    assert!(has(b"SoundHandler") && !has(b"VideoHandler"));
    // Of the whole file.
    assert!(has(b"MAJOR_BRAND"));
    assert_eq!(
        sound.to_string().lines().last(),
        Some(
            &format!(
                "copies track 1 of {}",
                folder.path("talk.mkv").to_string_lossy()
            )[..]
        )
    );
}

/// Two tracks of sound with a frame each.
fn two_sounds() -> ([Vec<u8>; 2], Vec<u8>) {
    let blocks = [block(1, 0, 0x80, b"one"), block(2, 0, 0x80, b"two")];
    let entries = [entry(2, "A_OPUS"), entry(2, "A_OPUS")];
    (entries, cluster(&blocks.concat()))
}

/// The lines about a plan that follow the one on what it copies.
#[track_caller]
fn remarks(part: &Selection<'_>, folder: &Folder) -> String {
    let plan = part.plan(folder.path("new.mkv")).expect("planned");
    let text = plan.to_string();
    let lines = text.lines();
    let lines = lines.skip_while(|line| !line.starts_with("copies "));
    lines.skip(1).collect::<Vec<_>>().join("\n")
}

/// Other files may name this one to be played along with it, and count on all of its tracks.
#[test]
fn only_a_whole_copy_can_stand_in_for_its_source() {
    let info = [
        element(&[0x73, 0xA4], b"sixteen bytes id"),
        element(&[0x3E, 0xB9, 0x23], b"the file after"),
        element(&[0x3C, 0xB9, 0x23], b"the one before it"),
    ];
    let (mut entries, cluster) = two_sounds();
    let clip = matroska_about("matroska", &info.concat(), &entries, &cluster);
    let folder = Folder::with("source", &clip);
    let source = folder.open("source");
    let has_uid = |part: Selection<'_>, name: &str| {
        let new = write(&part.plan(folder.path(name)).expect("planned"));
        let found = [&b"sixteen"[..], b"file after"].map(|text| {
            let mut windows = new.windows(text.len());
            windows.any(|bytes| bytes == text)
        });
        assert_eq!(found[0], found[1]);
        found[0]
    };
    assert!(has_uid(source.keep([0, 1]), "all.mkv"));
    assert!(!has_uid(source.keep([1]), "one.mkv"));
    assert_eq!(remarks(&source.keep([0, 1]), &folder), "");
    assert_eq!(
        remarks(&source.keep([1]), &folder),
        "not copied: NextUUID, PrevUUID"
    );

    // The second can't be read without the name of its codec, so what is there to be copied is not all.
    entries[1] = element(&[0x83], &[2]);
    let clip = matroska_about("matroska", &info.concat(), &entries, &cluster);
    let folder = Folder::with("source", &clip);
    let source = folder.open("source");
    assert_eq!(source.tracks().len(), 1);
    assert_eq!(
        remarks(&source.keep([0]), &folder),
        "damaged: what can't be read of the source is left out\nnot copied: NextUUID, PrevUUID"
    );
}

/// Part of a longer recording can start at any time. How long it lasts does not include that.
#[test]
fn a_file_that_does_not_start_at_zero() {
    let hour: u32 = 3_600_000;
    let blocks = [
        block(1, 0, 0x80, b"one"),
        block(2, 0, 0x80, b"two"),
        block(1, 20, 0x80, b"three"),
        block(2, 40, 0x80, b"four"),
    ];
    let time = element(&[0xE7], &hour.to_be_bytes());
    let cluster = element(
        &[0x1F, 0x43, 0xB6, 0x75],
        &[&time[..], &blocks.concat()].concat(),
    );
    let lengths = |info: &[u8]| {
        let (entries, _) = two_sounds();
        let folder = Folder::with(
            "source",
            &matroska_about("matroska", info, &entries, &cluster),
        );
        let source = folder.open("source");
        [source.keep([0, 1]), source.keep([0])].map(|part| {
            let plan = part.plan(folder.path("new.mkv")).expect("planned");
            let length = plan.result().length().expect("it is stored");
            length.span().to_duration().as_millis()
        })
    };
    assert_eq!(lengths(&[]), [40, 20]);
    // Some programs count from zero. A copy says what its source does.
    let end = f64::from(hour + 60).to_be_bytes();
    let end = element(&[0x44, 0x89], &end);
    assert_eq!(lengths(&end), [u128::from(hour + 60), 20]);
}

/// A film with a track for each eye has a third that shows both.
#[test]
fn a_track_that_is_put_together_from_others() {
    let plane = |uid| element(&[0xE4], &element(&[0xE5], &[uid]));
    let planes = element(&[0xE3], &[plane(1), plane(2)].concat());
    let both = [entry(1, "V_VP8"), element(&[0xE2], &planes)].concat();
    let entries = [entry(1, "V_VP8"), entry(1, "V_VP8"), both];
    let blocks = [1, 2, 3].map(|track| block(track, 0, 0x80, b"picture"));
    let clip = matroska_with("matroska", &entries, &cluster(&blocks.concat()));
    let folder = Folder::with("source", &clip);
    let source = folder.open("source");
    assert_eq!(remarks(&source.keep([0, 1, 2]), &folder), "");
    assert_eq!(remarks(&source.keep([0, 1]), &folder), "");
    assert_eq!(
        remarks(&source.keep([1, 2]), &folder),
        "incomplete: track 2 is put together from tracks that are left out"
    );
}

/// In a live stream, tags hold from where they are until the next.
#[test]
fn tags_between_frames() {
    let tags = element(&[0x12, 0x54, 0xC3, 0x67], &[]);
    let (entries, cluster) = two_sounds();
    let caveats = |rest: &[&[u8]]| {
        let clip = matroska_with("matroska", &entries, &rest.concat());
        let folder = Folder::with("source", &clip);
        plan_all(&folder).caveats().to_vec()
    };
    for rest in [[&tags[..], &tags, &cluster], [&cluster, &tags, &tags]] {
        assert_eq!(caveats(&rest), []);
    }
    for rest in [[&cluster[..], &tags, &cluster], [&tags, &cluster, &tags]] {
        assert_eq!(caveats(&rest), [Caveat::TagsMoved]);
    }

    // Nothing is said of tags that go with a track that is left out.
    let first = element(&[0x63, 0xC0], &element(&[0x63, 0xC5], &[1]));
    let tags = element(&[0x12, 0x54, 0xC3, 0x67], &element(&[0x73, 0x73], &first));
    let rest = [&cluster[..], &tags, &cluster].concat();
    let folder = Folder::with("source", &matroska_with("matroska", &entries, &rest));
    let source = folder.open("source");
    assert_eq!(remarks(&source.keep([1]), &folder), "");
    assert!(remarks(&source.keep([0]), &folder).starts_with("tags moved"));
}

/// A file can be made to have any number of things that no one knows.
#[test]
fn more_names_than_are_kept() {
    let (entries, cluster) = two_sounds();
    let unknown = (0..1010_u16).flat_map(|number| {
        let [high, low] = number.to_be_bytes();
        element(&[0x1A, 0xBC, high, low], &[])
    });
    let rest = [cluster, unknown.collect()].concat();
    let folder = Folder::with("source", &matroska_with("matroska", &entries, &rest));
    let plan = plan_all(&folder);
    assert_eq!(plan.caveats().len(), 1001);
    assert!(plan.caveats().contains(&Caveat::More { count: 10 }));
    let lines = remarks(&folder.open("source").keep([0, 1]), &folder);
    assert!(lines.starts_with("more: 10 other things are damaged or not copied\n"));
}

/// The time a file was changed can be set to anything, so its tracks may not be the ones that were found.
#[test]
fn a_source_that_has_more_tracks_by_now() {
    let (entries, cluster) = two_sounds();
    let more = matroska_with("matroska", &entries, &cluster).0;
    // The second entry is a Void element at first.
    let second = more.iter().rposition(|&byte| byte == 0xAE).expect("two");
    let mut one = more.clone();
    one[second] = 0xEC;

    let folder = Folder::with("source", &Clip(one));
    let path = folder.path("source");
    let source = folder.open("source");
    assert_eq!(source.tracks().len(), 1);
    let modified = fs::metadata(&path).and_then(|data| data.modified());
    fs::write(&path, more).expect("written");
    let file = fs::File::options().write(true).open(&path).expect("opened");
    let set = file.set_modified(modified.expect("it is known"));
    set.expect("it can be set");
    let error = source.keep([0]).plan(folder.path("new.mkv"));
    let kind = error.expect_err("it is refused").kind;
    assert!(matches!(kind, ErrorKind::Changed), "{kind:?}");
}

#[test]
fn what_is_not_copied_is_named() {
    let disabled = [entry(2, "A_OPUS"), element(&[0xB9], &[0])].concat();
    let rest = [
        // Something that no one knows, at the top and in a Cluster.
        element(&[0x1A, 0xBC, 0xDE, 0xF0], b"?"),
        cluster(
            &[
                block(1, 0, 0x80, b"frame"),
                element(&[0x58, 0x54], b"silent"),
                // It names no track.
                block(9, 0, 0x80, b"frame"),
            ]
            .concat(),
        ),
        element(&[0x10, 0x43, 0xA7, 0x70], b""),
        // There can only be one.
        element(&[0x10, 0x43, 0xA7, 0x70], b""),
    ];
    let mut clip = matroska_with("matroska", &[disabled], &rest.concat());
    let end = clip.0.len() as u64;
    clip.0.extend(b"more");
    let folder = Folder::with("source", &clip);
    let plan = plan_all(&folder);
    let text = plan.to_string();
    let lines: Vec<_> = text.lines().skip(3).collect();
    assert_eq!(
        lines,
        [
            "damaged: what can't be read of the source is left out",
            &format!("left out: everything from byte {end}, where the source should end"),
            "not enabled: track 0, which players may leave out",
            "not copied: element 0x1ABCDEF0, element 0x5854, Chapters",
        ]
    );
    let new = write(&plan);
    assert_eq!(
        (frames(&new).len(), others(&new)),
        (1, vec!["Chapters".into()])
    );
}

#[test]
fn a_file_that_ends_early() {
    let mut clip = Clip::load("talk.mkv");
    clip.0.truncate(clip.0.len() / 2);
    let expected = frames(&clip.0);
    let folder = Folder::with("source", &clip);
    let source = folder.open("source");
    let plan = plan_all(&folder);
    assert_eq!(plan.caveats(), [Caveat::Damaged]);
    // It no longer lasts as long as the source says.
    let [new, old] = [plan.result(), &source].map(|file| {
        let length = file.length().expect("it is stored");
        length.span().to_duration().as_millis()
    });
    assert!(new < old * 6 / 10, "{new} of {old}");
    assert_eq!(frames(&write(&plan)), expected);
}

#[test]
fn files_that_can_not_be_copied() {
    let kind = |clip: &Clip| {
        let folder = Folder::with("source", clip);
        let plan = folder.open("source").plan(folder.path("new.mkv"));
        plan.expect_err("it is refused").kind
    };
    let none = matroska_with("matroska", &[entry(2, "A_OPUS")], &cluster(&[]));
    assert!(matches!(kind(&none), ErrorKind::NoFrames));

    // The second track counts at half the speed.
    let half = element(&[0x23, 0x31, 0x4F], &0.5_f32.to_be_bytes());
    let entries = [entry(2, "A_OPUS"), [entry(2, "A_OPUS"), half].concat()];
    let blocks = [block(1, 0, 0x80, b"one"), block(2, 0, 0x80, b"two")];
    let scaled = matroska_with("matroska", &entries, &cluster(&blocks.concat()));
    let refused = kind(&scaled);
    let ErrorKind::Refused { track, reason } = &refused else {
        panic!("{refused:?}");
    };
    let expected = Refusal::Matroska(WriteError::ScaledTrack);
    assert_eq!((*track, reason), (Some(1), &expected));
    // The other can still be had.
    let folder = Folder::with("source", &scaled);
    let part = folder.open("source").keep([0]).plan(folder.path("new.mkv"));
    assert_eq!(frames(&write(&part.expect("planned"))).len(), 1);
}

/// Tags can hold pictures, and are only gone through if some tracks are left out.
#[test]
fn tags_that_are_too_large_to_go_through() {
    let entries = [entry(2, "A_OPUS"), entry(2, "A_OPUS")];
    let blocks = [block(1, 0, 0x80, b"one"), block(2, 0, 0x80, b"two")];
    let filler = element(&[0xEC], &vec![0; 4 << 20]);
    let tags = element(&[0x12, 0x54, 0xC3, 0x67], &filler);
    let rest = [cluster(&blocks.concat()), tags].concat();
    let folder = Folder::with("source", &matroska_with("matroska", &entries, &rest));
    let source = folder.open("source");
    let caveats = |part: Selection<'_>| {
        let plan = part.plan(folder.path("new.mkv")).expect("planned");
        plan.caveats().to_vec()
    };
    let name = String::from("Tags");
    assert_eq!(caveats(source.keep([0, 1])), []);
    assert_eq!(
        caveats(source.keep([0])),
        [Caveat::NotCopied { name, count: 1 }]
    );
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// Whatever can still be read of a file goes into the new one, and nothing else.
    #[test]
    fn damaged_files_are_copied_as_far_as_they_can_be_read(
        changes in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..4),
        len in proptest::option::of(any::<prop::sample::Index>()),
        track in proptest::option::of(0..2_u32),
        range in proptest::option::of((0..2100_u64, 1..2100_u64)),
    ) {
        let mut clip = Clip::load("talk.mkv");
        for (at, byte) in changes {
            // Half of them where everything but frames is.
            let at = if byte % 2 == 0 { at.index(1000) } else { at.index(clip.0.len()) };
            clip.0[at] = byte;
        }
        if let Some(len) = len {
            clip.0.truncate(len.index(clip.0.len()));
        }
        let folder = Folder::with("source", &clip);
        let Ok(source) = media::open(folder.path("source")) else {
            return Ok(());
        };
        let part = match track {
            Some(track) => source.keep([track]),
            None => source.keep(source.tracks().iter().map(|track| track.index)),
        };
        let part = match range {
            Some((from, length)) => {
                part.range(Duration::from_millis(from)..Duration::from_millis(from + length))
            }
            None => part,
        };
        let ending = if source.format() == Format::WebM { "new.webm" } else { "new.mkv" };
        let Ok(plan) = part.plan(folder.path(ending)) else {
            return Ok(());
        };
        let new = write(&plan);
        let stopped = matches!(plan.result().coverage(), Coverage::Stopped(_));
        prop_assert!(!stopped, "{plan}");
        let uids: Vec<_> = events(&new).into_iter().filter_map(|event| match event {
            Event::Track(track) => Some(track.uid),
            _ => None,
        }).collect();
        let mut expected = frames(&clip.0);
        if track.is_some() {
            expected.retain(|(uid, ..)| uids.contains(uid));
        }
        if range.is_none() {
            prop_assert_eq!(frames(&new), expected);
            return Ok(());
        }
        // In the same order, and all as much earlier, but for one that is on at the start.
        let mut expected = expected.into_iter();
        let mut moved = BTreeSet::new();
        for (uid, time, _, key, frame) in frames(&new) {
            let same = expected.find(|old| (old.0, old.3, &old.4) == (uid, key, &frame));
            let Some((_, old, ..)) = same else {
                return Err(TestCaseError::fail(format!("{time:?} of {plan}")));
            };
            if time != Some(0) {
                moved.insert(old.zip(time).map(|(old, time)| old - time));
            }
        }
        prop_assert!(moved.len() < 2, "{moved:?}");
    }
}
