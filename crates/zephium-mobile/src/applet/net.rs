//! HTTPS to an applet's server: one HTTP/1.1 request per connection, every
//! part bounded in size and time, no redirects followed, no cookies, no
//! cache. TLS is rustls (ring) with the system's trust (Tailscale's names
//! carry public certificates), ALPN `http/1.1` only.
//!
//! The network sits behind [`Transport`], so sync and the page's requests
//! are tested with an in-process server.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use super::link::Base;

/// Bytes of a status line and its headers.
const MAX_HEAD_BYTES: usize = 32 * 1024;
const MAX_HEADERS: usize = 64;
/// Longest wait to connect to one address.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// One request to the applet's server. `target` is the path and query
/// exactly as sent (and signed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// One answer. Header names are lower case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    /// The single value of a header; a header sent twice reads as absent.
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut values = self
            .headers
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.as_str());
        let first = values.next()?;
        values.next().is_none().then_some(first)
    }
}

/// What a request may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_response_bytes: usize,
    pub deadline: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NetError {
    #[error("the applet's server cannot be reached; check that Tailscale is on")]
    Unreachable,
    #[error("a secure connection to the applet's server could not be made")]
    Tls,
    #[error("the applet's server took too long to answer")]
    TimedOut,
    #[error("the applet's server sent an answer larger than allowed")]
    TooLarge,
    #[error("the applet's server sent an answer this Zephium cannot read")]
    Malformed,
    #[error("the connection to the applet's server broke")]
    Broken,
}

impl From<io::Error> for NetError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Self::TimedOut,
            io::ErrorKind::InvalidData => Self::Tls,
            _ => Self::Broken,
        }
    }
}

/// Sends one request to `base` and reads its whole answer.
pub trait Transport: Send + Sync {
    fn send(&self, base: &Base, request: &Request, limits: Limits) -> Result<Response, NetError>;
}

/// Writes one request: `Host`, `Content-Length`, `Connection: close`,
/// then the caller's checked headers.
pub fn write_request<W: Write>(
    writer: &mut W,
    authority: &str,
    request: &Request,
) -> io::Result<()> {
    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: {authority}\r\nContent-Length: {}\r\nConnection: close\r\nAccept-Encoding: identity\r\n",
        request.method,
        request.target,
        request.body.len()
    );
    for (name, value) in &request.headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    writer.write_all(head.as_bytes())?;
    writer.write_all(&request.body)?;
    writer.flush()
}

fn check(deadline: Instant) -> Result<(), NetError> {
    if Instant::now() >= deadline {
        Err(NetError::TimedOut)
    } else {
        Ok(())
    }
}

fn read_line<R: BufRead>(
    reader: &mut R,
    used: &mut usize,
    deadline: Instant,
) -> Result<String, NetError> {
    check(deadline)?;
    let mut line = Vec::new();
    let limit = (MAX_HEAD_BYTES.saturating_sub(*used)) as u64 + 1;
    let read = reader.by_ref().take(limit).read_until(b'\n', &mut line)?;
    if read == 0 {
        return Err(NetError::Broken);
    }
    *used += read;
    if *used > MAX_HEAD_BYTES {
        return Err(NetError::TooLarge);
    }
    let text = line.strip_suffix(b"\n").ok_or(NetError::Malformed)?;
    let text = text.strip_suffix(b"\r").unwrap_or(text);
    String::from_utf8(text.to_vec()).map_err(|_| NetError::Malformed)
}

fn read_exact_bounded<R: Read>(
    reader: &mut R,
    body: &mut Vec<u8>,
    length: usize,
    deadline: Instant,
) -> Result<(), NetError> {
    let end = body.len() + length;
    let mut chunk = [0u8; 64 * 1024];
    while body.len() < end {
        check(deadline)?;
        let want = (end - body.len()).min(chunk.len());
        let read = reader.read(&mut chunk[..want])?;
        if read == 0 {
            return Err(NetError::Broken);
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Ok(())
}

/// Reads one answer: by `Content-Length`, by chunks, or to the close.
/// A body over `max` is refused, never cut.
pub fn read_response<R: Read>(
    stream: R,
    max: usize,
    deadline: Instant,
) -> Result<Response, NetError> {
    let mut reader = BufReader::new(stream);
    let mut used = 0;
    let status_line = read_line(&mut reader, &mut used, deadline)?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    let code = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/1.") || code.len() != 3 {
        return Err(NetError::Malformed);
    }
    let status: u16 = code.parse().map_err(|_| NetError::Malformed)?;
    let mut headers = Vec::new();
    loop {
        let line = read_line(&mut reader, &mut used, deadline)?;
        if line.is_empty() {
            break;
        }
        if headers.len() >= MAX_HEADERS {
            return Err(NetError::TooLarge);
        }
        let (name, value) = line.split_once(':').ok_or(NetError::Malformed)?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(NetError::Malformed);
        }
        headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
    }
    let mut response = Response {
        status,
        headers,
        body: Vec::new(),
    };
    let no_body = (100..200).contains(&status) || status == 204 || status == 304;
    if no_body {
        return Ok(response);
    }
    let lengths: Vec<&str> = response
        .headers
        .iter()
        .filter(|(k, _)| k == "content-length")
        .map(|(_, v)| v.as_str())
        .collect();
    let chunked = response
        .headers
        .iter()
        .any(|(k, v)| k == "transfer-encoding" && v.to_ascii_lowercase().contains("chunked"));
    let mut body = Vec::new();
    if chunked {
        loop {
            let line = read_line(&mut reader, &mut used, deadline)?;
            used = 0;
            let size_text = line.split(';').next().unwrap_or_default().trim();
            let size = usize::from_str_radix(size_text, 16).map_err(|_| NetError::Malformed)?;
            if size == 0 {
                // Trailers, up to the blank line.
                while !read_line(&mut reader, &mut used, deadline)?.is_empty() {}
                break;
            }
            if body.len().saturating_add(size) > max {
                return Err(NetError::TooLarge);
            }
            read_exact_bounded(&mut reader, &mut body, size, deadline)?;
            if !read_line(&mut reader, &mut used, deadline)?.is_empty() {
                return Err(NetError::Malformed);
            }
        }
    } else if let Some(first) = lengths.first() {
        if lengths.iter().any(|v| v != first)
            || first.is_empty()
            || !first.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(NetError::Malformed);
        }
        let length: usize = first.parse().map_err(|_| NetError::TooLarge)?;
        if length > max {
            return Err(NetError::TooLarge);
        }
        read_exact_bounded(&mut reader, &mut body, length, deadline)?;
    } else {
        let mut chunk = [0u8; 64 * 1024];
        loop {
            check(deadline)?;
            let read = reader.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            if body.len() + read > max {
                return Err(NetError::TooLarge);
            }
            body.extend_from_slice(&chunk[..read]);
        }
    }
    response.body = body;
    Ok(response)
}

/// A socket whose every read and write waits no longer than the request
/// has left.
pub(crate) struct DeadlineSocket {
    stream: TcpStream,
    deadline: Instant,
}

impl DeadlineSocket {
    fn left(&self) -> io::Result<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            Err(io::ErrorKind::TimedOut.into())
        } else {
            Ok(left)
        }
    }
}

impl Read for DeadlineSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.left()?;
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buf)
    }
}

impl Write for DeadlineSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let left = self.left()?;
        self.stream.set_write_timeout(Some(left))?;
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// Connects to the first address of `host:port` that answers.
pub(crate) fn connect(addrs: &[SocketAddr], deadline: Instant) -> Result<DeadlineSocket, NetError> {
    let mut last = NetError::Unreachable;
    for addr in addrs {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(NetError::TimedOut);
        }
        match TcpStream::connect_timeout(addr, left.min(CONNECT_TIMEOUT)) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(DeadlineSocket { stream, deadline });
            }
            Err(error) if error.kind() == io::ErrorKind::TimedOut => last = NetError::TimedOut,
            Err(_) => last = NetError::Unreachable,
        }
    }
    Err(last)
}

/// The real network: HTTPS with the system's trust.
#[derive(Debug, Default, Clone, Copy)]
pub struct Https;

fn tls_config() -> Result<Arc<rustls::ClientConfig>, NetError> {
    static CONFIG: OnceLock<Option<Arc<rustls::ClientConfig>>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let verifier = rustls_platform_verifier::Verifier::new(provider.clone()).ok()?;
            let mut config = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .ok()?
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(verifier))
                .with_no_client_auth();
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            Some(Arc::new(config))
        })
        .clone()
        .ok_or(NetError::Tls)
}

impl Transport for Https {
    fn send(&self, base: &Base, request: &Request, limits: Limits) -> Result<Response, NetError> {
        let deadline = Instant::now() + limits.deadline;
        let addrs: Vec<SocketAddr> = (base.host(), base.port())
            .to_socket_addrs()
            .map_err(|_| NetError::Unreachable)?
            .collect();
        let socket = connect(&addrs, deadline)?;
        let name = rustls::pki_types::ServerName::try_from(base.host().to_owned())
            .map_err(|_| NetError::Tls)?;
        let connection =
            rustls::ClientConnection::new(tls_config()?, name).map_err(|_| NetError::Tls)?;
        let mut tls = rustls::StreamOwned::new(connection, socket);
        write_request(&mut tls, &base.authority(), request)?;
        read_response(tls, limits.max_response_bytes, deadline)
    }
}

/// Plain HTTP to one fixed address, speaking to it as `base`: a test
/// reaches a server on this machine's loopback as if it were the applet's
/// Tailscale name.
#[cfg(test)]
pub(crate) struct Loopback(pub SocketAddr);

#[cfg(test)]
impl Transport for Loopback {
    fn send(&self, base: &Base, request: &Request, limits: Limits) -> Result<Response, NetError> {
        let deadline = Instant::now() + limits.deadline;
        let mut socket = connect(&[self.0], deadline)?;
        write_request(&mut socket, &base.authority(), request)?;
        read_response(socket, limits.max_response_bytes, deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8], max: usize) -> Result<Response, NetError> {
        read_response(bytes, max, Instant::now() + Duration::from_secs(5))
    }

    #[test]
    fn answers_are_read_by_length_chunks_or_close() {
        let by_length = parse(
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nX-A: 1\r\n\r\nhi",
            10,
        )
        .unwrap();
        assert_eq!(
            (by_length.status, by_length.body.as_slice()),
            (200, &b"hi"[..])
        );
        assert_eq!(by_length.header("x-a"), Some("1"));
        let chunked = parse(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhe\r\n3;x=y\r\nllo\r\n0\r\nT: 1\r\n\r\n",
            10,
        )
        .unwrap();
        assert_eq!(chunked.body, b"hello");
        let to_close = parse(b"HTTP/1.0 401 No\r\n\r\nrefused", 10).unwrap();
        assert_eq!(
            (to_close.status, to_close.body.as_slice()),
            (401, &b"refused"[..])
        );
        let empty = parse(b"HTTP/1.1 204 No Content\r\n\r\n", 10).unwrap();
        assert!(empty.body.is_empty());
    }

    #[test]
    fn unclear_or_oversize_answers_are_refused() {
        let long_head = format!(
            "HTTP/1.1 200 OK\r\nX: {}\r\n\r\n",
            "a".repeat(MAX_HEAD_BYTES)
        );
        let cases: [(&[u8], NetError); 9] = [
            (b"", NetError::Broken),
            (b"SSH-2.0\r\n\r\n", NetError::Malformed),
            (b"HTTP/1.1 2000 OK\r\n\r\n", NetError::Malformed),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n",
                NetError::TooLarge,
            ),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
                NetError::Malformed,
            ),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nab",
                NetError::Broken,
            ),
            (
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nb\r\n",
                NetError::TooLarge,
            ),
            (b"HTTP/1.1 200 OK\r\n\r\n0123456789a", NetError::TooLarge),
            (long_head.as_bytes(), NetError::TooLarge),
        ];
        for (bytes, want) in cases {
            assert_eq!(
                parse(bytes, 10).err(),
                Some(want),
                "{}",
                String::from_utf8_lossy(bytes)
            );
        }
    }

    #[test]
    fn a_request_carries_host_length_and_close() {
        let mut out = Vec::new();
        let request = Request {
            method: "POST".into(),
            target: "/sync/push".into(),
            headers: vec![("x-zs-device".into(), "d".into())],
            body: b"{}".to_vec(),
        };
        write_request(&mut out, "mac.tail1.ts.net:8443", &request).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "POST /sync/push HTTP/1.1\r\nHost: mac.tail1.ts.net:8443\r\nContent-Length: 2\r\nConnection: close\r\nAccept-Encoding: identity\r\nx-zs-device: d\r\n\r\n{}"
        );
    }

    #[test]
    fn a_dripping_server_cannot_outlast_the_deadline() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            for _ in 0..30 {
                if stream.write_all(b"H").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let base = Base::parse("https://mac.tail1.ts.net").unwrap();
        let started = Instant::now();
        let request = Request {
            method: "GET".into(),
            target: "/".into(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        let limits = Limits {
            max_response_bytes: 1024,
            deadline: Duration::from_millis(500),
        };
        assert_eq!(
            Loopback(addr).send(&base, &request, limits).err(),
            Some(NetError::TimedOut)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        server.join().unwrap();
    }

    #[test]
    fn the_tls_config_builds_with_the_system_trust() {
        assert!(tls_config().is_ok());
    }
}
