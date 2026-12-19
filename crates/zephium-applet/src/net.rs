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
        single_header(&self.headers, name)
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

/// Sends one request to `base` and reads its whole answer, or opens it and
/// reads its body in parts.
pub trait Transport: Send + Sync {
    fn send(&self, base: &Base, request: &Request, limits: Limits) -> Result<Response, NetError>;

    /// The same request, its body read as it arrives. `connected` gets a
    /// [`Closer`] as soon as the socket is connected, before TLS, the upload
    /// and the answer's head, so the request can be ended from another
    /// thread at every later stage. By default the whole answer is read
    /// first and `connected` is not called.
    fn open(
        &self,
        base: &Base,
        request: &Request,
        limits: Limits,
        connected: &mut dyn FnMut(Closer),
    ) -> Result<Streaming, NetError> {
        let _ = connected;
        let response = self.send(base, request, limits)?;
        Ok(Streaming {
            status: response.status,
            headers: response.headers,
            parts: Box::new(Whole(response.body)),
        })
    }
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

/// Reads a status line and headers, at most [`MAX_HEAD_BYTES`] in all.
fn read_head<R: BufRead>(
    reader: &mut R,
    deadline: Instant,
) -> Result<(u16, Vec<(String, String)>), NetError> {
    let mut used = 0;
    let status_line = read_line(reader, &mut used, deadline)?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    let code = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/1.") || code.len() != 3 {
        return Err(NetError::Malformed);
    }
    let status: u16 = code.parse().map_err(|_| NetError::Malformed)?;
    let mut headers = Vec::new();
    loop {
        let line = read_line(reader, &mut used, deadline)?;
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
    Ok((status, headers))
}

/// The single value of header `name` (lower case) among `headers`; a header
/// sent twice reads as absent.
pub fn single_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let mut values = headers
        .iter()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.as_str());
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

/// How an answer's body ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    /// This many bytes are left.
    Length(usize),
    /// Chunks; this many bytes are left of the present one (0: a size line
    /// comes next).
    Chunked(usize),
    /// Up to the close.
    ToClose,
}

/// An answer's body, read in parts as it arrives. Every byte counts toward
/// `max`; a body over it is refused, never cut.
pub struct BodyReader<S: Read> {
    reader: BufReader<S>,
    framing: Framing,
    total: usize,
    max: usize,
    deadline: Instant,
    done: bool,
}

impl<S: Read> BodyReader<S> {
    /// The body after `headers` of an answer with `status` to a request
    /// with `method`.
    fn new(
        reader: BufReader<S>,
        method: &str,
        status: u16,
        headers: &[(String, String)],
        max: usize,
        deadline: Instant,
    ) -> Result<Self, NetError> {
        let mut body = Self {
            reader,
            framing: Framing::ToClose,
            total: 0,
            max,
            deadline,
            done: false,
        };
        // The answer to HEAD has no body, whatever its length header says.
        if method.eq_ignore_ascii_case("HEAD")
            || (100..200).contains(&status)
            || status == 204
            || status == 304
        {
            body.done = true;
            return Ok(body);
        }
        let lengths: Vec<&str> = headers
            .iter()
            .filter(|(k, _)| k == "content-length")
            .map(|(_, v)| v.as_str())
            .collect();
        let chunked = headers
            .iter()
            .any(|(k, v)| k == "transfer-encoding" && v.to_ascii_lowercase().contains("chunked"));
        if chunked {
            body.framing = Framing::Chunked(0);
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
            body.framing = Framing::Length(length);
        }
        Ok(body)
    }

    /// Reads into `out` at most `want` bytes, waiting for at least one.
    fn read_some(&mut self, out: &mut Vec<u8>, want: usize) -> Result<usize, NetError> {
        check(self.deadline)?;
        let mut chunk = [0u8; 64 * 1024];
        let want = want.min(chunk.len());
        let read = self.reader.read(&mut chunk[..want])?;
        out.extend_from_slice(&chunk[..read]);
        Ok(read)
    }

    /// One step: some bytes of the body into `out` (at most `want`), or
    /// the end.
    fn step(&mut self, out: &mut Vec<u8>, want: usize) -> Result<(), NetError> {
        match self.framing {
            Framing::Length(0) => self.done = true,
            Framing::Length(left) => {
                let read = self.read_some(out, left.min(want))?;
                if read == 0 {
                    return Err(NetError::Broken);
                }
                self.total += read;
                self.framing = Framing::Length(left - read);
                if left == read {
                    self.done = true;
                }
            }
            Framing::ToClose => {
                let read = self.read_some(out, want)?;
                if read == 0 {
                    self.done = true;
                } else if self.total + read > self.max {
                    return Err(NetError::TooLarge);
                }
                self.total += read;
            }
            Framing::Chunked(0) => {
                let mut used = 0;
                let line = read_line(&mut self.reader, &mut used, self.deadline)?;
                let size_text = line.split(';').next().unwrap_or_default().trim();
                let size = usize::from_str_radix(size_text, 16).map_err(|_| NetError::Malformed)?;
                if size == 0 {
                    // Trailers, up to the blank line.
                    while !read_line(&mut self.reader, &mut used, self.deadline)?.is_empty() {}
                    self.done = true;
                    return Ok(());
                }
                if self.total.saturating_add(size) > self.max {
                    return Err(NetError::TooLarge);
                }
                self.framing = Framing::Chunked(size);
            }
            Framing::Chunked(left) => {
                let read = self.read_some(out, left.min(want))?;
                if read == 0 {
                    return Err(NetError::Broken);
                }
                self.total += read;
                self.framing = Framing::Chunked(left - read);
                if left == read {
                    let mut used = 0;
                    if !read_line(&mut self.reader, &mut used, self.deadline)?.is_empty() {
                        return Err(NetError::Malformed);
                    }
                }
            }
        }
        Ok(())
    }

    /// Whether the next step can go on without waiting for the network.
    fn ready(&mut self) -> bool {
        let buffered = self.reader.buffer();
        match self.framing {
            Framing::Chunked(0) => buffered.contains(&b'\n'),
            _ => !buffered.is_empty(),
        }
    }

    /// The next part of the body: what has arrived, at least one byte and
    /// at most `max_part`, waiting for the first; `None` at the end.
    pub fn next_part(&mut self, max_part: usize) -> Result<Option<Vec<u8>>, NetError> {
        let mut out = Vec::new();
        let max_part = max_part.max(1);
        while out.is_empty() && !self.done {
            self.step(&mut out, max_part)?;
        }
        while !self.done && out.len() < max_part && self.ready() {
            let want = max_part - out.len();
            self.step(&mut out, want)?;
        }
        Ok((!out.is_empty()).then_some(out))
    }
}

/// Reads one answer: by `Content-Length`, by chunks, or to the close.
/// A body over `max` is refused, never cut.
pub fn read_response<R: Read>(
    stream: R,
    method: &str,
    max: usize,
    deadline: Instant,
) -> Result<Response, NetError> {
    let mut reader = BufReader::new(stream);
    let (status, headers) = read_head(&mut reader, deadline)?;
    let mut parts = BodyReader::new(reader, method, status, &headers, max, deadline)?;
    let mut body = Vec::new();
    while let Some(part) = parts.next_part(64 * 1024)? {
        body.extend_from_slice(&part);
    }
    Ok(Response {
        status,
        headers,
        body,
    })
}

/// An answer whose body is still arriving.
pub struct Streaming {
    pub status: u16,
    /// Lower-case names.
    pub headers: Vec<(String, String)>,
    pub parts: Box<dyn Parts>,
}

impl Streaming {
    pub fn header(&self, name: &str) -> Option<&str> {
        single_header(&self.headers, name)
    }
}

/// A body read in parts.
pub trait Parts: Send {
    /// See [`BodyReader::next_part`].
    fn next_part(&mut self, max_part: usize) -> Result<Option<Vec<u8>>, NetError>;
}

impl<S: Read + Send> Parts for BodyReader<S> {
    fn next_part(&mut self, max_part: usize) -> Result<Option<Vec<u8>>, NetError> {
        BodyReader::next_part(self, max_part)
    }
}

/// A body already read whole, given in parts.
struct Whole(Vec<u8>);

impl Parts for Whole {
    fn next_part(&mut self, max_part: usize) -> Result<Option<Vec<u8>>, NetError> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let rest = self.0.split_off(self.0.len().min(max_part.max(1)));
        Ok(Some(std::mem::replace(&mut self.0, rest)))
    }
}

/// Shuts a connection's socket down from another thread, so a read or
/// write waiting on it ends at once.
pub struct Closer(TcpStream);

impl Closer {
    pub fn close(&self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

/// Opens a request on `socket` (plain or under TLS) and reads its head.
fn open_on<S: Read + Write + Send + 'static>(
    mut stream: S,
    authority: &str,
    request: &Request,
    limits: Limits,
    deadline: Instant,
) -> Result<Streaming, NetError> {
    write_request(&mut stream, authority, request)?;
    let mut reader = BufReader::with_capacity(64 * 1024, stream);
    let (status, headers) = read_head(&mut reader, deadline)?;
    let parts = BodyReader::new(
        reader,
        &request.method,
        status,
        &headers,
        limits.max_response_bytes,
        deadline,
    )?;
    Ok(Streaming {
        status,
        headers,
        parts: Box::new(parts),
    })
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

impl Https {
    /// Connects and starts TLS; `connected` gets the closer before TLS.
    fn tls(
        base: &Base,
        deadline: Instant,
        connected: &mut dyn FnMut(Closer),
    ) -> Result<rustls::StreamOwned<rustls::ClientConnection, DeadlineSocket>, NetError> {
        let addrs: Vec<SocketAddr> = (base.host(), base.port())
            .to_socket_addrs()
            .map_err(|_| NetError::Unreachable)?
            .collect();
        let socket = connect(&addrs, deadline)?;
        if let Ok(stream) = socket.stream.try_clone() {
            connected(Closer(stream));
        }
        let name = rustls::pki_types::ServerName::try_from(base.host().to_owned())
            .map_err(|_| NetError::Tls)?;
        let connection =
            rustls::ClientConnection::new(tls_config()?, name).map_err(|_| NetError::Tls)?;
        Ok(rustls::StreamOwned::new(connection, socket))
    }
}

impl Transport for Https {
    fn send(&self, base: &Base, request: &Request, limits: Limits) -> Result<Response, NetError> {
        let deadline = Instant::now() + limits.deadline;
        let mut tls = Self::tls(base, deadline, &mut |_| {})?;
        write_request(&mut tls, &base.authority(), request)?;
        read_response(tls, &request.method, limits.max_response_bytes, deadline)
    }

    fn open(
        &self,
        base: &Base,
        request: &Request,
        limits: Limits,
        connected: &mut dyn FnMut(Closer),
    ) -> Result<Streaming, NetError> {
        let deadline = Instant::now() + limits.deadline;
        let tls = Self::tls(base, deadline, connected)?;
        open_on(tls, &base.authority(), request, limits, deadline)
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
        read_response(socket, &request.method, limits.max_response_bytes, deadline)
    }

    fn open(
        &self,
        base: &Base,
        request: &Request,
        limits: Limits,
        connected: &mut dyn FnMut(Closer),
    ) -> Result<Streaming, NetError> {
        let deadline = Instant::now() + limits.deadline;
        let socket = connect(&[self.0], deadline)?;
        if let Ok(stream) = socket.stream.try_clone() {
            connected(Closer(stream));
        }
        open_on(socket, &base.authority(), request, limits, deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8], max: usize) -> Result<Response, NetError> {
        read_response(bytes, "GET", max, Instant::now() + Duration::from_secs(5))
    }

    #[test]
    fn an_answer_to_head_has_no_body_whatever_its_length_says() {
        let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Type: text/plain\r\n\r\n";
        let deadline = Instant::now() + Duration::from_secs(5);
        let head = read_response(&answer[..], "HEAD", 10, deadline).unwrap();
        assert_eq!((head.status, head.body.len()), (200, 0));
        assert_eq!(head.header("content-length"), Some("5"));
        // Chunked or to the close: still nothing is read after the head.
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert!(read_response(&chunked[..], "HEAD", 10, deadline)
            .unwrap()
            .body
            .is_empty());
        // The same answer to GET promised five bytes that never came.
        assert_eq!(
            read_response(&answer[..], "GET", 10, deadline).err(),
            Some(NetError::Broken)
        );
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
    fn a_body_comes_in_parts_as_it_arrives_and_a_closer_ends_the_wait() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = [0u8; 1024];
            let _ = stream.read(&mut head);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n6\r\ndata: \r\n")
                .unwrap();
            // The rest waits for the reader to have seen the first part.
            go_rx.recv().unwrap();
            stream.write_all(b"3\r\nhi\n\r\n0\r\n\r\n").unwrap();
            // A second connection: one part, then silence until closed.
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut head);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nab")
                .unwrap();
            let _ = stream.read(&mut head);
        });
        let base = Base::parse("https://mac.tail1.ts.net").unwrap();
        let request = Request {
            method: "POST".into(),
            target: "/v1/chat/completions".into(),
            headers: Vec::new(),
            body: b"{}".to_vec(),
        };
        let limits = Limits {
            max_response_bytes: 1024,
            deadline: Duration::from_secs(10),
        };
        let mut open = Loopback(addr)
            .open(&base, &request, limits, &mut |_| {})
            .unwrap();
        assert_eq!(open.status, 200);
        assert_eq!(open.header("content-type"), Some("text/event-stream"));
        assert_eq!(
            open.parts.next_part(1024).unwrap(),
            Some(b"data: ".to_vec())
        );
        go_tx.send(()).unwrap();
        let mut rest = Vec::new();
        while let Some(part) = open.parts.next_part(1024).unwrap() {
            rest.extend(part);
        }
        assert_eq!(rest, b"hi\n");
        let mut closer = None;
        let mut open = Loopback(addr)
            .open(&base, &request, limits, &mut |c| closer = Some(c))
            .unwrap();
        assert_eq!(open.parts.next_part(1024).unwrap(), Some(b"ab".to_vec()));
        let closer = closer.unwrap();
        let started = Instant::now();
        let waiting = std::thread::spawn(move || open.parts.next_part(1024));
        std::thread::sleep(Duration::from_millis(100));
        closer.close();
        assert!(waiting.join().unwrap().is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
        server.join().unwrap();
    }

    #[test]
    fn a_request_can_be_closed_before_its_answer_s_head_arrives() {
        // The server takes the request and never answers: without a closer
        // until the head, a cancel would wait out the whole deadline.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            while matches!(stream.read(&mut buf), Ok(n) if n > 0) {}
        });
        let base = Base::parse("https://mac.tail1.ts.net").unwrap();
        let request = Request {
            method: "POST".into(),
            target: "/v1/chat/completions".into(),
            headers: Vec::new(),
            body: b"{}".to_vec(),
        };
        let limits = Limits {
            max_response_bytes: 1024,
            deadline: Duration::from_secs(30),
        };
        let (closer_tx, closer_rx) = std::sync::mpsc::channel();
        let started = Instant::now();
        let opening = std::thread::spawn(move || {
            Loopback(addr)
                .open(&base, &request, limits, &mut |c| {
                    let _ = closer_tx.send(c);
                })
                .err()
        });
        let closer = closer_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the closer comes once the socket is connected");
        closer.close();
        assert!(opening.join().unwrap().is_some());
        assert!(started.elapsed() < Duration::from_secs(10));
        server.join().unwrap();
    }

    #[test]
    fn parts_are_capped_and_the_total_is_bounded() {
        let mut reader = BufReader::new(&b"HTTP/1.1 200 OK\r\n\r\n0123456789"[..]);
        let deadline = Instant::now() + Duration::from_secs(5);
        let (status, headers) = read_head(&mut reader, deadline).unwrap();
        let mut body = BodyReader::new(reader, "GET", status, &headers, 8, deadline).unwrap();
        assert_eq!(body.next_part(4).unwrap(), Some(b"0123".to_vec()));
        assert_eq!(body.next_part(4).unwrap(), Some(b"4567".to_vec()));
        assert_eq!(body.next_part(4).err(), Some(NetError::TooLarge));
    }

    #[test]
    fn the_tls_config_builds_with_the_system_trust() {
        assert!(tls_config().is_ok());
    }
}
