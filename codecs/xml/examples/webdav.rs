//! Turn the successful `ETags` in a `WebDAV` multistatus into a sync manifest.
//! This client expects property responses and leaves hrefs URI-encoded.
use std::io::{self, Write};
use xml::{Document, Name, Writer};

const DAV: &str = "DAV:";
const INPUT: &[u8] = br#"<D:multistatus xmlns:D="DAV:" xmlns:vendor="urn:vendor">
  <D:response>
    <D:href>/media/A%20B?part=1&amp;lang=en</D:href>
    <D:propstat>
      <D:prop><vendor:getetag>ignore</vendor:getetag><D:getetag>"rev&amp;7"</D:getetag></D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
    <D:propstat>
      <D:prop><D:getcontentlength/></D:prop>
      <D:status>HTTP/1.1 404 Not Found</D:status>
    </D:propstat>
  </D:response>
  <response xmlns="DAV:">
    <href>/media/missing</href>
    <propstat><prop><getetag/></prop><status>HTTP/1.1 404 Not Found</status></propstat>
  </response>
  <response xmlns="DAV:">
    <href>/media/next</href>
    <propstat><prop><getetag>W/"next"</getetag></prop><status>HTTP/1.1 200 OK</status></propstat>
  </response>
</D:multistatus>"#;

fn manifest(input: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let document = Document::parse(input)?;
    let root = document.root();
    if root.name() != Name::new(DAV, "multistatus") {
        return Err("expected DAV multistatus".into());
    }
    let mut bytes = Vec::new();
    let mut out = Writer::new(&mut bytes);
    out.start("manifest")?;
    for response in root.children_named((DAV, "response")) {
        let href = response.child((DAV, "href"))?.text()?;
        for group in response.children_named((DAV, "propstat")) {
            let status = group.child((DAV, "status"))?.text()?;
            if status.split_ascii_whitespace().nth(1) != Some("200") {
                continue;
            }
            if let Some(etag) = group.child((DAV, "prop"))?.find_child((DAV, "getetag")) {
                out.start("resource")?;
                out.attribute("href", href)?;
                out.text(etag.text()?)?;
                out.end()?;
            }
        }
    }
    out.end()?;
    out.finish()?;
    Ok(bytes)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bytes = manifest(INPUT)?;
    assert_eq!(bytes,br#"<manifest><resource href="/media/A%20B?part=1&amp;lang=en">"rev&amp;7"</resource><resource href="/media/next">W/"next"</resource></manifest>"#);
    io::stdout().lock().write_all(&bytes)?;
    Ok(())
}
