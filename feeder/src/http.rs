//! Reading one HTTP request, and answering it, for the small servers on 127.0.0.1.

use std::time::Duration;

use tokio::{io::AsyncReadExt, net::TcpStream, time::timeout};

/// Largest request line and headers.
const MAX_HEAD: usize = 8 * 1024;

pub(crate) struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    /// Names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    /// The values of the header `name` (lower case).
    pub fn header(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .collect()
    }
}

/// A refusal: the status and what to say.
pub(crate) type Refusal = (u16, &'static str);

pub(crate) fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        301 => "Moved Permanently",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Content Too Large",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

/// Takes what was sent but not read (a refused body) off the socket, a little of it, so closing
/// doesn't reset the connection before the answer is read.
pub(crate) async fn drain(s: &mut TcpStream) {
    let mut rest = [0u8; 4096];
    let mut taken = 0;
    while taken < 256 * 1024 {
        match timeout(Duration::from_millis(500), s.read(&mut rest)).await {
            Ok(Ok(n)) if n > 0 => taken += n,
            _ => break,
        }
    }
}

/// Reads a request. `guard` sees all but its body, before anything else about it is judged.
pub(crate) async fn read(
    s: &mut TcpStream,
    max_body: usize,
    guard: impl Fn(&Request) -> Result<(), Refusal>,
) -> Result<Request, Refusal> {
    const BAD: Refusal = (400, "bad request");
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    let head_end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
        if buf.len() > MAX_HEAD {
            return Err((431, "request headers too large"));
        }
        match s.read(&mut chunk).await {
            Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
            _ => return Err(BAD),
        }
    };
    if head_end > MAX_HEAD {
        return Err((431, "request headers too large"));
    }
    let head = std::str::from_utf8(&buf[..head_end - 4]).map_err(|_| BAD)?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (first.next(), first.next(), first.next(), first.next())
    else {
        return Err(BAD);
    };
    if !version.starts_with("HTTP/1.") || method.is_empty() {
        return Err(BAD);
    }
    let mut headers = Vec::new();
    for l in lines {
        let (k, v) = l.split_once(':').ok_or(BAD)?;
        headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut r = Request {
        method: method.to_owned(),
        path: path.to_owned(),
        query: query.to_owned(),
        headers,
        body: Vec::new(),
    };
    guard(&r)?;
    if !r.header("transfer-encoding").is_empty() {
        return Err(BAD);
    }
    let len = match r.header("content-length")[..] {
        [] => 0,
        [one] if !one.is_empty() && one.bytes().all(|b| b.is_ascii_digit()) => {
            // Too long to be a number is too long.
            one.parse::<usize>().unwrap_or(usize::MAX)
        }
        _ => return Err(BAD),
    };
    if len > max_body {
        return Err((413, "request body too large"));
    }
    let mut body = buf[head_end..].to_vec();
    while body.len() < len {
        match s.read(&mut chunk).await {
            Ok(n) if n > 0 => body.extend_from_slice(&chunk[..n]),
            _ => return Err(BAD),
        }
    }
    body.truncate(len);
    r.body = body;
    Ok(r)
}
