//! Compare adapter overhead with one runtime, outside the timed loops.
#![allow(
    clippy::print_stdout,
    reason = "Benchmark results are the executable output"
)]
use serde::{Deserialize, Serialize};
use std::{hint::black_box as bb, time::Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};
use xml::{Decoder, xml};

/// Repeated telemetry readings under one document root.
#[xml]
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Report {
    #[xml(name = "Reading")]
    #[serde(rename = "Reading")]
    rows: Vec<Reading>,
}

/// Attribute and escaped text with owned storage.
#[xml]
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Reading {
    #[xml(attribute)]
    #[serde(rename = "@sequence")]
    sequence: u32,

    #[xml(text)]
    #[serde(rename = "$text")]
    label: String,
}

/// Stage a finite Tokio input for quick-xml's synchronous Serde adapter.
async fn staged_read(input: &[u8]) -> Report {
    let mut text = String::new();
    let limit = xml::Limits::default().bytes;
    input
        .take(limit as u64 + 1)
        .read_to_string(&mut text)
        .await
        .unwrap();
    assert!(text.len() <= limit);
    quick_xml::de::from_str(&text).unwrap()
}

async fn staged_write(out: &mut Vec<u8>, report: &Report) {
    let text = quick_xml::se::to_string(report).unwrap();
    out.write_all(text.as_bytes()).await.unwrap();
}

async fn drain(mut input: &[u8]) -> usize {
    let mut rows = Decoder::default()
        .records::<Reading>()
        .under(["Report"])
        .window_bytes(16384)
        .build()
        .unwrap();
    while let Some(row) = rows.read_next_async(&mut input).await.unwrap() {
        bb(row);
    }
    rows.finish().unwrap().records
}

async fn transfer(report: &Report) -> Report {
    let (mut tx, mut rx) = duplex(64);
    let (send, receive) = tokio::join!(xml::to_async_writer(&mut tx, report), async {
        Decoder::default().stream().read_next_async(&mut rx).await
    });
    send.unwrap();
    receive.unwrap().unwrap()
}

async fn run(count: u32) {
    let model = Report {
        rows: (0..count)
            .map(|sequence| Reading {
                sequence,
                label: format!("Lab & sensor {sequence}"),
            })
            .collect(),
    };
    let bytes = model.to_bytes().unwrap();
    let input = bytes.as_slice();
    let mut out = Vec::new();
    xml::to_async_writer(&mut out, &model).await.unwrap();
    assert_eq!(out, bytes);
    out.clear();
    staged_write(&mut out, &model).await;
    assert_eq!(out, bytes);
    assert_eq!(staged_read(input).await, model);
    assert_eq!(
        xml::from_async_reader::<Report>(&mut &*input)
            .await
            .unwrap(),
        model
    );
    assert_eq!(drain(input).await, model.rows.len());
    assert_eq!(transfer(&model).await, model);
    if cfg!(debug_assertions) {
        return;
    }
    let iterations = (8192 / count).max(1);
    println!("rows={count} bytes={} median_ns [min,max]", input.len());
    macro_rules! measure {
        ($name:literal,$op:expr) => {{
            let mut samples = [0; 11];
            bb($op);
            for sample in &mut samples {
                let start = Instant::now();
                for _ in 0..iterations {
                    bb($op);
                }
                *sample = start.elapsed().as_nanos() / u128::from(iterations);
            }
            samples.sort_unstable();
            println!("{} {} [{},{}]", $name, samples[5], samples[0], samples[10]);
        }};
    }
    measure!(
        "blocking_read",
        xml::from_reader::<Report>(&mut bb(input)).unwrap()
    );
    measure!(
        "async_read",
        xml::from_async_reader::<Report>(&mut bb(input))
            .await
            .unwrap()
    );
    measure!("quick_staged_read", staged_read(bb(input)).await);
    measure!("blocking_write", {
        out.clear();
        xml::to_writer(&mut out, bb(&model)).unwrap();
        out.len()
    });
    measure!("async_write", {
        out.clear();
        xml::to_async_writer(&mut out, bb(&model)).await.unwrap();
        out.len()
    });
    measure!("quick_staged_write", {
        out.clear();
        staged_write(&mut out, bb(&model)).await;
        out.len()
    });
    measure!(
        "blocking_frame",
        Decoder::default()
            .stream()
            .read_next::<Report>(&mut bb(input))
            .unwrap()
            .unwrap()
    );
    measure!(
        "async_frame",
        Decoder::default()
            .stream()
            .read_next_async::<Report>(&mut bb(input))
            .await
            .unwrap()
            .unwrap()
    );
    measure!("async_records", drain(bb(input)).await);
    measure!("async_duplex_64", transfer(bb(&model)).await);
}

fn main() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    for count in [1, 1024, 20000] {
        runtime.block_on(run(count));
    }
}
