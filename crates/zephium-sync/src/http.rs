//! A small, strict HTTP/1.1 exchange over blocking sockets: one request and
//! one response per connection, bodies by `Content-Length` only, every part
//! bounded in size and time. Both ends of sync speak only to each other, so
//! nothing else of HTTP is needed.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// Bytes of a request or status line plus its headers.
pub(crate) const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 32;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HttpError {
    /// The peer sent something that is not the HTTP this module speaks.
    Malformed,
    /// A head or body passed its bound.
    TooLarge,
    /// The exchange ran past its deadline or a read timed out.
    TimedOut,
    /// The connection failed or closed early.
    Io,
}

impl From<std::io::Error> for HttpError {
    fn from(error: std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => Self::TimedOut,
            _ => Self::Io,
        }
    }
}

/// A parsed request or status line with its headers.
#[derive(Debug)]
pub(crate) struct Head {
    /// The three parts of the first line.
    pub start: [String; 3],
    headers: Vec<(String, String)>,
}

impl Head {
    /// The single value of a header, by lowercase name. A header sent twice
    /// reads as absent, so a duplicate can never pick which value counts.
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut values = self
            .headers
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.as_str());
        let first = values.next()?;
        values.next().is_none().then_some(first)
    }

    fn has(&self, name: &str) -> bool {
        self.headers.iter().any(|(key, _)| key == name)
    }

    /// The body length, refusing chunked bodies and unclear lengths.
    pub fn content_length(&self, max: usize) -> Result<usize, HttpError> {
        if self.has("transfer-encoding") {
            return Err(HttpError::Malformed);
        }
        if !self.has("content-length") {
            return Ok(0);
        }
        let text = self.header("content-length").ok_or(HttpError::Malformed)?;
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(HttpError::Malformed);
        }
        let length: usize = text.parse().map_err(|_| HttpError::TooLarge)?;
        if length > max {
            return Err(HttpError::TooLarge);
        }
        Ok(length)
    }
}

/// A socket whose every read waits no longer than the exchange has left, so
/// a peer that drips bytes cannot hold a connection past its deadline.
pub(crate) struct DeadlineStream<'a> {
    stream: &'a TcpStream,
    deadline: Instant,
    io_timeout: Duration,
}

impl<'a> DeadlineStream<'a> {
    pub(crate) fn new(stream: &'a TcpStream, deadline: Instant, io_timeout: Duration) -> Self {
        Self {
            stream,
            deadline,
            io_timeout,
        }
    }
}

impl Read for DeadlineStream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.stream
            .set_read_timeout(Some(left.min(self.io_timeout)))?;
        let mut stream = self.stream;
        stream.read(buf)
    }
}

fn check_deadline(deadline: Instant) -> Result<(), HttpError> {
    if Instant::now() >= deadline {
        Err(HttpError::TimedOut)
    } else {
        Ok(())
    }
}

/// Reads a first line and headers, up to the blank line.
pub(crate) fn read_head<R: Read>(
    reader: &mut BufReader<R>,
    deadline: Instant,
) -> Result<Head, HttpError> {
    let mut used = 0usize;
    let mut lines = Vec::new();
    loop {
        check_deadline(deadline)?;
        let mut line = Vec::new();
        let limit = (MAX_HEAD_BYTES - used) as u64 + 1;
        let read = reader.by_ref().take(limit).read_until(b'\n', &mut line)?;
        if read == 0 {
            return Err(HttpError::Io);
        }
        used += read;
        if used > MAX_HEAD_BYTES {
            return Err(HttpError::TooLarge);
        }
        let Some(text) = line.strip_suffix(b"\r\n") else {
            return Err(HttpError::Malformed);
        };
        if text.is_empty() {
            break;
        }
        let text = std::str::from_utf8(text).map_err(|_| HttpError::Malformed)?;
        if lines.len() > MAX_HEADERS {
            return Err(HttpError::TooLarge);
        }
        lines.push(text.to_owned());
    }
    let mut lines = lines.into_iter();
    let first = lines.next().ok_or(HttpError::Malformed)?;
    let mut parts = first.splitn(3, ' ');
    let start = [
        parts.next().unwrap_or_default().to_owned(),
        parts.next().unwrap_or_default().to_owned(),
        parts.next().unwrap_or_default().to_owned(),
    ];
    if start.iter().any(String::is_empty) {
        return Err(HttpError::Malformed);
    }
    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(HttpError::Malformed)?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(HttpError::Malformed);
        }
        headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
    }
    Ok(Head { start, headers })
}

/// Reads exactly `length` body bytes before the deadline.
pub(crate) fn read_body<R: Read>(
    reader: &mut BufReader<R>,
    length: usize,
    deadline: Instant,
) -> Result<Vec<u8>, HttpError> {
    let mut body = vec![0u8; length];
    let mut filled = 0;
    while filled < length {
        check_deadline(deadline)?;
        let end = length.min(filled + 64 * 1024);
        let read = reader.read(&mut body[filled..end])?;
        if read == 0 {
            return Err(HttpError::Io);
        }
        filled += read;
    }
    Ok(body)
}

#[cfg(any(test, target_os = "macos"))]
fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Content Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "Service Unavailable",
    }
}

/// Writes one complete response and closes the exchange.
#[cfg(any(test, target_os = "macos"))]
pub(crate) fn write_response<W: Write>(
    writer: &mut W,
    status: u16,
    headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        reason(status),
        body.len()
    );
    for (name, value) in headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    writer.write_all(head.as_bytes())?;
    writer.write_all(body)?;
    writer.flush()
}

/// Writes one request whose headers the caller already checked.
pub(crate) fn write_request<W: Write>(
    writer: &mut W,
    method: &str,
    path: &str,
    host: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<()> {
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if !body.is_empty() {
        head.push_str("Content-Type: application/json\r\n");
    }
    for (name, value) in headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    writer.write_all(head.as_bytes())?;
    writer.write_all(body)?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn parse(bytes: &[u8]) -> Result<(Head, Vec<u8>), HttpError> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut reader = BufReader::new(bytes);
        let head = read_head(&mut reader, deadline)?;
        let length = head.content_length(1024)?;
        let body = read_body(&mut reader, length, deadline)?;
        Ok((head, body))
    }

    #[test]
    fn a_plain_request_parses() {
        let (head, body) = parse(
            b"POST /v1/sync HTTP/1.1\r\nHost: x\r\nX-ZS-Ts: 5\r\nContent-Length: 2\r\n\r\n{}",
        )
        .unwrap();
        assert_eq!(
            head.start,
            ["POST", "/v1/sync", "HTTP/1.1"].map(String::from)
        );
        assert_eq!(head.header("x-zs-ts"), Some("5"));
        assert_eq!(body, b"{}");
    }

    #[test]
    fn unclear_or_oversize_requests_are_refused() {
        let long_header = format!(
            "GET / HTTP/1.1\r\nX-A: {}\r\n\r\n",
            "a".repeat(MAX_HEAD_BYTES)
        );
        let cases: [(&str, &[u8], HttpError); 8] = [
            (
                "bare newline",
                b"GET / HTTP/1.1\nHost: x\n\n",
                HttpError::Malformed,
            ),
            ("no version", b"GET /\r\n\r\n", HttpError::Malformed),
            (
                "chunked",
                b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
                HttpError::Malformed,
            ),
            (
                "two lengths",
                b"POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
                HttpError::Malformed,
            ),
            (
                "signed length",
                b"POST / HTTP/1.1\r\nContent-Length: +1\r\n\r\na",
                HttpError::Malformed,
            ),
            (
                "body over bound",
                b"POST / HTTP/1.1\r\nContent-Length: 1025\r\n\r\n",
                HttpError::TooLarge,
            ),
            (
                "short body",
                b"POST / HTTP/1.1\r\nContent-Length: 3\r\n\r\nab",
                HttpError::Io,
            ),
            (
                "head over bound",
                long_header.as_bytes(),
                HttpError::TooLarge,
            ),
        ];
        for (name, bytes, expected) in cases {
            assert_eq!(parse(bytes).err(), Some(expected), "{name}");
        }
    }

    #[test]
    fn a_dripping_peer_cannot_outlast_the_deadline() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let dripper = std::thread::spawn(move || {
            let mut stream = TcpStream::connect(addr).unwrap();
            // One byte of a request line every 100 ms, never a line end.
            for _ in 0..30 {
                if stream.write_all(b"G").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let (stream, _) = listener.accept().unwrap();
        let started = Instant::now();
        let deadline = started + Duration::from_millis(500);
        let mut reader = BufReader::new(DeadlineStream::new(
            &stream,
            deadline,
            Duration::from_secs(15),
        ));
        assert_eq!(
            read_head(&mut reader, deadline).err(),
            Some(HttpError::TimedOut)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(reader);
        drop(stream);
        dripper.join().unwrap();
    }

    #[test]
    fn responses_carry_their_length() {
        let mut out = Vec::new();
        write_response(&mut out, 401, &[("X-A", "1")], b"{}").unwrap();
        let (head, body) = parse(&out).unwrap();
        assert_eq!(head.start[1], "401");
        assert_eq!(head.header("x-a"), Some("1"));
        assert_eq!(body, b"{}");
    }
}
