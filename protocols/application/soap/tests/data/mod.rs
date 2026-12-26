//! Deterministic large messages shared with the end-to-end benchmark.
use std::fmt::Write;

pub(super) fn report(count: usize) -> String {
    let template = include_str!("../../examples/data/report.xml");
    let (before, rows) = template.split_once("      <t:Reading").unwrap();
    let (_, after) = rows.split_once("    </t:Report>").unwrap();
    let mut wire = before.replace("count=\"3\"", &format!("count=\"{count}\""));
    for i in 0..count {
        let label = ["roof &amp; east", "乾燥室", "rack"][i % 3];
        let temperature = i32::try_from(i).unwrap() - 4000;
        writeln!(
            wire,
            r#"      <t:Reading sensor="{label}-{i}" milliCelsius="{temperature}"/>"#
        )
        .unwrap();
    }
    wire.push_str("    </t:Report>");
    wire.push_str(after);
    wire
}

pub(super) fn mixed(wire: &str) -> String {
    let fault = include_str!("../../examples/data/fault.xml")
        .split_once("<env:Body>")
        .unwrap()
        .1
        .split_once("</env:Body>")
        .unwrap()
        .0;
    wire.replace("</env:Body>", &format!("{fault}</env:Body>"))
}
