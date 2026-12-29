//! Load programs of the object `inspect` with other settings of the verifier,
//! and compare what Linux says about their functions and maps with other
//! sources.

use std::fs;
use std::io::{self, ErrorKind, Write};
use std::num::NonZero;
use std::path::Path;

use rsl_ebpf::image::Prepared;
use rsl_ebpf::inspect;
use rsl_ebpf::loader::{HashMap, Object, Update, pinned_map_read_only, pinned_map_write_only};
use rsl_ebpf::program::{Detail, Program, ProgramError, Verifier};

use super::{Result, part};

const RESTRICT: &str = "/proc/sys/kernel/kptr_restrict";

pub(super) fn run(plan: &Prepared<'_>) -> Result<()> {
    let mut object = plan.load()?;
    part("loading: alignment", || alignment(&mut object))?;
    part("loading: logs", || logs(&mut object))?;
    part("loading: tests", || tests(&mut plan.load()?))?;
    part("loading: functions", || functions(&mut object))?;
    map(&object)
}

fn program<'a>(object: &'a mut Object, name: &str) -> Result<&'a mut Program> {
    Ok(object.program_mut(name).ok_or("missing program")?)
}

fn labels(object: &Object) -> Result<HashMap<u32, u64>> {
    let labels = object.map("LABELS").ok_or("missing LABELS")?;
    Ok(labels.clone().try_into()?)
}

fn alignment(object: &mut Object) -> Result<()> {
    labels(object)?.update(&0, &0x0807_0605_0403_0201, Update::Any)?;
    let crooked = program(object, "crooked")?;
    let strict = Verifier::new().strict_alignment();
    let Err(ProgramError::Verify { source, .. }) = crooked.verifier(strict).load() else {
        return Err("a read from an odd address passed".into());
    };
    assert_eq!(source.source.kind(), ErrorKind::PermissionDenied);
    assert!(source.log.contains("misaligned"), "{}", source.log);
    assert_eq!(crooked.verifier_log(), "");

    // The same with a requested log.
    let Err(ProgramError::Verify { source, .. }) =
        crooked.verifier(strict.log(Detail::Summary)).load()
    else {
        return Err("a read from an odd address passed".into());
    };
    assert!(source.log.contains("misaligned"), "{}", source.log);

    // The last setting counts, and this processor can do it.
    crooked.verifier(strict.any_alignment()).load()?;
    assert_eq!(crooked.fd()?.run(&mut [])?, 1);
    writeln!(io::stdout(), "strict alignment refused a program")?;
    Ok(())
}

fn logs(object: &mut Object) -> Result<()> {
    let plain = program(object, "plain")?;
    plain
        .verifier(Verifier::new().log(Detail::Summary))
        .load()?;
    let summary = plain.verifier_log();
    assert!(summary.contains("processed "), "{summary}");
    assert!(!summary.contains("R1=ctx()"), "{summary}");

    // More than the first buffer has room for.
    let shout = program(object, "shout")?;
    shout.verifier(Verifier::new().log(Detail::Steps)).load()?;
    let steps = shout.verifier_log();
    assert!(steps.contains("R1=ctx()"), "no steps");
    assert!(steps.contains("processed "), "no end");
    assert!(steps.len() > 1 << 20, "{} bytes", steps.len());
    writeln!(
        io::stdout(),
        "logs of {} and {} bytes",
        object_log(object, "plain")?,
        object_log(object, "shout")?
    )?;
    Ok(())
}

fn object_log(object: &Object, name: &str) -> Result<usize> {
    let program = object.program(name).ok_or("missing program")?;
    Ok(program.verifier_log().len())
}

/// Settings that must not change what a correct program does.
fn tests(object: &mut Object) -> Result<()> {
    let settings = Verifier::new()
        .random_upper_halves()
        .frequent_states()
        .consistent_bounds();
    let divided = program(object, "divided")?;
    divided.verifier(settings).load()?;
    assert_eq!(divided.fd()?.run(&mut [])?, 1);
    assert_eq!(divided.verifier_log(), "");
    Ok(())
}

fn functions(object: &mut Object) -> Result<()> {
    fs::write(RESTRICT, "0")?;
    let divided = program(object, "divided")?;
    divided.load()?;
    let divided = divided.fd()?;
    let functions = divided.functions()?;
    if functions.len() < 2 && cfg!(any(target_arch = "arm", target_arch = "mips64")) {
        // Linux translates no program there that calls its own functions.
        return Ok(writeln!(
            io::stdout(),
            "not tested without native code: the functions of a program"
        )?);
    }
    let mut names = functions.iter().map(|function| function.name.as_deref());
    assert_eq!(names.next(), Some(Some("divided")));
    assert_eq!(names.next(), Some(Some("apart")));
    assert_eq!(names.next(), None);
    assert_eq!(functions[0].instruction, Some(0));
    assert!(functions[1].instruction > Some(0));
    let sizes: u32 = functions.iter().map(|function| function.size).sum();
    assert_eq!(sizes as usize, divided.native()?.len());

    // The kernel's own list of symbols says the same.
    let symbols = fs::read_to_string("/proc/kallsyms")?;
    let whole = divided.info()?.tag;
    for (index, function) in functions.iter().enumerate() {
        let address = function.address.ok_or("no address")?;
        let tag = u64::from_be_bytes(if index == 0 { whole } else { function.tag });
        let name = function.name.as_deref().unwrap_or_default();
        let digits = 2 * size_of::<usize>();
        let symbol = format!("{address:0digits$x} t bpf_prog_{tag:016x}_{name}\t[bpf]");
        assert!(symbols.contains(&symbol), "{symbol} is missing");
    }

    // Each line belongs to one of them.
    let lines = divided.lines()?;
    assert!(lines.len() > 1, "{lines:?}");
    for line in &lines {
        let address = line.address.ok_or("no address")?.get();
        assert!(
            functions.iter().any(|function| {
                let start = function.address.map_or(0, NonZero::get);
                (start..start + u64::from(function.size)).contains(&address)
            }),
            "{line:?}"
        );
    }

    fs::write(RESTRICT, "2")?;
    let hidden = divided.functions();
    let hidden_lines = divided.lines();
    fs::write(RESTRICT, "0")?;
    for (hidden, shown) in hidden?.iter().zip(&functions) {
        assert_eq!((hidden.address, hidden.size), (None, 0));
        assert_eq!((&hidden.name, hidden.tag), (&shown.name, shown.tag));
        assert_eq!(hidden.instruction, shown.instruction);
    }
    let hidden_lines = hidden_lines?;
    assert_eq!(hidden_lines.len(), lines.len());
    assert!(hidden_lines.iter().all(|line| line.address.is_none()));
    writeln!(io::stdout(), "functions have the addresses of kallsyms")?;
    Ok(())
}

fn map(object: &Object) -> Result<()> {
    let map = object.map("LABELS").ok_or("missing LABELS")?;
    let info = map.info()?;
    assert_eq!((info.id, info.interface, info.extra), (map.id(), None, 0));
    assert_eq!((info.kernel_types, info.kernel_value_type), (None, None));

    let labels = labels(object)?;
    labels.update(&0, &1, Update::Any)?;
    let reader: HashMap<u32, u64> = inspect::map_read_only(info.id)?.try_into()?;
    assert_eq!(reader.get(&0)?, 1);
    let refused = reader.update(&0, &2, Update::Any);
    assert_eq!(
        refused.err().map(|error| error.kind()),
        Some(ErrorKind::PermissionDenied)
    );
    assert_eq!(labels.get(&0)?, 1);

    // A pin gives the same choice, and also the opposite one.
    let path = Path::new("/sys/fs/bpf/labels");
    map.pin(path)?;
    let reader: HashMap<u32, u64> = pinned_map_read_only(path)?.try_into()?;
    let writer: HashMap<u32, u64> = pinned_map_write_only(path)?.try_into()?;
    writer.update(&0, &3, Update::Any)?;
    assert_eq!(reader.get(&0)?, 3);
    let refused = [
        reader.update(&0, &4, Update::Any).err(),
        writer.get(&0).err(),
    ];
    for error in refused {
        let kind = error.map(|error| error.kind());
        assert_eq!(kind, Some(ErrorKind::PermissionDenied));
    }
    fs::remove_file(path)?;
    writeln!(io::stdout(), "a map open for reading refuses a change")?;
    Ok(())
}
