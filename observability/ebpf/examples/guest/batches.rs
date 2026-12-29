//! Read and change many entries at once, in larger copies of the maps of the
//! object `maps`. No program runs here.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::fs;
use std::io::{self, Write as _};
use std::thread::sleep;
use std::time::{Duration, Instant};

use rsl_ebpf::Plain;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{
    Array, BatchError, HashMap, Object, PerCpuArray, PerCpuHashMap, Update, take,
};
use rsl_ebpf::maps::Prefix;

use super::Result;

/// More than one group of the reader, which has at most 4096 entries.
const MANY: u32 = 10_000;

/// Error number and progress of a refused batch.
fn refusal(result: std::result::Result<(), BatchError>) -> (Option<i32>, usize) {
    let error = result.expect_err("a refusal");
    (error.source.raw_os_error(), error.done)
}

/// Insert many entries into a map that gets memory for them on demand. On
/// PowerPC and MIPS the memory does not always arrive as fast as the entries.
fn insert<K: Plain, V: Plain>(map: &HashMap<K, V>, entries: &[(K, V)]) -> Result<()> {
    let start = Instant::now();
    let mut rest = entries;
    while let Err(error) = map.update_many(rest) {
        let slow = cfg!(any(
            target_arch = "powerpc64",
            target_arch = "powerpc",
            target_arch = "mips64"
        ));
        let other = error.source.kind() != io::ErrorKind::OutOfMemory;
        if other || !slow || start.elapsed() > Duration::from_secs(10) {
            return Err(error.into());
        }
        rest = &rest[error.done..];
        writeln!(
            io::stdout(),
            "batches: no memory yet, {} entries left",
            rest.len()
        )?;
        sleep(Duration::from_millis(1));
    }
    Ok(())
}

pub(super) fn run() -> Result<()> {
    let bytes = fs::read("/maps.o")?;
    let mut plan = Image::parse(&bytes)?.bind(&Globals::default())?;
    for name in [
        "HASH",
        "LRU",
        "GROWING",
        "SPLIT",
        "LRU_SPLIT",
        "ROUTES",
        "WORDS",
        "TALLY",
    ] {
        plan.map_max_entries(name, MANY * 2)?;
    }
    let mut object = plan.load()?;
    hashes(&mut object)?;
    split(&mut object, "SPLIT", true)?;
    split(&mut object, "LRU_SPLIT", false)?;
    padded(&mut object)?;
    wide(&mut object)?;
    prefixes(&mut object)?;
    arrays(&mut object)
}

fn hashes(object: &mut Object) -> Result<()> {
    let map: HashMap<[u32; 2], u64> = take(object, "HASH")?;
    keyed(&map, |n| [n, !n], u64::from, 1)?;

    // A missing key in the middle stops a removal there.
    map.update_many(&[([1, 1], 1), ([2, 2], 2), ([3, 3], 3)])?;
    assert_eq!(
        refusal(map.delete_many(&[[1, 1], [9, 9], [3, 3]])),
        (Some(libc::ENOENT), 1)
    );
    assert_eq!(refusal(map.delete_many(&[[9, 9]])), (Some(libc::ENOENT), 0));
    assert!(map.get(&[1, 1]).is_err());
    assert_eq!(map.get(&[3, 3])?, 3);

    // The later one of two equal keys wins.
    map.update_many(&[([3, 3], 30), ([3, 3], 31)])?;
    assert_eq!(map.get(&[3, 3])?, 31);

    // No value of this map has a lock.
    let mut entries = map.entries().locked();
    let error = entries.next().ok_or("no answer")?.unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
    assert!(entries.next().is_none());

    // A full map says how many entries it took.
    drop(map.drain().collect::<io::Result<Vec<_>>>()?);
    let entries: Vec<_> = (0..MANY * 2 + 5).map(|n| ([n, 0], 1)).collect();
    let full = (Some(libc::E2BIG), MANY as usize * 2);
    assert_eq!(refusal(map.update_many(&entries)), full);

    // An abandoned removal leaves the later groups.
    let mut drain = map.drain();
    drain.next().ok_or("no entry")??;
    drop(drain);
    let left = map.entries().collect::<io::Result<Vec<_>>>()?.len();
    assert!(left > 0 && left < MANY as usize * 2, "{left}");

    keyed(&take(object, "GROWING")?, |n| n, |n| n + 1, 50)?;
    let recent: HashMap<u32, u64> = take(object, "LRU")?;
    recent.update_many(&[(1, 10), (2, 20)])?;
    let seen: BTreeMap<_, _> = recent.entries().collect::<io::Result<_>>()?;
    assert_eq!(seen, BTreeMap::from([(1, 10), (2, 20)]));
    Ok(())
}

/// Write, read and remove many entries. A map that still moves its entries
/// can skip or repeat some, so it gets several `attempts`.
fn keyed<K, V>(
    map: &HashMap<K, V>,
    key: fn(u32) -> K,
    value: fn(u32) -> V,
    attempts: u32,
) -> Result<()>
where
    K: Plain + Ord + Debug,
    V: Plain + PartialEq + Debug,
{
    assert!(map.entries().next().is_none(), "empty");
    assert!(map.drain().next().is_none(), "empty");
    map.update_many(&[])?;
    map.delete_many(&[])?;
    let list =
        |range: std::ops::Range<u32>| -> Vec<_> { range.map(|n| (key(n), value(n))).collect() };
    insert(map, &list(0..MANY))?;

    let all = list(0..MANY).into_iter().collect();
    let complete = (0..attempts).any(|_| {
        let seen = map.entries().collect::<io::Result<BTreeMap<K, V>>>();
        let complete = seen.is_ok_and(|seen| seen == all);
        if !complete {
            sleep(Duration::from_millis(20));
        }
        complete
    });
    assert!(complete, "missing entries");
    let keys: Vec<K> = (0..MANY / 2).map(key).collect();
    map.delete_many(&keys)?;
    let mut left = BTreeMap::new();
    for entry in map.drain() {
        let (key, value) = entry?;
        let twice = left.insert(key, value).is_some();
        assert!(!twice || attempts > 1, "removed twice");
    }
    assert_eq!(left, list(MANY / 2..MANY).into_iter().collect());
    assert!(map.next_key(None)?.is_none());
    Ok(())
}

/// The same with a value for each CPU.
fn split(object: &mut Object, name: &'static str, exact: bool) -> Result<()> {
    let map: PerCpuHashMap<u32, u64> = take(object, name)?;
    let cpus = map.cpus().len();
    let values = |key: u32| -> Vec<u64> {
        (0..cpus as u64)
            .map(|cpu| u64::from(key) * 10 + cpu)
            .collect()
    };
    let count = if exact { MANY } else { 100 };
    let entries: Vec<_> = (0..count).map(|key| (key, values(key))).collect();
    map.update_many(&entries)?;
    assert_eq!(map.get(&7)?, values(7));
    let seen: BTreeMap<_, _> = map.entries().collect::<io::Result<_>>()?;
    assert_eq!(seen, entries.iter().cloned().collect(), "{name}");
    map.delete_many(&[0, 1])?;
    assert_eq!(
        refusal(map.delete_many(&[2, 1])),
        (Some(libc::ENOENT), 1),
        "{name}"
    );
    let removed: BTreeMap<_, _> = map.drain().collect::<io::Result<_>>()?;
    assert_eq!(removed, entries.into_iter().skip(3).collect(), "{name}");
    assert!(map.next_key(None)?.is_none(), "{name}");

    let error = map
        .update_many(&[(1, values(1)), (2, vec![1; cpus + 1])])
        .unwrap_err();
    assert_eq!(error.source.kind(), io::ErrorKind::InvalidInput);
    assert!(map.next_key(None)?.is_none(), "nothing was sent");
    Ok(())
}

/// Linux pads these values for each CPU.
fn padded(object: &mut Object) -> Result<()> {
    let map: PerCpuHashMap<u32, [u32; 3]> = take(object, "THREES")?;
    let cpus = u32::try_from(map.cpus().len())?;
    let values = |key| (0..cpus).map(|cpu| [key, cpu, !cpu]).collect();
    let entries: Vec<(u32, Vec<_>)> = (0..8).map(|key| (key, values(key))).collect();
    map.update_many(&entries)?;
    for (key, values) in &entries {
        assert_eq!(map.get(key)?, *values);
    }
    let seen: BTreeMap<_, _> = map.entries().collect::<io::Result<_>>()?;
    assert_eq!(seen, entries.into_iter().collect());
    Ok(())
}

/// Only one of these values fits at first, and some groups have more.
fn wide(object: &mut Object) -> Result<()> {
    let map: HashMap<u32, [u64; 16384]> = take(object, "WIDE")?;
    for n in 0..64 {
        let value: Box<[u64; 16384]> = vec![u64::from(n); 16384]
            .try_into()
            .map_err(|_| "another length")?;
        map.update(&n, &value, Update::Insert)?;
    }
    for entries in [map.entries(), map.drain()] {
        let mut seen = BTreeSet::new();
        for entry in entries {
            let (key, value) = entry?;
            assert!(value.iter().all(|word| *word == u64::from(key)));
            assert!(seen.insert(key), "twice");
        }
        assert_eq!(seen, (0..64).collect());
    }
    Ok(())
}

fn prefixes(object: &mut Object) -> Result<()> {
    let routes: HashMap<Prefix<4>, u32> = take(object, "ROUTES")?;
    let networks: Vec<_> = (0..MANY)
        .map(|n| {
            let [_, _, high, low] = n.to_be_bytes();
            (Prefix::new(24, [10, high, low, 0]), n)
        })
        .collect();
    insert(&routes, &networks)?;
    let seen: BTreeSet<u32> = routes
        .entries()
        .map(|entry| Ok(entry?.1))
        .collect::<io::Result<_>>()?;
    assert_eq!(seen, (0..MANY).collect());
    let error = routes.drain().next().ok_or("no answer")?.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    let keys: Vec<_> = networks.iter().map(|(key, _)| *key).collect();
    routes.delete_many(&keys)?;
    assert!(routes.entries().next().is_none());
    Ok(())
}

fn arrays(object: &mut Object) -> Result<()> {
    let words: Array<i32> = take(object, "WORDS")?;
    let values: Vec<i32> = (0..20_000).map(|n| -n).collect();
    words.set_all(&values)?;
    assert_eq!(words.get(3)?, -3);
    assert_eq!(words.get_all()?, values);
    let short = words.set_all(&values[1..]).map_err(|error| error.kind());
    assert_eq!(short, Err(io::ErrorKind::InvalidInput));

    // Smaller than one group.
    let pairs: Array<[u32; 2]> = take(object, "PAIRS")?;
    pairs.set_all(&[[1, 2], [3, 4]])?;
    assert_eq!(pairs.get_all()?, [[1, 2], [3, 4]]);

    // Its values have no lock.
    for refused in [
        pairs.get_all_locked().map(drop),
        pairs.set_all_locked(&[[5, 6], [7, 8]]),
    ] {
        let number = refused.err().and_then(|error| error.raw_os_error());
        assert_eq!(number, Some(libc::EINVAL));
    }
    assert_eq!(pairs.get(0)?, [1, 2]);

    let tally: PerCpuArray<u64> = take(object, "TALLY")?;
    let cpus = tally.cpus().len() as u64;
    let values: Vec<Vec<u64>> = (0..u64::from(MANY) * 2)
        .map(|n| (0..cpus).map(|cpu| n * 10 + cpu).collect())
        .collect();
    tally.set_all(&values)?;
    assert_eq!(tally.get(3)?, values[3]);
    assert_eq!(tally.get_all()?, values);
    Ok(())
}
