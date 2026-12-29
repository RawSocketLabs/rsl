//! Bind the object `modules` to the kernel's modules, and make it call their
//! functions.

use std::fs;
use std::io::{self, Write};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{ModuleTypes, Token};

use super::extensions::often;
use super::helpers::App;
use super::packets::{enable, synthetic};
use super::structures::{attach, connect, window};
use super::{Result, flows, part};

/// The modules whose functions the object calls.
const MODULES: [&str; 7] = [
    "nf_conntrack",
    "nf_nat",
    "nf_flow_table",
    "fou",
    "xfrm_interface",
    "tcp_bbr",
    "tcp_dctcp",
];

/// Open the types of all modules, or say which one is missing.
pub(super) fn open() -> Result<Option<Vec<ModuleTypes>>> {
    let mut opened = Vec::new();
    for name in MODULES {
        match ModuleTypes::open(name) {
            Ok(module) => opened.push(module),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                writeln!(io::stdout(), "not tested without {name}: module functions")?;
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(Some(opened))
}

/// Load the object, perhaps with a token, and run some of its programs on a
/// packet.
pub(super) fn load(
    btf: &Btf<'_>,
    opened: &[ModuleTypes],
    token: Option<Token>,
    programs: &[(u32, &str)],
) -> Result<App> {
    let modules = opened
        .iter()
        .map(|module| module.parse(btf))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let object = fs::read("/modules.o")?;
    let mut plan = Image::parse(&object)?.bind_with(&Globals::default(), btf, &modules)?;
    if let Some(token) = token {
        plan.token(token);
    }
    let mut app = App::load("modules", &plan)?;
    for &(slot, name) in programs {
        let program = app.object.program_mut(name).ok_or("missing program")?;
        program
            .load()
            .map_err(|error| format!("loading {name}: {error}"))?;
        app.program(name)?.test_run(&synthetic(), &mut [0; 128])?;
        app.passed(name, slot, 1)?;
    }
    Ok(app)
}

pub(super) fn run() -> Result<()> {
    let Some(opened) = open()? else {
        return Ok(());
    };
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let programs = [
        (0, "packet"),
        (1, "frame"),
        (2, "flow"),
        (3, "tunnel"),
        (4, "interface"),
    ];
    let mut app = load(&btf, &opened, None, &programs)?;
    part("modules: flows::found", || flows::found(&mut app))?;
    enable(c"lo")?;
    part("modules: bbr", || bbr(&mut app, &btf))?;
    part("modules: dctcp", || dctcp(&mut app, &btf))
}

fn bbr(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let members = btf.unique_struct("tcp_congestion_ops")?;
    let algorithm = match members.member("tso_segs") {
        Ok(_) => "BBR_EXACT",
        Err(_) => "BBR",
    };
    let link = attach(app, algorithm, btf)?;
    let mut streams = connect("rsl_bbr")?;
    assert!(window(&mut streams)? >= 4);
    app.noted("bbr_begin", 5, 1, 1)?;
    often(app, "bbr_control", 6)?;
    assert!(app.notes.count(7)? > 0, "bbr_resume");
    drop((streams, link));
    writeln!(io::stdout(), "congestion control of the module tcp_bbr")?;
    Ok(())
}

fn dctcp(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    /// Whether connections ask for marks of congestion.
    const MARKS: &str = "/proc/sys/net/ipv4/tcp_ecn";
    let before = fs::read(MARKS)?;
    fs::write(MARKS, "1")?;
    let link = attach(app, "DCTCP", btf)?;
    let mut streams = connect("rsl_dctcp")?;
    fs::write(MARKS, before)?;
    assert!(window(&mut streams)? >= 2);
    app.noted("dctcp_begin", 8, 1, 1)?;
    for (slot, name) in [
        (9, "dctcp_acknowledged"),
        (10, "dctcp_event"),
        (11, "dctcp_resume"),
    ] {
        assert!(app.notes.count(slot)? > 0, "{name} did not run");
    }
    often(app, "dctcp_grow", 12)?;
    drop((streams, link));
    writeln!(io::stdout(), "congestion control of the module tcp_dctcp")?;
    Ok(())
}
