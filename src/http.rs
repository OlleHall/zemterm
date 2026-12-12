//! A small blocking HTTP/1.1 client for the speech services. Plain `http://` only, which is
//! what local Whisper and LLM servers speak; it keeps TLS libraries out of the binary.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::lang::{tr, trf};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// `host:port` and path of an `http://` URL.
fn split_url(url: &str) -> Result<(String, &str), String> {
    let url = url.trim();
    let Some(rest) = url.strip_prefix("http://") else {
        return Err(if url.starts_with("https://") {
            tr!("https is not supported, use http://", "https stöds inte, använd http://").into()
        } else {
            trf!("invalid address: {url}", "ogiltig adress: {url}")
        });
    };
    let (authority, path) = match rest.find(['/', '?']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err(trf!("invalid address: {url}", "ogiltig adress: {url}"));
    }
    // A port is given unless the authority ends with the host (or an IPv6 literal's bracket).
    let has_port = authority.rsplit_once(':').is_some_and(|(_, p)| !p.contains(']'));
    let authority = if has_port { authority.to_string() } else { format!("{authority}:80") };
    Ok((authority, path))
}

/// POST `body` and return the status code and the response body.
pub fn post(url: &str, content_type: &str, body: &[u8], timeout: Duration) -> Result<(u16, Vec<u8>), String> {
    let (authority, path) = split_url(url)?;
    let path = if path.starts_with('?') { format!("/{path}") } else { path.to_string() };
    let addrs = authority.to_socket_addrs().map_err(|e| format!("{authority}: {e}"))?;
    let mut last_err = None;
    let mut stream = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(s) => {
                stream = Some(s);
                break;
            },
            Err(e) => last_err = Some(e),
        }
    }
    let mut stream = stream.ok_or_else(|| match last_err {
        Some(e) => format!("{authority}: {e}"),
        None => trf!("{authority}: not found", "{authority}: hittades inte"),
    })?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let host = authority.strip_suffix(":80").unwrap_or(&authority);
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: zemterm\r\nAccept: */*\r\n\
         Content-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let io_err = |e: std::io::Error| match e.kind() {
        ErrorKind::WouldBlock | ErrorKind::TimedOut => {
            trf!("{host} did not answer within {} s", "{host} svarade inte inom {} s", timeout.as_secs())
        },
        _ => format!("{host}: {e}"),
    };
    stream.write_all(head.as_bytes()).map_err(io_err)?;
    stream.write_all(body).map_err(io_err)?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).map_err(io_err)?;
    parse_response(&response).ok_or_else(|| trf!("{host} gave an invalid answer", "{host} gav ett ogiltigt svar"))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn parse_response(data: &[u8]) -> Option<(u16, Vec<u8>)> {
    let end = find(data, b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&data[..end]);
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split_whitespace().nth(1)?.parse().ok()?;
    let (mut chunked, mut len) = (false, None);
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        match name.trim().to_ascii_lowercase().as_str() {
            "transfer-encoding" => chunked = value.to_ascii_lowercase().contains("chunked"),
            "content-length" => len = value.trim().parse::<usize>().ok(),
            _ => {},
        }
    }
    let mut body = data[end + 4..].to_vec();
    if chunked {
        body = dechunk(&body)?;
    } else if let Some(n) = len {
        body.truncate(n);
    }
    Some((status, body))
}

fn dechunk(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = find(data, b"\r\n")?;
        let size = std::str::from_utf8(&data[..eol]).ok()?.split(';').next()?.trim();
        let size = usize::from_str_radix(size, 16).ok()?;
        data = &data[eol + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(data.get(..size)?);
        data = &data[size..];
        data = data.strip_prefix(b"\r\n").unwrap_or(data);
    }
}

/// A `multipart/form-data` body: returns the content type (with the boundary) and the body.
pub fn multipart(fields: &[(&str, &str)], file: (&str, &str, &str, &[u8])) -> (String, Vec<u8>) {
    let boundary = format!("zemterm{:016x}", std::process::id() as u64 ^ file.3.len() as u64 ^ 0x5eed_c0de);
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
        );
    }
    let (name, filename, mime, data) = file;
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\n\
             Content-Type: {mime}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_urls() {
        assert_eq!(split_url("http://10.0.0.1:4488/transcribe").unwrap(), ("10.0.0.1:4488".into(), "/transcribe"));
        assert_eq!(split_url("http://server/v1/x").unwrap(), ("server:80".into(), "/v1/x"));
        assert_eq!(split_url("http://[::1]:8000").unwrap(), ("[::1]:8000".into(), "/"));
        assert_eq!(split_url("http://[::1]/a").unwrap(), ("[::1]:80".into(), "/a"));
        assert!(split_url("https://x/").unwrap_err().contains("https"));
        assert!(split_url("server/x").is_err());
    }

    #[test]
    fn parses_responses() {
        let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello trailing";
        assert_eq!(parse_response(plain), Some((200, b"hello".to_vec())));
        let chunked =
            b"HTTP/1.1 422 Unprocessable\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nab\r\n\r\n3;x=y\r\ncde\r\n0\r\n\r\n";
        assert_eq!(parse_response(chunked), Some((422, b"ab\r\ncde".to_vec())));
        assert_eq!(parse_response(b"garbage"), None);
    }
}
