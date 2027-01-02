//! Makes WAV files of Opus in Ogg files, whose pages only say when the last packet on them is over.

use std::time::Duration;

use media::{Caveat, Container, ErrorKind, Kind, Moment, Note, Refusal, Source};
use media_types::Clock;
use proptest::prelude::*;

use crate::clip::Clip;
use crate::movie::Movie;
use crate::ogg::{
    FIRST, GOES_ON, LAST, NEVER, flac, opus, page_of, plain, raw, stream, tags, theora, vorbis,
    vorbis_setup,
};
use crate::opus_to_wav::{ROUNDING, SKIP, Sound, of_clip, pause, same, time};
use crate::plan::Folder;
use crate::to_wav::{converted, written};

/// The track says that it goes on.
const NO_END: Caveat = Caveat::NoEnd { track: 0 };

/// Pages of stream 7 with a sound on them.
#[derive(Clone)]
struct Pages {
    headers: Vec<Vec<u8>>,

    /// Flags, position, and packets.
    sheets: Vec<(u8, u64, Vec<Vec<u8>>)>,
}

impl Pages {
    /// With so many packets on each. The first starts at sample `start`.
    fn new(sound: &Sound, each: usize, start: u64) -> Self {
        let mut position = start;
        let packets: Vec<_> = sound.packets.iter().zip(sound.lengths()).collect();
        let sheets = packets.chunks(each).map(|packets| {
            position += packets
                .iter()
                .map(|&(_, length)| u64::from(length))
                .sum::<u64>();
            let packets = packets.iter().map(|&(packet, _)| packet.clone());
            (0, position, packets.collect())
        });
        let mut sheets: Vec<_> = sheets.collect();
        sheets.last_mut().expect("a page").0 = LAST;
        Self {
            headers: vec![
                page_of(7, FIRST, 0, 0, &[&sound.header()]),
                page_of(7, 0, 1, 0, &[&tags()]),
            ],
            sheets,
        }
    }

    /// Its last page.
    fn last(&mut self) -> &mut (u8, u64, Vec<Vec<u8>>) {
        self.sheets.last_mut().expect("a page")
    }

    fn bytes(&self) -> Vec<Vec<u8>> {
        let sheets = self.sheets.iter().zip(2..);
        let sheets = sheets.map(|((flags, position, packets), number)| {
            let packets: Vec<_> = packets.iter().map(|packet| &packet[..]).collect();
            page_of(7, *flags, number, *position, &packets)
        });
        self.headers.iter().cloned().chain(sheets).collect()
    }

    fn clip(&self) -> Clip {
        Clip(self.bytes().concat())
    }

    /// The file without the page at this place, counted from the first with sound.
    fn without(&self, place: usize) -> Clip {
        let mut pages = self.bytes();
        pages.remove(2 + place);
        Clip(pages.concat())
    }

    /// The file with a bit of that page wrong.
    fn with_damage_on(&self, place: usize) -> Clip {
        let mut pages = self.bytes();
        *pages[2 + place].last_mut().expect("a byte") ^= 1;
        Clip(pages.concat())
    }
}

/// What is made of an Ogg file, and what is said about it besides that its tags are left out, which is always so.
fn of_ogg(clip: &Clip) -> (Vec<i32>, Vec<Caveat>) {
    let (samples, caveats) = of_clip(clip);
    (samples, without_tags(&caveats))
}

#[track_caller]
fn without_tags(caveats: &[Caveat]) -> Vec<Caveat> {
    let tags = Caveat::NotCopied {
        name: "OpusTags".into(),
        count: 1,
    };
    let (left_out, others): (Vec<_>, Vec<_>) =
        caveats.iter().cloned().partition(|one| *one == tags);
    assert_eq!(left_out.len(), 1, "{caveats:?}");
    others
}

/// The same packet with so many bytes, of which those that were added mean nothing. It must have one frame.
pub(crate) fn padded(packet: &[u8], size: usize) -> Vec<u8> {
    assert_eq!(packet[0] & 3, 0, "more than a frame");
    let padding = size - 2 - (packet.len() - 1);

    // Every 255 stands for 254 bytes that follow, and is one itself.
    let (full, rest) = ((padding - 1) / 255, (padding - 1) % 255);
    let mut new = vec![packet[0] | 3, 0x41];
    new.extend(vec![255; full]);
    new.push(u8::try_from(rest).expect("small"));
    new.extend(&packet[1..]);
    new.extend(vec![0; full * 254 + rest]);
    assert_eq!(new.len(), size);
    new
}

/// How many samples the packets before this one have.
fn before(sound: &Sound, packet: usize) -> usize {
    sound.lengths()[..packet].iter().sum::<u32>() as usize
}

/// What an MP4 file makes of the same packets, in which some last longer.
fn as_mp4(sound: &Sound, longer: &[(usize, usize)], packets: &[usize]) -> Vec<i32> {
    let mut strip = sound.strip();
    for &(packet, length) in longer {
        strip.samples[packet].duration += u32::try_from(length).expect("small");
    }
    let samples = packets.iter().map(|&packet| strip.samples[packet].clone());
    strip.samples = samples.collect();
    of_clip(&Movie::new(48_000, [strip]).clip()).0
}

/// Frames that are missing.
fn lost(at: u64, length: u64) -> Caveat {
    let Caveat::Pause { at, length } = pause(at, length) else {
        unreachable!("a pause is one");
    };
    Caveat::Silence { at, length }
}

fn is_silent(samples: &[i32]) -> bool {
    samples.iter().all(|&sample| sample == 0)
}

#[track_caller]
fn refused(source: &Source) -> ErrorKind {
    let error = source.convert_as(Container::Wav);
    error.expect_err("it can't be done").kind
}

/// Wherever the positions start: what was cut out of a longer one plays from its first packet on.
#[test]
fn sound_is_what_libopus_decodes() {
    for name in ["mixed", "speech", "random"] {
        let sound = Sound::load(name);
        for (each, start) in [(1, 0), (7, 0), (50, 0), (7, 1_000_000), (1, 5)] {
            let (samples, caveats) = of_ogg(&Pages::new(&sound, each, start).clip());
            same(&samples, sound.part(SKIP..sound.len()), ROUNDING);
            assert_eq!(caveats, [], "{name}, {each} from {start}");
        }
    }
}

/// Only a page that says it is the last can leave something out.
#[test]
fn the_end_is_cut_to_the_sample() {
    let sound = Sound::load("speech");
    let len = sound.len();
    let mut pages = Pages::new(&sound, 4, 0);
    pages.last().1 -= 100;
    let (samples, caveats) = of_ogg(&pages.clip());
    same(&samples, sound.part(SKIP..len - 100), ROUNDING);
    assert_eq!(caveats, []);

    // More than a packet, which nobody should do.
    let size = pages.last().2.len();
    let previous = before(&sound, sound.packets.len() - size);
    pages.last().1 = previous as u64 + 1;
    let (samples, caveats) = of_ogg(&pages.clip());
    same(&samples, sound.part(SKIP..previous + 1), ROUNDING);
    assert_eq!(caveats, []);

    // Without the flag it is just a wrong position, and no end. By less than the shortest frame it may be rounded.
    for (early, expected) in [(119, &[NO_END][..]), (120, &[Caveat::Damaged, NO_END])] {
        let mut pages = Pages::new(&sound, 4, 0);
        pages.last().0 = 0;
        pages.last().1 -= early;
        let (samples, caveats) = of_ogg(&pages.clip());
        same(&samples, sound.part(SKIP..len), ROUNDING);
        assert_eq!(caveats, expected, "{early}");
    }
}

/// The flag and the end of the sound can be on a page of their own.
#[test]
fn a_last_page_without_packets() {
    let sound = Sound::load("speech");
    let len = sound.len();
    let last = before(&sound, sound.packets.len() - 1);
    let of_last = |position: usize| {
        let mut pages = Pages::new(&sound, 4, 0);
        pages.last().0 = 0;
        pages.sheets.push((LAST, position as u64, vec![]));
        pages
    };
    for position in [len, len - 1, last + 100, last] {
        let (samples, caveats) = of_ogg(&of_last(position).clip());
        same(&samples, sound.part(SKIP..position), ROUNDING);
        assert_eq!(caveats, [], "{position}");
    }

    // That can't be the end of what is there.
    for position in [last - 1, len + 120] {
        let (samples, caveats) = of_ogg(&of_last(position).clip());
        same(&samples, sound.part(SKIP..len), ROUNDING);
        assert_eq!(caveats, [Caveat::Damaged], "{position}");
    }

    // It says how much was on the page before it that is missing.
    let pages = of_last(len);
    let (samples, caveats) = of_ogg(&pages.without(pages.sheets.len() - 2));
    let start = before(&sound, (pages.sheets.len() - 2) * 4);
    let silence = lost((start - SKIP) as u64, (len - start) as u64);
    assert_eq!(samples.len(), (len - SKIP) * 2);
    assert_eq!(caveats, [Caveat::Damaged, silence]);
}

/// Copied from a file that has times in milliseconds, as `WebM` does, and packets of 2.5 ms.
#[test]
fn positions_that_are_rounded() {
    let sound = Sound::load("random");
    let mut pages = Pages::new(&sound, 1, 0);
    let count = pages.sheets.len();
    for (place, sheet) in pages.sheets.iter_mut().enumerate() {
        let down = sheet.1 / 48 * 48;
        // Some programs round to the nearest, some down.
        sheet.1 = if place % 2 == 0 { down } else { down + 48 };
        sheet.1 = if place + 1 == count {
            sheet.1 + 48
        } else {
            sheet.1
        };
    }
    let (samples, caveats) = of_ogg(&pages.clip());
    same(&samples, sound.part(SKIP..sound.len()), ROUNDING);
    assert_eq!(caveats, []);

    // The first can end sooner than it lasts then, which is no reason to say that it starts late or is damaged.
    let mut pages = Pages::new(&sound, 1, 0);
    pages.sheets[0].1 -= 119;
    let folder = Folder::with("a.opus", &pages.clip());
    let source = folder.open("a.opus");
    let zero = Moment::new(0, Clock::per_second(48_000));
    assert_eq!(source.tracks()[0].start, Some(zero));
    assert!(
        !source
            .notes()
            .iter()
            .any(|note| matches!(note, Note::Damaged(_)))
    );
    let (samples, caveats) = of_ogg(&pages.clip());
    same(&samples, sound.part(SKIP..sound.len()), ROUNDING);
    assert_eq!(caveats, []);

    // What adds up is there.
    let mut pages = Pages::new(&sound, 1, 0);
    let mut late = 0;
    for sheet in &mut pages.sheets[1..4] {
        late += 60;
        sheet.1 += late;
    }
    for sheet in &mut pages.sheets[4..] {
        sheet.1 += late;
    }
    let (_, caveats) = of_ogg(&pages.clip());
    let at = before(&sound, 2) - SKIP;
    assert_eq!(caveats, [pause(at as u64, 120)]);
}

/// All of it is on one page, from which something is left out. So it starts at zero, and not before.
#[test]
fn a_page_that_is_the_first_and_the_last() {
    let mut sound = Sound::load("speech");
    sound.packets.truncate(5);
    let len = before(&sound, 5);
    for left_out in [0, 1, 500] {
        let mut pages = Pages::new(&sound, 5, 0);
        pages.last().1 -= left_out as u64;
        let (samples, caveats) = of_ogg(&pages.clip());
        same(&samples, sound.part(SKIP..len - left_out), ROUNDING);
        assert_eq!(caveats, [], "{left_out}");
    }

    // Exactly nothing is left, or less.
    for position in [SKIP as u64, 100] {
        let mut pages = Pages::new(&sound, 5, 0);
        pages.last().1 = position;
        let folder = Folder::with("a.opus", &pages.clip());
        let kind = refused(&folder.open("a.opus"));
        assert!(matches!(kind, ErrorKind::NoFrames), "{kind:?}");
    }
}

/// All that is there plays, one packet after another.
#[test]
fn positions_that_come_too_early() {
    let sound = Sound::load("mixed");
    let expected = sound.part(SKIP..sound.len());
    // On the first page, on one in the middle, and on the last.
    let count = Pages::new(&sound, 4, 0).sheets.len();
    for place in [0, 2, count - 1] {
        let mut pages = Pages::new(&sound, 4, 0);
        for sheet in &mut pages.sheets[place..] {
            sheet.1 -= 700;
        }
        // It would be fine for that to be cut.
        if place == count - 1 {
            pages.sheets[place].1 = 10_000;
        }
        let (samples, caveats) = of_ogg(&pages.clip());
        same(&samples, expected, ROUNDING);
        assert_eq!(caveats, [Caveat::Damaged], "{place}");
    }

    // A single one that is wrong changes nothing for those after it, but for silence where the time is made up for.
    let mut pages = Pages::new(&sound, 4, 0);
    pages.sheets[2].1 -= 700;
    let (samples, caveats) = of_ogg(&pages.clip());
    let longer = before(&sound, 12);
    let silence = pause((longer - SKIP) as u64, 700);
    assert_eq!(samples.len(), expected.len() + 1400);
    assert_eq!(caveats, [Caveat::Damaged, silence]);
}

/// What follows stays where it was.
#[test]
fn missing_pages_are_silent() {
    let sound = Sound::load("mixed");
    let count = sound.packets.len();
    let pages = Pages::new(&sound, 4, 0);
    let (start, end) = (before(&sound, 8), before(&sound, 12));
    let left: Vec<_> = (0..8).chain(12..count).collect();
    let expected = as_mp4(&sound, &[(7, end - start)], &left);
    for clip in [pages.without(2), pages.with_damage_on(2)] {
        let (samples, caveats) = of_ogg(&clip);
        same(&samples, &expected, 0);
        assert!(is_silent(&samples[(start - SKIP) * 2..(end - SKIP) * 2]));
        let silence = lost((start - SKIP) as u64, (end - start) as u64);
        assert_eq!(caveats, [Caveat::Damaged, silence]);
    }

    // Two at once, and one more.
    let mut left = pages.bytes();
    left.remove(2 + 5);
    left.drain(2 + 2..2 + 4);
    let (samples, caveats) = of_ogg(&Clip(left.concat()));
    assert_eq!(samples.len(), (sound.len() - SKIP) * 2);
    let silence = |from: usize, to: usize| {
        let [from, to] = [from, to].map(|packet| before(&sound, packet) as u64);
        lost(from - SKIP as u64, to - from)
    };
    assert_eq!(caveats, [Caveat::Damaged, silence(8, 16), silence(20, 24)]);

    // Without the last one nobody knows that it was there, if it wasn't for the flag.
    let (samples, caveats) = of_ogg(&pages.without(pages.sheets.len() - 1));
    let last = before(&sound, (pages.sheets.len() - 1) * 4);
    same(&samples, sound.part(SKIP..last), ROUNDING);
    assert_eq!(caveats, [NO_END]);
    let (samples, caveats) = of_ogg(&pages.with_damage_on(pages.sheets.len() - 1));
    same(&samples, sound.part(SKIP..last), ROUNDING);
    assert_eq!(caveats, [Caveat::Damaged, NO_END]);
}

/// The page after those that are missing may not say when it ends, or something that can't be. Then the next one does.
#[test]
fn a_loss_before_a_page_without_a_position() {
    let sound = Sound::load("mixed");
    let (start, end) = (before(&sound, 8), before(&sound, 12));
    let silence = lost((start - SKIP) as u64, (end - start) as u64);
    for position in [NEVER, u64::MAX / 2 + 1, 1000] {
        let mut pages = Pages::new(&sound, 4, 0);
        pages.sheets[3].1 = position;
        let (samples, caveats) = of_ogg(&pages.without(2));
        if position == 1000 {
            // What follows goes by the wrong one, which makes up for it. All of that counts as missing.
            let is_silence = |caveat: &Caveat| matches!(caveat, Caveat::Silence { .. });
            assert!(samples.len() > (sound.len() - SKIP) * 2);
            assert_eq!(caveats[0], Caveat::Damaged);
            assert!(caveats[1..].iter().all(is_silence), "{caveats:?}");
        } else {
            assert_eq!(samples.len(), (sound.len() - SKIP) * 2, "{position}");
            assert_eq!(caveats, [Caveat::Damaged, silence.clone()], "{position}");
        }
    }

    // All that is there of the next page is the end of a packet that started on the missing one.
    let mut sound = sound;
    sound.packets[5] = padded(&sound.packets[5], 300);
    let mut pages = in_pieces(&sound, 1);
    // One for each packet before it, and its first half.
    pages.remove(2 + 5);
    let (samples, caveats) = of_ogg(&Clip(pages.concat()));
    assert_eq!(samples.len(), (sound.len() - SKIP) * 2);
    let (start, end) = (before(&sound, 5), before(&sound, 6));
    let silence = lost((start - SKIP) as u64, (end - start) as u64);
    assert_eq!(caveats, [Caveat::Damaged, silence]);
}

/// A recording can go on after the connection was lost for longer than it lasts.
#[test]
fn more_is_missing_than_there_is() {
    let sound = Sound::load("mixed");
    let mut pages = Pages::new(&sound, 4, 0);
    let day = 24 * 3600 * 48_000;
    for sheet in &mut pages.sheets[3..] {
        sheet.1 += day;
    }
    let folder = Folder::with("a.opus", &pages.without(2));
    let source = folder.open("a.opus");
    let conversion = source.convert_as(Container::Wav);
    let conversion = conversion.expect("it can be done");
    let missing = (before(&sound, 12) - before(&sound, 8)) as u64;
    let start = before(&sound, 8) - SKIP;
    let silence = lost(start as u64, missing + day);
    let caveats = without_tags(conversion.caveats());
    assert_eq!(caveats, [Caveat::Damaged, silence]);

    // None of it is there in that time.
    let part = source.range(time(start)..time(start + 48_000));
    let kind = part.convert_as(Container::Wav).expect_err("nothing").kind;
    let is_damaged = matches!(
        kind,
        ErrorKind::Refused {
            reason: Refusal::TooDamaged,
            ..
        }
    );
    assert!(is_damaged, "{kind:?}");
}

/// Who joins a live stream gets its headers and what comes from then on. That is no damage.
#[test]
fn a_stream_that_was_joined_late() {
    let sound = Sound::load("mixed");
    let pages = Pages::new(&sound, 4, 0);
    let mut late = pages.bytes();
    late.drain(2..5);
    let (samples, caveats) = of_ogg(&Clip(late.concat()));
    let left: Vec<_> = (12..sound.packets.len()).collect();
    same(&samples, &as_mp4(&sound, &[], &left), 0);
    assert_eq!(caveats, []);
}

/// One that can't be read has what time the others leave, so nothing moves.
#[test]
fn a_damaged_packet_on_a_page() {
    let sound = Sound::load("mixed");
    let mut pages = Pages::new(&sound, 4, 0);
    // It says that it has several frames, but not how many.
    let first = pages.sheets[1].2[2][0] | 3;
    pages.sheets[1].2[2] = vec![first];
    let (samples, caveats) = of_ogg(&pages.clip());
    let (start, end) = (before(&sound, 6) - SKIP, before(&sound, 7) - SKIP);
    let silence = Caveat::Silence {
        at: time(start),
        length: time(end - start),
    };
    assert_eq!(caveats, [Caveat::Damaged, silence]);
    assert_eq!(samples.len(), (sound.len() - SKIP) * 2);
    same(
        &samples[..start * 2],
        sound.part(SKIP..SKIP + start),
        ROUNDING,
    );
    assert!(is_silent(&samples[start * 2..end * 2]));
}

/// They share what time the others leave.
#[test]
fn several_packets_that_can_not_be_read() {
    let mut sound = Sound::load("speech");
    let each = sound.lengths()[0] as usize;
    sound.packets = vec![sound.packets[0].clone(); 30];
    let len = (30 * each - SKIP) * 2;
    let at = |packet: usize, count: usize| Caveat::Silence {
        at: time((packet * each).saturating_sub(SKIP)),
        length: time((packet + count) * each - SKIP - (packet * each).saturating_sub(SKIP)),
    };
    let broken = |places: &[usize]| {
        let mut pages = Pages::new(&sound, 5, 0);
        for place in places {
            // It says that it has several frames, but not how many.
            pages.sheets[place / 5].2[place % 5] = vec![3];
        }
        pages
    };
    for (places, expected) in [
        (&[6, 8][..], vec![at(6, 1), at(8, 1)]),
        (&[6, 7], vec![at(6, 2)]),
        // On the first page, where only the sum with the others tells that nothing is missing before it.
        (&[2], vec![at(2, 1)]),
        (&[0], vec![at(0, 1)]),
        (&[1, 3], vec![at(1, 1), at(3, 1)]),
    ] {
        let clip = broken(places).clip();
        let (samples, caveats) = of_ogg(&clip);
        assert_eq!(samples.len(), len, "{places:?}");
        assert_eq!(caveats, [&[Caveat::Damaged], &expected[..]].concat());
        let folder = Folder::with("a.opus", &clip);
        let start = folder.open("a.opus").tracks()[0].start;
        assert_eq!(start, Some(Moment::new(0, Clock::per_second(48_000))));
    }

    // After others that are missing it has as much as those before it, and what is left was theirs.
    let (samples, caveats) = of_ogg(&broken(&[17]).without(2));
    assert_eq!(samples.len(), len);
    assert_eq!(caveats, [Caveat::Damaged, at(10, 5), at(17, 1)]);

    // That is so as well if they are missing before all others.
    let (samples, caveats) = of_ogg(&broken(&[6]).without(0));
    assert_eq!(samples.len(), len - 5 * each * 2);
    assert_eq!(caveats, [Caveat::Damaged, at(1, 1)]);

    // It can have as much as the longest packet, even if the position was rounded.
    let mut pages = broken(&[7]);
    for sheet in &mut pages.sheets[1..] {
        sheet.1 += 5760 - each as u64 + 24;
    }
    let (samples, caveats) = of_ogg(&pages.clip());
    assert_eq!(samples.len(), len + (5760 - each) * 2);
    let silence = Caveat::Silence {
        at: time(7 * each - SKIP),
        length: time(5760),
    };
    assert_eq!(caveats, [Caveat::Damaged, silence]);

    // Far more time than they can have is a pause. On the first page it is where a longer stream was cut.
    let mut pages = broken(&[7]);
    for sheet in &mut pages.sheets[1..] {
        sheet.1 += 48_000;
    }
    let (samples, caveats) = of_ogg(&pages.clip());
    assert_eq!(samples.len(), len + 48_000 * 2);
    let silence = Caveat::Silence {
        at: time(7 * each - SKIP + 48_000),
        length: time(each),
    };
    let waits = pause((5 * each - SKIP) as u64, 48_000);
    assert_eq!(caveats, [Caveat::Damaged, silence, waits]);
    let mut pages = broken(&[2]);
    for sheet in &mut pages.sheets {
        sheet.1 += 48_000;
    }
    let folder = Folder::with("a.opus", &pages.clip());
    let start = folder.open("a.opus").tracks()[0].start;
    assert_eq!(start, Some(Moment::new(0, Clock::per_second(48_000))));
    let (samples, caveats) = of_ogg(&pages.clip());
    assert_eq!(samples.len(), len);
    assert_eq!(caveats, [Caveat::Damaged, at(2, 1)]);
}

/// RFC 7845, section 6. The first bytes still say how long it is.
#[test]
fn a_packet_that_is_too_large() {
    let sound = Sound::load("speech");
    let mut silent = None;
    for (size, is_fine) in [(61_440, true), (61_441, false)] {
        let mut packets = sound.packets.clone();
        packets[6] = padded(&packets[6], size);
        let mut pages = Pages::new(&sound, 1, 0);
        pages.sheets[6].2 = vec![packets[6].clone()];
        let (samples, caveats) = of_ogg(&pages.clip());
        assert_eq!(samples.len(), (sound.len() - SKIP) * 2);
        if is_fine {
            same(&samples, sound.part(SKIP..sound.len()), ROUNDING);
            assert_eq!(caveats, []);
        } else {
            silent = Some(caveats);
        }
    }
    let silence = Caveat::Silence {
        at: time(before(&sound, 6) - SKIP),
        length: time(before(&sound, 7) - before(&sound, 6)),
    };
    assert_eq!(silent, Some(vec![Caveat::Damaged, silence]));
}

/// The segments of a file with one packet after another, cut into pages of `each` of them whatever they belong to.
fn in_pieces(sound: &Sound, each: usize) -> Vec<Vec<u8>> {
    let mut segments = Vec::new();
    let mut position = 0;
    for (packet, length) in sound.packets.iter().zip(sound.lengths()) {
        position += u64::from(length);
        let mut rest = &packet[..];
        while rest.len() >= 255 {
            segments.push((&rest[..255], None));
            rest = &rest[255..];
        }
        segments.push((rest, Some(position)));
    }
    let mut pages = vec![
        page_of(7, FIRST, 0, 0, &[&sound.header()]),
        page_of(7, 0, 1, 0, &[&tags()]),
    ];
    let mut goes_on = false;
    let count = segments.len().div_ceil(each);
    for (place, segments) in segments.chunks(each).enumerate() {
        let sizes = segments
            .iter()
            .map(|(bytes, _)| u8::try_from(bytes.len()).expect("small"));
        let position = segments.iter().rev().find_map(|(_, position)| *position);
        let mut flags = if goes_on { GOES_ON } else { 0 };
        flags += if place + 1 == count { LAST } else { 0 };
        goes_on = segments.last().expect("some").1.is_none();
        let bytes: Vec<_> = segments.iter().map(|(bytes, _)| *bytes).collect();
        let number = 2 + u32::try_from(place).expect("few");
        let sizes: Vec<_> = sizes.collect();
        pages.push(raw(
            7,
            flags,
            number,
            position.unwrap_or(NEVER),
            &sizes,
            &bytes.concat(),
        ));
    }
    pages
}

#[test]
fn packets_that_go_over_pages() {
    let mut sound = Sound::load("mixed");
    for (packet, size) in [(3, 300), (4, 255), (5, 510), (20, 1000)] {
        let packet = &mut sound.packets[packet];
        *packet = padded(packet, size);
    }
    for each in [1, 2, 5] {
        let pages = in_pieces(&sound, each);
        let (samples, caveats) = of_ogg(&Clip(pages.concat()));
        same(&samples, sound.part(SKIP..sound.len()), ROUNDING);
        assert_eq!(caveats, [], "{each}");
    }

    // The file ends within the last packet.
    let large = sound.packets.iter().rposition(|packet| packet.len() > 255);
    sound.packets.truncate(large.expect("there is one") + 1);
    let mut pages = in_pieces(&sound, 1);
    pages.pop();
    let (samples, caveats) = of_ogg(&Clip(pages.concat()));
    let last = before(&sound, sound.packets.len() - 1);
    same(&samples, sound.part(SKIP..last), ROUNDING);
    assert_eq!(caveats, [Caveat::Damaged, NO_END]);
}

/// They can have a picture in them. A page of them that is damaged takes no sound with it.
#[test]
fn tags_that_go_over_pages() {
    let sound = Sound::load("speech");
    let mut pages = Pages::new(&sound, 5, 0);
    let long = [&tags()[..], &[1; 1000]].concat();
    pages.headers.truncate(1);
    pages
        .headers
        .push(raw(7, 0, 1, NEVER, &[255; 2], &long[..510]));
    pages
        .headers
        .push(raw(7, GOES_ON, 2, 0, &[255, 251], &long[510..]));
    let whole = |pages: &Pages| {
        let sheets = pages.bytes();
        let mut sheets = sheets.into_iter();
        let headers: Vec<_> = sheets.by_ref().take(3).collect();
        // One more page comes before the sound, so all numbers after it are one higher.
        let sheets = pages.sheets.iter().zip(3..);
        let sheets = sheets.map(|((flags, position, packets), number)| {
            let packets: Vec<_> = packets.iter().map(|packet| &packet[..]).collect();
            page_of(7, *flags, number, *position, &packets)
        });
        headers.into_iter().chain(sheets).collect::<Vec<_>>()
    };
    let expected = sound.part(SKIP..sound.len());
    let (samples, caveats) = of_ogg(&Clip(whole(&pages).concat()));
    same(&samples, expected, ROUNDING);
    assert_eq!(caveats, []);
    for place in [1, 2] {
        let mut bytes = whole(&pages);
        bytes[place][100] ^= 1;
        let (samples, caveats) = of_clip(&Clip(bytes.concat()));
        same(&samples, expected, ROUNDING);
        assert_eq!(caveats, [Caveat::Damaged], "{place}");
    }
}

/// Of files that were joined the first is taken.
#[test]
fn a_file_after_this_one() {
    let sound = Sound::load("speech");
    let Clip(first) = Pages::new(&sound, 5, 0).clip();
    let at = first.len() as u64;
    let folder = Folder::with("a.opus", &Clip([first, plain().0].concat()));
    let source = folder.open("a.opus");
    let conversion = converted(&source);
    let samples = written(&conversion).data.len() / 4;
    assert_eq!(samples, sound.len() - SKIP);
    assert_eq!(
        without_tags(conversion.caveats()),
        [Caveat::AnotherFile { at }]
    );
    let text = conversion.to_string();
    let line = format!("left out: another file in this one, which starts at byte {at}");
    assert!(text.contains(&line), "{text}");

    // It doesn't matter for a part that ends before.
    let part = source.range(time(0)..time(4800));
    let part = part.convert_as(Container::Wav).expect("it can be done");
    assert_eq!(without_tags(part.caveats()), []);
}

/// Old tags, or what else is behind the end, take nothing away. Between pages it was one.
#[test]
fn something_else_after_the_end() {
    let sound = Sound::load("speech");
    let mut pages = Pages::new(&sound, 5, 0).bytes();
    let at = pages.concat().len() as u64;
    pages.push([b"TAG", &[0; 125][..]].concat());
    let (samples, caveats) = of_ogg(&Clip(pages.concat()));
    same(&samples, sound.part(SKIP..sound.len()), ROUNDING);
    assert_eq!(caveats, [Caveat::Trailing { at }]);

    let count = pages.len();
    pages.swap(count - 1, count - 2);
    let (samples, caveats) = of_ogg(&Clip(pages.concat()));
    same(&samples, sound.part(SKIP..sound.len()), ROUNDING);
    assert_eq!(caveats, [Caveat::Damaged]);

    // Another file after it is left out in any case.
    pages.swap(count - 1, count - 2);
    let at = pages.concat().len() as u64;
    pages.push(plain().0);
    let (_, caveats) = of_ogg(&Clip(pages.concat()));
    assert_eq!(caveats, [Caveat::Damaged, Caveat::AnotherFile { at }]);
}

/// Counted from where the sound starts, whatever its first position is.
#[test]
fn a_part_is_like_that_of_the_whole() {
    let sound = Sound::load("speech");
    for start in [0, 1_000_000] {
        let folder = Folder::with("a.opus", &Pages::new(&sound, 5, start).clip());
        let source = folder.open("a.opus");
        let mut pages = Pages::new(&sound, 5, start);
        pages.last().0 = 0;
        let endless = Folder::with("b.opus", &pages.clip());
        for (from, to) in [(0, 5000), (5432, 12_345), (9000, sound.len() - SKIP)] {
            for (source, is_whole) in [(&source, true), (&endless.open("b.opus"), false)] {
                let part = source.range(time(from)..time(to));
                let part = part.convert_as(Container::Wav).expect("it can be done");
                let data = written(&part).data;
                let (samples, _) = data.as_chunks();
                let samples: Vec<_> = samples
                    .iter()
                    .map(|&two| i16::from_le_bytes(two).into())
                    .collect();
                same(&samples, sound.part(SKIP + from..SKIP + to), ROUNDING);
                let is_end = to == sound.len() - SKIP;
                let expected = if is_end && !is_whole {
                    &[NO_END][..]
                } else {
                    &[]
                };
                assert_eq!(without_tags(part.caveats()), expected, "{from} to {to}");
            }
        }
    }
}

/// If nobody knows when another track starts, zero is where positions start, for the track and for what is made of it.
#[test]
fn sound_next_to_a_track_without_a_start() {
    let sound = Sound::load("speech");
    let mut other = stream(1, &[&theora()], 1, &[&[0], &[0]]);
    let mut pages = Pages::new(&sound, 5, 24_000).bytes();
    let mut all = vec![other.remove(0), pages.remove(0)];
    all.extend([other, pages].concat());
    let folder = Folder::with("a.ogv", &Clip(all.concat()));
    let source = folder.open("a.ogv");
    let starts: Vec<_> = source.tracks().iter().map(|track| track.start).collect();
    let start = Moment::new(24_000, Clock::per_second(48_000));
    assert_eq!(starts, [None, Some(start)]);

    let data = written(&converted(&source)).data;
    let (wait, rest) = data.split_at(24_000 * 4);
    assert!(wait.iter().all(|&byte| byte == 0));
    assert_eq!(rest.len(), (sound.len() - SKIP) * 4);
    let part = source.range(time(12_000)..time(25_000));
    let part = part.convert_as(Container::Wav).expect("it can be done");
    assert_eq!(written(&part).data, data[12_000 * 4..25_000 * 4]);
}

/// Another track that starts sooner is what counts as zero.
#[test]
fn sound_that_starts_later_than_another_track() {
    let sound = Sound::load("speech");
    let late = 24_000;
    let mut other = stream(1, &[&vorbis(8000), &vorbis_setup()], 1024, &[&[2], &[2]]);
    let mut pages = Pages::new(&sound, 5, late).bytes();
    let mut all = vec![other.remove(0), pages.remove(0)];
    all.extend([other, pages].concat());
    let folder = Folder::with("a.ogg", &Clip(all.concat()));
    let source = folder.open("a.ogg");
    let start = source.tracks()[1].start;
    assert_eq!(start, Some(Moment::new(500_000_000, Clock::NANOSECONDS)));
    let kind = refused(&source);
    assert!(matches!(kind, ErrorKind::SeveralTracks(_)), "{kind:?}");
    let error = source.keep([0]).convert_as(Container::Wav);
    let kind = error.expect_err("it can't be done").kind;
    let ErrorKind::Refused {
        track: Some(0),
        reason,
    } = kind
    else {
        panic!("{kind:?}");
    };
    assert_eq!(reason, Refusal::Undecoded("Vorbis in an Ogg file".into()));

    let conversion = source.keep([1]).convert_as(Container::Wav);
    let conversion = conversion.expect("it can be done");
    let data = written(&conversion).data;
    let wait = 24_000 * 4;
    assert!(data[..wait].iter().all(|&byte| byte == 0));
    assert_eq!(data.len() - wait, (sound.len() - SKIP) * 4);
    assert_eq!(without_tags(conversion.caveats()), [pause(0, 24_000)]);
}

#[test]
fn what_can_not_be_converted() {
    let clip = |packets: &[&[u8]]| Clip(stream(1, packets, 1000, &[&[0xFF, 0]]).concat());
    let undecoded = |name: &str| Refusal::Undecoded(format!("{name} in an Ogg file"));
    let cases = [
        (clip(&[&flac()]), undecoded("FLAC")),
        (clip(&[&vorbis(8000)]), undecoded("Vorbis")),
        (clip(&[b"OpusHead"]), Refusal::Setup("Opus".into())),
    ];
    for (clip, expected) in cases {
        let folder = Folder::with("a.ogg", &clip);
        let kind = refused(&folder.open("a.ogg"));
        let ErrorKind::Refused { reason, .. } = kind else {
            panic!("{kind:?}");
        };
        assert_eq!(reason, expected);
    }

    // No sound at all, by its header or in its pages.
    let folder = Folder::with("a.ogg", &clip(&[&theora()]));
    let kind = refused(&folder.open("a.ogg"));
    assert!(
        matches!(kind, ErrorKind::NoTrackOf(Kind::Audio)),
        "{kind:?}"
    );
    let folder = Folder::with("a.opus", &opus(&[]));
    let kind = refused(&folder.open("a.opus"));
    assert!(matches!(kind, ErrorKind::NoFrames), "{kind:?}");
}

/// The page says that nothing was sent for that long. The plan tells before anything is written.
#[test]
fn a_position_far_away() {
    let planned = |position| {
        let folder = Folder::with("a.opus", &opus(&[(0, 960, 1), (LAST, position, 1)]));
        folder.open("a.opus").convert_as(Container::Wav)
    };
    let day = 24 * 3600 * 48_000;
    let conversion = planned(1920 + day).expect("it can be done");
    let [silence, ..] = conversion.caveats() else {
        panic!("nothing is said");
    };
    assert_eq!(*silence, pause(960 - SKIP as u64, day));

    // Nothing goes wrong at the very end of what can be counted, whatever comes before and after it.
    let sound = Sound::load("mixed");
    let most = i64::MAX.unsigned_abs();
    for (first, last) in [(0, 0), (0, most), (most, 0), (most, most)] {
        for (flags, packets) in [(0, 1), (LAST, 1), (LAST, 0)] {
            for dropped in [None, Some(1), Some(2)] {
                let mut pages = Pages::new(&sound, 4, 0);
                pages.sheets.truncate(4);
                pages.sheets[0].1 = first;
                pages.sheets[2].1 = most;
                pages.sheets[3].0 = flags;
                pages.sheets[3].1 = last;
                pages.sheets[3].2.truncate(packets);
                let clip = dropped.map_or_else(|| pages.clip(), |place| pages.without(place));
                let folder = Folder::with("a.opus", &clip);
                let _ = folder.open("a.opus").convert_as(Container::Wav);
            }
        }
    }

    // More than any file has room for.
    let kind = planned(u64::MAX / 2).expect_err("it can't be done").kind;
    let ErrorKind::Refused { track, reason } = kind else {
        panic!("{kind:?}");
    };
    let said = "too many samples for a WAV file";
    assert_eq!((track, reason.to_string()), (Some(0), said.into()));
}

proptest! {
    /// Whatever the pages say, all plays in order, a part is like that of the whole, and what is silent was said to be.
    #[test]
    fn any_positions(
        pages in prop::collection::vec((0_u8..12, 0_u8..6, 0_u64..40_000, 0_usize..5), 0..9),
        dropped in prop::collection::vec(0_usize..9, 0..3),
        range in (0_usize..30_000, 1_usize..30_000),
    ) {
        let sound = Sound::load("mixed");
        let mut packets = sound.packets.iter().zip(sound.lengths());
        let headers = Pages::new(&sound, 1, 0).headers;
        let mut all = Pages { headers, sheets: Vec::new() };
        let mut position = 0;
        for (flags, way, wrong, count) in pages {
            let mut some = Vec::new();
            for (packet, length) in packets.by_ref().take(count) {
                some.push(packet.clone());
                position += u64::from(length);
            }
            let flags = if flags == 0 { LAST } else { 0 };
            let said = match way {
                0 => wrong,
                1 => position + wrong,
                2 => NEVER,
                _ => position,
            };
            all.sheets.push((flags, said, some));
        }
        // Then some of the packets may not play.
        let is_cut = !dropped.is_empty() || all.sheets.iter().any(|(flags, ..)| *flags == LAST);
        let mut bytes = all.bytes();
        for place in dropped {
            if place + 2 < bytes.len() {
                bytes.remove(place + 2);
            }
        }
        let folder = Folder::with("a.opus", &Clip(bytes.concat()));
        let source = folder.open("a.opus");
        let whole = match source.convert_as(Container::Wav) {
            Ok(whole) => whole,
            Err(error) => {
                let is_nothing = matches!(
                    error.kind,
                    ErrorKind::NoFrames | ErrorKind::Refused { reason: Refusal::TooDamaged, .. }
                );
                prop_assert!(is_nothing, "{error:?}");
                prop_assert!(is_cut || position <= SKIP as u64, "{error:?}");
                return Ok(());
            }
        };
        let data = written(&whole).data;
        prop_assert!(is_cut || (data.len() / 4 + SKIP) as u64 >= position);
        for caveat in whole.caveats() {
            if let Caveat::Silence { at, length } | Caveat::Pause { at, length } = caveat {
                let samples = |time: Duration| {
                    let samples = (time.as_nanos() * 48_000 + 500_000_000) / 1_000_000_000;
                    usize::try_from(samples).expect("short")
                };
                let [at, length] = [*at, *length].map(samples);
                prop_assert!(data[at * 4..(at + length) * 4].iter().all(|&byte| byte == 0));
            }
        }

        let (start, end) = (range.0, (range.0 + range.1).min(data.len() / 4));
        if start < end {
            let expected = &data[start * 4..end * 4];
            let part = source.range(time(start)..time(end)).convert_as(Container::Wav);
            match part {
                Ok(part) => {
                    let part = written(&part).data;
                    prop_assert!(part == expected, "{start}..{end}: {} bytes", part.len());
                }
                Err(error) => {
                    let is_nothing = matches!(
                        error.kind,
                        ErrorKind::NothingPlays
                            | ErrorKind::Refused { reason: Refusal::TooDamaged, .. }
                    );
                    prop_assert!(is_nothing, "{error:?}");
                    prop_assert!(expected.iter().all(|&byte| byte == 0));
                }
            }
        }
    }

    /// Whatever pages are missing, and wherever packets are split, those that are whole play when they did, and the others
    /// are known to be missing.
    #[test]
    fn any_pages_that_are_missing(
        sizes in prop::collection::vec((0_usize..45, 200_usize..2000), 0..8),
        each in 1_usize..6,
        dropped in prop::collection::vec(any::<prop::sample::Index>(), 1..6),
    ) {
        let mut sound = Sound::load("mixed");
        for (packet, size) in sizes {
            let packet = packet % sound.packets.len();
            let old = &mut sound.packets[packet];
            if old[0].trailing_zeros() >= 2 && old.len() + 2 < size {
                *old = padded(old, size);
            }
        }
        // Which packets are on each page.
        let segments = sound.packets.iter().zip(0..);
        let segments = segments.flat_map(|(packet, place)| vec![place; packet.len() / 255 + 1]);
        let segments: Vec<_> = segments.collect();
        let on: Vec<_> = segments.chunks(each).collect();

        // The first that has the end of a packet says when the sound starts, and the last one that it ends.
        let first = (sound.packets[0].len() / 255 + 1).div_ceil(each);
        let mut pages: Vec<_> = in_pieces(&sound, each).into_iter().map(Some).collect();
        let mut is_lost = vec![false; sound.packets.len()];
        for index in dropped {
            let place = first + index.index(on.len() - 1 - first);
            pages[2 + place] = None;
            on[place].iter().for_each(|&packet| is_lost[packet] = true);
        }
        let bytes: Vec<_> = pages.into_iter().flatten().collect();
        let folder = Folder::with("a.opus", &Clip(bytes.concat()));
        let source = folder.open("a.opus");
        let whole = source.convert_as(Container::Wav);
        let whole = whole.map_err(|error| TestCaseError::fail(format!("{error:?}")))?;
        prop_assert_eq!(written(&whole).data.len() / 4, sound.len() - SKIP);

        let mut is_silent = vec![false; sound.packets.len()];
        let caveats = without_tags(whole.caveats());
        prop_assert_eq!(&caveats[0], &Caveat::Damaged);
        for caveat in &caveats[1..] {
            let (at, length) = match caveat {
                Caveat::Silence { at, length } => (at, length),
                // The decoder goes on from another state than the encoder had.
                Caveat::Clipped { .. } => continue,
                _ => return Err(TestCaseError::fail(format!("{caveat:?}"))),
            };
            for (packet, is_silent) in is_silent.iter_mut().enumerate() {
                let [start, end] = [packet, packet + 1].map(|packet| before(&sound, packet));
                let middle = usize::midpoint(start.max(SKIP), end.max(SKIP));
                *is_silent |= (*at..*at + *length).contains(&time(middle - SKIP));
            }
        }
        // The very first samples never play.
        let unheard = (0..is_lost.len()).take_while(|&packet| before(&sound, packet + 1) <= SKIP).count();
        prop_assert_eq!(&is_silent[unheard..], &is_lost[unheard..]);
    }
}
