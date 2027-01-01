use wasip2::filesystem::types::{
    Descriptor, DescriptorFlags as D, DescriptorStat, DescriptorType as T, OpenFlags as O,
    PathFlags as P,
};
pub const LIMIT: usize = 8192;
pub const CHUNK: u64 = 64 * 1024;
pub struct Response {
    pub header: Vec<u8>,
    pub file: Option<Descriptor>,
    pub len: u64,
}

fn mime(s: &str) -> &'static str {
    match s
        .rsplit_once('.')
        .map(|(_, v)| v.to_ascii_lowercase())
        .as_deref()
    {
        Some("htm" | "html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("txt") => "text/plain; charset=utf-8",
        Some("xml") => "application/xml",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("avif") => "image/avif",
        Some("ico") => "image/x-icon",
        Some("wasm") => "application/wasm",
        Some("glb") => "model/gltf-binary",
        Some("gltf") => "model/gltf+json",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("mp3") => "audio/mpeg",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}

fn segments(url: &str) -> Option<Vec<String>> {
    if !url.is_ascii() || url.bytes().any(|b| b.is_ascii_control() || b == b'#') {
        return None;
    }
    let mut raw = url.split('?').next()?.strip_prefix('/')?.to_owned();
    if raw.is_empty() || raw.ends_with('/') {
        raw.push_str("index.html")
    }
    let mut out = Vec::new();
    for component in raw.split('/') {
        if component.is_empty() || out.len() >= 16 {
            return None;
        }
        let mut buf = Vec::new();
        let mut it = component.bytes();
        while let Some(b) = it.next() {
            let value = if b == b'%' {
                let hi = (it.next()? as char).to_digit(16)?;
                let lo = (it.next()? as char).to_digit(16)?;
                (hi * 16 + lo) as u8
            } else {
                b
            };
            if b"/\\%#?:".contains(&value) || value.is_ascii_control() {
                return None;
            }
            buf.push(value);
        }
        let name = String::from_utf8(buf).ok()?;
        if name.len() > 255
            || name.starts_with('.')
            || name.trim() != name
            || name.ends_with('.')
            || name.chars().any(char::is_control)
        {
            return None;
        }
        out.push(name);
    }
    Some(out)
}

// No multi-component open and no SYMLINK_FOLLOW. Stat before open to reject special
// files, then inspect the opened descriptor. Publish only immutable trusted trees.
fn lookup(root: &Descriptor, parts: &[String]) -> Option<(Descriptor, DescriptorStat)> {
    let mut dir = None;
    for (i, name) in parts.iter().enumerate() {
        let base = dir.as_ref().unwrap_or(root);
        let last = i + 1 == parts.len();
        let kind = if last { T::RegularFile } else { T::Directory };
        if base.stat_at(P::empty(), name).ok()?.type_ != kind {
            return None;
        }
        let d = base
            .open_at(
                P::empty(),
                name,
                if last { O::empty() } else { O::DIRECTORY },
                D::READ,
            )
            .ok()?;
        let st = d.stat().ok()?;
        if st.type_ != kind || (last && st.link_count != 1) {
            return None;
        }
        if last {
            return Some((d, st));
        }
        dir = Some(d);
    }
    None
}

fn response(status: &str, kind: &str, len: u64, tag: &str, file: Option<Descriptor>) -> Response {
    let allow = if status.starts_with("405") {
        "Allow: GET, HEAD\r\n"
    } else {
        ""
    };
    let date = httpdate::fmt_http_date(std::time::SystemTime::now());
    let header = format!("HTTP/1.1 {status}\r\n\
         Date: {date}\r\n\
         Content-Length: {len}\r\n\
         Content-Type: {kind}\r\n\
         {allow}{tag}Cache-Control: private, no-cache\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: default-src 'self'; object-src 'none'; worker-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'\r\n\
         Referrer-Policy: no-referrer\r\n\
         Connection: close\r\n\r\n").into_bytes();
    Response { header, file, len }
}

pub fn error(status: &str) -> Response {
    response(status, "text/plain", 0, "", None)
}

fn parse(buf: &[u8]) -> Option<(&str, &str, Option<&str>)> {
    // httparse accepts bare LF and leading blank lines. Require strict CRLF
    // framing and size the borrowed header slots from this bounded request.
    if buf.len() > LIMIT || !buf.first()?.is_ascii_uppercase() {
        return None;
    }
    let mut lines = 0usize;
    for line in buf.split_inclusive(|&b| b == b'\n') {
        if !line.ends_with(b"\r\n") {
            return None;
        }
        lines += 1;
    }
    let mut headers = vec![httparse::EMPTY_HEADER; lines.saturating_sub(2)];
    let mut req = httparse::Request::new(&mut headers);
    if req.parse(buf).ok()? != httparse::Status::Complete(buf.len()) {
        return None;
    }
    let method = req.method?;
    let url = req.path?;
    if !method.bytes().all(|v| v.is_ascii_uppercase()) {
        return None;
    }
    let mut host = false;
    let mut cl = false;
    let mut condition = None;
    for header in req.headers {
        let name = header.name;
        if !name.bytes().all(|v| v.is_ascii_alphanumeric() || v == b'-') {
            return None;
        }
        let v = std::str::from_utf8(header.value).ok()?;
        match name.to_ascii_lowercase().as_str() {
            "host" => {
                let (addr, port_ok) = v.split_once(':').map_or((v, true), |(a, p)| {
                    (
                        a,
                        !p.is_empty()
                            && p.bytes().all(|b| b.is_ascii_digit())
                            && p.parse::<u16>().is_ok_and(|n| n > 0),
                    )
                });
                if host
                    || !port_ok
                    || !(addr == "127.0.0.1" || addr.eq_ignore_ascii_case("localhost"))
                {
                    return None;
                }
                host = true
            }
            "if-none-match" => {
                if condition.replace(v).is_some() {
                    return None;
                }
            }
            "content-length" => {
                if cl || v != "0" {
                    return None;
                }
                cl = true
            }
            "transfer-encoding" | "expect" => return None,
            _ => {}
        }
    }
    if !host {
        return None;
    }
    Some((method, url, condition))
}

fn request(buf: &[u8]) -> Result<(&str, Vec<String>, Option<&str>), Response> {
    let Some((method, url, condition)) = parse(buf) else {
        return Err(error("400 Bad Request"));
    };
    if !matches!(method, "GET" | "HEAD") {
        return Err(error("405 Method Not Allowed"));
    }
    let Some(parts) = segments(url) else {
        return Err(error("400 Bad Request"));
    };
    Ok((method, parts, condition))
}

pub fn reply(root: &Descriptor, buf: &[u8]) -> Response {
    let (method, parts, condition) = match request(buf) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let Some((file, stat)) = lookup(root, &parts) else {
        return error("404 Not Found");
    };
    found(method, &parts, condition, file, stat)
}

fn found(
    method: &str,
    parts: &[String],
    condition: Option<&str>,
    file: Descriptor,
    stat: DescriptorStat,
) -> Response {
    let kind = mime(parts.last().unwrap());
    let tag = stat
        .data_modification_timestamp
        .map(|t| format!("W/\"{:x}-{:x}-{:x}\"", stat.size, t.seconds, t.nanoseconds));
    let etag = tag
        .as_ref()
        .map(|s| format!("ETag: {s}\r\n"))
        .unwrap_or_default();
    if matches_etag(condition, tag.as_deref()) {
        return response("304 Not Modified", kind, stat.size, &etag, None);
    }
    response(
        "200 OK",
        kind,
        stat.size,
        &etag,
        (method == "GET" && stat.size != 0).then_some(file),
    )
}

fn matches_etag(condition: Option<&str>, tag: Option<&str>) -> bool {
    condition.is_some_and(|value| {
        value == "*"
            || tag.is_some_and(|tag| {
                let opaque = tag.strip_prefix("W/").unwrap_or(tag);
                value.split(',').any(|item| {
                    let item = item.trim();
                    item.strip_prefix("W/").unwrap_or(item) == opaque
                })
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requests() {
        let parsed = parse(b"HEAD / HTTP/1.1\r\nHost: localhost:8080\r\nIf-None-Match: *\r\n\r\n");
        assert_eq!(parsed, Some(("HEAD", "/", Some("*"))));
        for extra in [
            "Host: localhost",
            "Content-Length: 1",
            "Transfer-Encoding: chunked",
            "Expect: 100-continue",
        ] {
            let req = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra}\r\n\r\n");
            assert!(parse(req.as_bytes()).is_none());
        }
        assert!(parse(b"GET / HTTP/1.1\r\nHost: example.org\r\n\r\n").is_none());
        assert!(
            matches!(request(b"PUT / HTTP/1.1\r\nHost: localhost\r\n\r\n"),Err(r) if r.header.starts_with(b"HTTP/1.1 405"))
        );
        assert_eq!(mime("app.MJS"), "text/javascript; charset=utf-8");
    }

    #[test]
    fn conditional_requests() {
        let tag = Some(r#"W/"abc""#);
        assert!(matches_etag(Some("*"), None));
        assert!(matches_etag(Some(r#""old", "abc""#), tag));
        assert!(matches_etag(tag, tag));
        assert!(!matches_etag(Some(r#"W/W/"abc""#), tag));
        assert!(!matches_etag(None, tag));
        assert!(!matches_etag(Some(r#""old""#), tag));
    }

    #[test]
    fn framing_and_authority() {
        for input in [
            "\r\nGET / HTTP/1.1\r\nHost: localhost\r\n\r\n",
            "GET / HTTP/1.1\nHost: localhost\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: localhost\nX: y\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: localhost\r\n X: y\r\n\r\n",
            "GET / HTTP/1.1\r\nHost : localhost\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: localhost\u{a0}\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: localhost:65536\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: localhost\r\n\r\nX",
            "GET / HTTP/1.1\r\nHost: localhost\r\n\r\nGET / HTTP/1.1\r\nHost: localhost\r\n\r\n",
        ] {
            assert!(parse(input.as_bytes()).is_none(), "{input:?}");
        }
        for fields in [
            "Content-Length: \u{a0}0",
            "hOsT: localhost",
            "Content-Length: 00",
            "If-None-Match: *\r\nIf-None-Match: *",
            "Content-Length: 0\r\ncOntEnt-length: 0",
            "Content-Length: 0, 0",
            "Content-Length: 0\r\nTransfer-Encoding: chunked",
            "Transfer-Encoding: identity\r\nContent-Length: 0",
            "Transfer_Encoding: chunked",
            "X: bad\0value",
        ] {
            let input = format!("GET / HTTP/1.1\r\nHost: localhost\r\n{fields}\r\n\r\n");
            assert!(parse(input.as_bytes()).is_none(), "{fields:?}");
        }
        assert!(parse(b"GET / HTTP/1.1\r\nHost: localhost\r\nX: \xff\r\n\r\n").is_none());
    }

    #[test]
    fn header_budget() {
        let many = format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\n{}\r\n",
            "X:\r\n".repeat(200)
        );
        assert!(parse(many.as_bytes()).is_some());
        let prefix = "GET / HTTP/1.0\r\nHost:\tLOCALHOST:18474 \r\nContent-Length: 0\r\nX: ";
        let mut input = format!("{prefix}{}\r\n\r\n", "a".repeat(LIMIT - prefix.len() - 4));
        assert!(parse(input.as_bytes()).is_some());
        input.insert(prefix.len(), 'a');
        assert!(parse(input.as_bytes()).is_none());
    }

    #[test]
    fn paths() {
        for s in [
            "//",
            "/a//b",
            "/%2e%2E/x",
            "/a%2fb",
            "/%5cfoo",
            "/.git",
            "/%c0%af",
            "/abc%00",
            "/foo%252ebar",
            "/a%",
            "/a%3ab",
            "/a#b",
            "/a/..",
            "/%0a",
            "http://example.com/",
        ] {
            assert!(segments(s).is_none(), "{s}")
        }
        assert_eq!(segments("/docs/?x=1").unwrap(), ["docs", "index.html"]);
        assert_eq!(segments("/%E9%A1%B5%20a.html").unwrap(), ["页 a.html"]);
    }
}
