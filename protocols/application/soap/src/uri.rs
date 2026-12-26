//! RFC 3986 §§2–3 syntax for SOAP identifiers. Never normalize, resolve or dereference them.
use core::net::Ipv6Addr;

pub(super) const NONE: &str = "http://www.w3.org/2003/05/soap-envelope/role/none";

fn ordinary(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=".contains(&c)
}

fn component(value: &str, extra: &[u8]) -> bool {
    let mut bytes = value.bytes();
    while let Some(c) = bytes.next() {
        if c == b'%' {
            if !(0..2).all(|_| bytes.next().is_some_and(|b| b.is_ascii_hexdigit())) {
                return false;
            }
        } else if !ordinary(c) && !extra.contains(&c) {
            return false;
        }
    }
    true
}

fn ip_literal(literal: &str) -> bool {
    if let Some(future) = literal.strip_prefix(['v', 'V']) {
        let Some((version, address)) = future.split_once('.') else {
            return false;
        };
        return !version.is_empty()
            && version.bytes().all(|c| c.is_ascii_hexdigit())
            && !address.is_empty()
            && address.bytes().all(|c| ordinary(c) || c == b':');
    }
    literal.parse::<Ipv6Addr>().is_ok()
}

fn authority(value: &str) -> bool {
    let host = match value.split_once('@') {
        Some((user, host)) if component(user, b":") => host,
        Some(_) => return false,
        None => value,
    };
    let port = |s: &str| s.bytes().all(|c| c.is_ascii_digit());
    if let Some(bracketed) = host.strip_prefix('[') {
        let Some((literal, suffix)) = bracketed.split_once(']') else {
            return false;
        };
        return ip_literal(literal)
            && (suffix.is_empty() || suffix.strip_prefix(':').is_some_and(port));
    }
    match host.split_once(':') {
        Some((name, number)) => component(name, b"") && port(number),
        None => component(host, b""),
    }
}

//~ rejects soap12-part1#useofuris reason="No XML Base or transport URI is available to resolve relative identifiers."
pub(super) fn absolute(uri: &str) -> bool {
    let Some((scheme, rest)) = uri.split_once(':') else {
        return false;
    };
    if !scheme
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        || !scheme
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
    {
        return false;
    }
    let path = match rest.split_once('#') {
        Some((path, fragment)) if component(fragment, b":@/?") => path,
        Some(_) => return false,
        None => rest,
    };

    // The first '?' starts the query. Further '?' characters are valid there.
    if let Some(rest) = path.strip_prefix("//") {
        let (host, suffix) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
        return authority(host) && component(suffix, b":@/?");
    }
    component(path, b":@/?")
}
