//! Read rings that programs overwrite: after the fact, while asleep, from
//! two places, and while a program writes.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};

use rsl_ebpf::loader::{Recent, pinned_map};

use super::helpers::App;
use super::timers::{call, load};
use super::{Result, part};

const PIN: &str = "/sys/fs/bpf/history";

/// Runs of the program that writes while the host reads.
const RUNS: u64 = 20_000;

/// Records that each of them writes.
const RECORDS: u64 = 50;

pub(super) fn run() -> Result<()> {
    let mut app = App::open("recent")?;
    part("recent: late", || late(&mut app))?;
    part("recent: busy", || busy(&mut app))
}

fn late(app: &mut App) -> Result<()> {
    assert!(app.object.events::<u64>("HISTORY").is_err());
    assert!(app.object.recent::<u64>("NEXT").is_err());
    let mut first: Recent<u64> = app.object.recent("HISTORY")?;
    first.map().pin(PIN)?;
    assert!(!first.wait(Duration::ZERO)?);
    let capacity = u64::from(first.map().spec().layout.max_entries);
    let (sent, kept) = (capacity / 4, capacity / 16 - 2);
    load(app, "fill")?;
    for _ in 0..sent / 64 {
        app.program("fill")?.run(&mut [])?;
    }
    app.passed("fill", 0, sent / 64)?;
    call(app, "full", 3)?;

    // The program also gave a place back unused, which took one more event.
    let mut second = Recent::<u64>::try_from(pinned_map(PIN)?)?;
    assert!(first.wait(Duration::ZERO)?);
    for reader in [&mut first, &mut second] {
        for number in sent - kept..sent {
            assert_eq!(reader.read()?, Some(number));
        }
        assert_eq!(reader.read()?, None);
        assert_eq!(reader.missed(), (sent - kept) * 16);
    }

    // Linux wakes for the last position that any reader wrote.
    assert!(!first.wait(Duration::ZERO)?);
    assert!(!second.wait(Duration::ZERO)?);

    // Sleep first, and only then send.
    load(app, "signal")?;
    let woken = scope(|scope| -> Result<Duration> {
        // A reader can move to another thread but not be shared.
        let reader = &mut first;
        let sleeper = scope.spawn(move || {
            let start = Instant::now();
            reader
                .wait(Duration::from_secs(10))
                .map(|_| start.elapsed())
        });
        sleep(Duration::from_millis(100));
        app.program("signal")?.run(&mut [])?;
        Ok(sleeper.join().map_err(|_| "the sleeper failed")??)
    })?;
    assert!(woken < Duration::from_secs(5), "the program woke nobody");
    app.passed("signal", 1, 1)?;
    assert_eq!(first.read()?, Some(7));
    assert_eq!(second.read()?, Some(7));
    std::fs::remove_file(PIN)?;
    Ok(())
}

/// Every record holds its own number in all of its words, so a copy of two
/// records would show.
fn busy(app: &mut App) -> Result<()> {
    let mut mixed: Recent<[u8]> = app.object.recent("MIXED")?;
    load(app, "pour")?;
    let program = app.program("pour")?;
    let done = AtomicBool::new(false);
    let (records, bytes) = scope(|scope| -> Result<(u64, u64)> {
        let writer = scope.spawn(|| {
            let result = (0..RUNS).try_for_each(|_| program.run(&mut []).map(|_| ()));
            done.store(true, Ordering::Release);
            result
        });
        let mut next = 0;
        let mut records = 0;
        let mut bytes = 0;
        loop {
            let last = done.load(Ordering::Acquire);
            while let Some(record) = mixed.read()? {
                let mut words = record.chunks_exact(8).map(|word| {
                    let word = word.try_into().expect("eight bytes");
                    u64::from_ne_bytes(word)
                });
                let number = words.next().ok_or("empty record")?;
                assert!(number >= next, "{number} came after {next}");
                assert!(words.all(|word| word == number));
                assert_eq!(record.len() as u64, (number % 16 + 1) * 8);
                next = number + 1;
                records += 1;
                bytes += 8 + record.len() as u64;
            }
            if last {
                break;
            }
        }
        writer.join().map_err(|_| "the writer failed")??;
        assert_eq!(next, RUNS * RECORDS);
        Ok((records, bytes))
    })?;
    app.passed("pour", 2, RUNS)?;

    // Sixteen records have 16 headers and 1 + 2 + … + 16 words.
    assert_eq!(bytes + mixed.missed(), RUNS * RECORDS / 16 * (16 + 136) * 8);
    writeln!(
        io::stdout(),
        "read {records} of {} records during writes",
        RUNS * RECORDS
    )?;
    Ok(())
}
