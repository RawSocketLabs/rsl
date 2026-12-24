//! Process a complete, length-delimited warehouse export four ways.
//! The fixture is generated independently of the XML encoder.
use std::{
    fmt::Write as _,
    io::{self, Write as _},
};
use xml::{Decoder, Document, Encoder, Event, Reader, xml};

const NS: &str = "urn:warehouse:inventory:1";
const ROWS: u32 = 30_000;

#[xml(ns = NS, validate = check)]
struct Inventory {
    #[xml(attribute)]
    count: u32,

    #[xml(name = "Stock")]
    stock: Vec<Stock>,
}

#[xml(ns = NS)]
struct Stock {
    #[xml(attribute)]
    sequence: u32,

    #[xml(name = "Location")]
    location: String,

    #[xml(name = "Units")]
    units: u32,
}

fn check(batch: &Inventory) -> Result<(), &'static str> {
    if batch.stock.len() != batch.count as usize {
        return Err("wrong stock count");
    }
    for (index, row) in batch.stock.iter().enumerate() {
        if row.sequence as usize != index + 1 || row.location.is_empty() {
            return Err("missing location or nonconsecutive sequence");
        }
    }
    Ok(())
}

fn export() -> String {
    let mut wire = format!(r#"<Inventory xmlns="{NS}" xmlns:w="{NS}" count="{ROWS}">"#);
    for i in 1..=ROWS {
        let units = i % 100;
        writeln!(wire, r#"<w:Stock sequence="{i}"><Location>倉庫 &amp; Bay {i}</Location><w:Units>{units}</w:Units></w:Stock>"#).unwrap();
    }
    wire.push_str("</Inventory>");
    wire
}

pub(crate) fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input = export();
    let bytes = input.as_bytes();

    // Pull events over the input slice without keeping a node per record.
    let mut reader = Reader::new(bytes);
    let mut rows = 0;
    while let Some(event) = reader.next_event()? {
        if let Event::Start(element) = event
            && element.name() == (NS, "Stock").into()
        {
            rows += 1;
            assert_eq!(
                element
                    .attribute("sequence")
                    .ok_or("no sequence")?
                    .parse::<u32>()?,
                rows
            );
        }
    }
    assert_eq!(rows, ROWS);

    // Index once for repeated queries. Release the index before typed decoding.
    let document = Document::parse(bytes)?;
    let mut total = 0u64;
    for stock in document.root().children_named((NS, "Stock")) {
        total += stock.child((NS, "Units"))?.text()?.parse::<u64>()?;
    }
    assert_eq!(total, 1_485_000);
    drop(document);

    // Stage only a running total. A later XML error or wrong count invalidates it.
    let mut records = Decoder::default()
        .records::<Stock>()
        .under([(NS, "Inventory")])
        .window_bytes(16 * 1024)
        .build()?;
    let mut sequence = 0;
    let mut staged = 0u64;
    for (index, chunk) in bytes.chunks(8192).enumerate() {
        records.receive(chunk)?;
        while let Some(row) = records.next_owned()? {
            sequence += 1;
            if row.sequence != sequence || row.location.is_empty() {
                return Err("invalid stock record".into());
            }
            staged += u64::from(row.units);
        }
        if index == 0 {
            assert!((1..ROWS).contains(&sequence));
        }
    }
    let summary = records.finish()?;
    if summary.attribute::<u32>("count")? as usize != summary.records {
        return Err("wrong stock count".into());
    }
    assert_eq!(
        (summary.bytes, sequence, staged),
        (bytes.len(), ROWS, total)
    );

    // The transport supplies a byte length. The stream buffers a whole frame.
    let mut stream = Decoder::default().stream();
    let mut source = bytes.chunks(8192).peekable();
    while let Some(chunk) = source.next() {
        stream.receive(chunk)?;
        if source.peek().is_some() {
            assert!(stream.next_exact::<Inventory>(bytes.len())?.is_none());
        }
    }
    let mut batch = stream
        .next_exact::<Inventory>(bytes.len())?
        .ok_or("short export")?;
    stream.finish()?;
    batch.validate()?;
    assert_eq!(
        batch.stock.iter().map(|r| u64::from(r.units)).sum::<u64>(),
        total
    );
    assert_eq!(batch.stock.last().unwrap().location, "倉庫 & Bay 30000");
    let encoder = Encoder::new().root_prefix(NS, "w")?;
    let checked = encoder.to_vec(&batch)?;
    Inventory::decode_exact(&checked)?.validate()?;

    compare_exports(&encoder, &batch)?;

    // A protocol violation is still representable. A damaged closing tag is not.
    batch.stock.last_mut().unwrap().sequence = 1;
    assert!(encoder.to_vec(&batch).is_err());
    let mut fixture = encoder.as_specified().to_vec(&batch)?;
    assert!(!Inventory::decode_exact(&fixture)?.is_valid());
    fixture.pop();
    assert!(Inventory::decode_exact(&fixture).is_err());
    writeln!(
        io::stdout().lock(),
        "{} bytes, {rows} stock records, {total} units",
        bytes.len()
    )?;
    Ok(())
}

/// The reference holds all bytes for comparison. A transport can discard
/// each batch once the write completes.
fn compare_exports(encoder: &Encoder, batch: &Inventory) -> Result<(), Box<dyn std::error::Error>> {
    // Export batches into a reusable buffer. Compare each flushed suffix
    // with the independent whole-document call before releasing it.
    for indent in [0, 2] {
        let settings = encoder.clone().indent(indent);
        let expected = settings.to_vec(batch)?;
        let mut export = settings
            .records::<Stock>()
            .under([(NS, "Inventory")])
            .window_bytes(16 * 1024)
            .build()?;
        export.attribute("count", &batch.count)?;
        let mut out = Vec::new();
        let mut sent = 0;
        for stock in &batch.stock {
            export.encode_into(stock, &mut out)?;
            if out.len() >= 64 * 1024 {
                assert_eq!(out, expected[sent..export.bytes()]);
                sent = export.bytes();
                out.clear();
            }
        }
        assert_eq!(export.records(), batch.count as usize);
        export.finish_into(&mut out)?;
        assert_eq!(out, expected[sent..]);
        assert_eq!(export.bytes(), expected.len());
    }

    Ok(())
}
