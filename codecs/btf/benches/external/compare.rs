//! Standalone peer. Only run on the trusted compiler and kernel fixtures.

#![forbid(unsafe_code)]

use std::hint::black_box;
use std::time::Instant;
use std::{env, fs, str};

use btf::{Btf, EnumValue, Error};
use btf_rs::{Btf as Owned, BtfType, Struct, Type};

fn dump_borrowed(btf: &Btf<'_>) {
    let text = |b| str::from_utf8(b).unwrap();
    println!("T {}", btf.type_count());
    for a in btf.aggregates() {
        println!(
            "A {} {} {} {} {}",
            a.id(),
            u8::from(a.is_union()),
            a.size_bytes(),
            a.members().len(),
            text(a.name())
        );
        for (i, m) in a.members().enumerate() {
            let m = m.unwrap();
            println!(
                "M {} {i} {} {} {} {}",
                a.id(),
                m.type_id(),
                m.declared_bit_offset(),
                m.explicit_bitfield_size().unwrap_or(0),
                text(m.name())
            );
        }
    }
    for e in btf.enums() {
        println!(
            "E {} {} {} {} {}",
            e.id(),
            u8::from(e.is_signed()),
            e.size_bytes(),
            e.values().len(),
            text(e.name())
        );
        for (i, v) in e.values().enumerate() {
            let bits = match v.value() {
                EnumValue::Signed(n) => n as u64,
                EnumValue::Unsigned(n) => n,
            };
            println!("V {} {i} {bits} {}", e.id(), text(v.name()));
        }
    }
}

fn dump_owned(btf: &Owned) {
    let last = btf.base().type_id_range().1;
    println!("T {last}");
    let name = |t: &dyn BtfType| btf.resolve_name(t).unwrap();
    for id in 1..=last {
        let t = btf.resolve_type_by_id(id).unwrap();
        let union = u8::from(matches!(t, Type::Union(_)));
        match t {
            Type::Struct(a) | Type::Union(a) => {
                println!(
                    "A {id} {union} {} {} {}",
                    a.size(),
                    a.members.len(),
                    name(&a)
                );
                for (i, m) in a.members.iter().enumerate() {
                    println!(
                        "M {id} {i} {} {} {} {}",
                        m.get_type_id().unwrap(),
                        m.bit_offset(),
                        m.bitfield_size().unwrap_or(0),
                        name(m)
                    );
                }
            }
            Type::Enum(e) => {
                println!(
                    "E {id} {} {} {} {}",
                    u8::from(e.is_signed()),
                    e.size(),
                    e.members.len(),
                    name(&e)
                );
                for (i, v) in e.members.iter().enumerate() {
                    let bits = if e.is_signed() {
                        v.val() as i32 as u64
                    } else {
                        u64::from(v.val())
                    };
                    println!("V {id} {i} {bits} {}", name(v));
                }
            }
            Type::Enum64(e) => {
                println!(
                    "E {id} {} {} {} {}",
                    u8::from(e.is_signed()),
                    e.size(),
                    e.members.len(),
                    name(&e)
                );
                for (i, v) in e.members.iter().enumerate() {
                    println!("V {id} {i} {} {}", v.val(), name(v));
                }
            }
            _ => {}
        }
    }
}

// Owned peer adapter. Keep the selected Struct alive across all its fields.
fn owned_struct(btf: &Owned, name: &str) -> Result<Struct, Error> {
    let ids = btf.resolve_ids_by_name(name).unwrap();
    let mut structs = ids
        .into_iter()
        .filter_map(|id| match btf.resolve_type_by_id(id).unwrap() {
            Type::Struct(s) => Some(s),
            _ => None,
        });
    let first = structs.next().ok_or(Error::Missing)?;
    if structs.next().is_some() {
        Err(Error::Ambiguous)
    } else {
        Ok(first)
    }
}

fn owned_member(btf: &Owned, owner: &Struct, field: &str, depth: u32) -> Option<u32> {
    assert!(depth < 32);
    let mut found = None;
    for m in &owner.members {
        let candidate = if m.get_name_offset() == Some(0) {
            match btf.resolve_type_by_id(m.get_type_id().unwrap()).unwrap() {
                Type::Struct(child) | Type::Union(child) => {
                    owned_member(btf, &child, field, depth + 1)
                }
                _ => None,
            }
        } else if btf.resolve_name(m).unwrap() == field {
            Some(0)
        } else {
            None
        };
        if let Some(delta) = candidate {
            assert_eq!(m.bitfield_size().unwrap_or(0), 0);
            assert_eq!(m.bit_offset() % 8, 0);
            assert!(found.replace(m.bit_offset() / 8 + delta).is_none());
        }
    }
    found
}

fn anonymous_kib() -> i64 {
    let smaps = fs::read_to_string("/proc/self/smaps_rollup").unwrap();
    smaps
        .lines()
        .find(|l| l.starts_with("Anonymous:"))
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap()
}

fn parse<T>(samples: usize, build: impl Fn() -> T) -> T {
    let before = anonymous_kib();
    let warmup = black_box(build());
    println!("anon_kib {}", anonymous_kib() - before);
    drop(warmup);
    for _ in 0..samples {
        let start = Instant::now();
        let object = black_box(build());
        let parsed = Instant::now();
        drop(object);
        let end = Instant::now();
        println!("parse {}", parsed.duration_since(start).as_nanos());
        println!("drop {}", end.duration_since(parsed).as_nanos());
    }
    build()
}

fn time<T>(label: &str, samples: usize, op: impl Fn() -> T) {
    let batch = |n| {
        let start = Instant::now();
        for _ in 0..n {
            black_box(op());
        }
        start.elapsed().as_nanos()
    };
    let mut n = 1;
    while batch(n) < 2_000_000 {
        n *= 2;
    }
    for _ in 0..samples {
        println!("{label} {:.2}", batch(n) as f64 / f64::from(n));
    }
}

fn bench<T>(
    samples: usize,
    fields: &str,
    resolve: impl Fn(&str) -> Result<T, Error>,
    offset: impl Fn(&T, &str) -> u32,
) {
    let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
    for line in fields.lines() {
        let (owner, member) = line.split_once('.').unwrap();
        if let Some((_, names)) = groups.iter_mut().find(|(name, _)| *name == owner) {
            names.push(member);
        } else {
            groups.push((owner, vec![member]));
        }
    }
    let table = || {
        let mut sum = 0_u64;
        for (owner, names) in black_box(&groups) {
            let s = resolve(owner).unwrap();
            for name in names {
                sum += u64::from(offset(&s, name));
            }
        }
        sum
    };

    // Check every answer independently before using a checksum in timed loops.
    for (owner, names) in &groups {
        let s = resolve(owner).unwrap();
        for name in names {
            println!("field {owner}.{name} {}", offset(&s, name));
        }
    }
    assert!(matches!(resolve("console"), Err(Error::Ambiguous)));
    assert!(matches!(resolve("btf_no_such_struct"), Err(Error::Missing)));
    let tty = resolve("tty_struct").unwrap();
    time("hit", samples, || resolve(black_box("tty_struct")));
    time("miss", samples, || resolve(black_box("btf_no_such_struct")));
    time("duplicate", samples, || resolve(black_box("console")));
    time("resolved", samples, || {
        offset(black_box(&tty), black_box("index"))
    });
    time("single", samples, || {
        let s = resolve(black_box("tty_struct")).unwrap();
        offset(&s, black_box("index"))
    });
    time("table", samples, table);
}

fn main() {
    let args: Vec<_> = env::args().collect();
    let bytes = fs::read(&args[3]).unwrap();
    let borrowed = args[1] == "rsl";
    if args[2] == "dump" {
        return if borrowed {
            dump_borrowed(&Btf::parse(&bytes).unwrap());
        } else {
            let btf = Owned::from_bytes(&bytes).unwrap_or_else(|e| {
                eprintln!("{e}");
                std::process::exit(2);
            });
            dump_owned(&btf);
        };
    }
    let fields = fs::read_to_string(&args[4]).unwrap();
    let samples = args[5].parse().unwrap();
    if borrowed {
        let btf = parse(samples, || Btf::parse(black_box(&bytes)).unwrap());
        println!("index_bytes {}", btf.index_bytes());
        bench(
            samples,
            &fields,
            |name| btf.unique_struct(name),
            |s, name| s.member(name).unwrap().byte_offset().unwrap(),
        );
    } else {
        let btf = parse(samples, || Owned::from_bytes(black_box(&bytes)).unwrap());
        bench(
            samples,
            &fields,
            |name| owned_struct(&btf, name),
            |s, name| owned_member(&btf, s, name, 0).unwrap(),
        );
    }
}
