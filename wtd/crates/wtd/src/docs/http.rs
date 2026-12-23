//! The little HTTP/1.1 the docs site needs: loopback only, one request per connection, and hard limits
//! on size and time. Handlers are plain functions run on the blocking pool.

use std::fs::File;
use std::io::{self, Read};
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::timeout;

pub const MAX_BODY: usize = 64 << 10;
const MAX_HEAD: usize = 16 << 10;
const MAX_CONNECTIONS: usize = 64;
/// The whole request must arrive within this.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Each chunk of the response must be accepted within this.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const CHUNK: usize = 256 << 10;

#[derive(Debug, Default)]
pub struct Request {
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn count(&self, name: &str) -> usize {
        self.headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name)).count()
    }
}

pub enum Body {
    Bytes(Vec<u8>),
    File(File, u64),
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Body,
}

impl Response {
    pub fn new(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Response {
        Response { status, headers: vec![("Content-Type", content_type.into())], body: Body::Bytes(body.into()) }
    }

    pub fn text(status: u16, msg: &str) -> Response {
        Response::new(status, "text/plain; charset=utf-8", format!("{msg}\n"))
    }

    pub fn with(mut self, name: &'static str, value: impl Into<String>) -> Response {
        self.headers.push((name, value.into()));
        self
    }
}

pub type Handler = Arc<dyn Fn(&Request) -> Response + Send + Sync>;

/// Listen on 127.0.0.1 at `first`, or the next free one of `tries` ports.
pub async fn bind(first: u16, tries: u16) -> io::Result<TcpListener> {
    let mut last = io::Error::from(io::ErrorKind::AddrInUse);
    for port in first..=first.saturating_add(tries.saturating_sub(1)) {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
            Ok(l) => return Ok(l),
            Err(e) => last = e,
        }
    }
    Err(last)
}

pub async fn serve(listener: TcpListener, handler: Handler) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let Ok(slot) = slots.clone().acquire_owned().await else { return };
        match listener.accept().await {
            Ok((stream, _)) => {
                let handler = handler.clone();
                tokio::spawn(async move {
                    let _ = connection(stream, handler).await;
                    drop(slot);
                });
            }
            // out of file handles, or the client left already
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

async fn connection(mut s: TcpStream, handler: Handler) -> io::Result<()> {
    let (response, head_only) = match timeout(READ_TIMEOUT, read_request(&mut s)).await {
        Err(_) => return Ok(()),
        Ok(Err(e)) => return Err(e),
        Ok(Ok(None)) => return Ok(()),
        Ok(Ok(Some(Err((status, msg))))) => (Response::text(status, msg), false),
        Ok(Ok(Some(Ok(req)))) => {
            let head_only = req.method == "HEAD";
            let r = tokio::task::spawn_blocking(move || handler(&req)).await.unwrap_or_else(|_| Response::text(500, "internal error"));
            (r, head_only)
        }
    };
    write_response(&mut s, response, head_only).await?;
    s.shutdown().await?;
    // take what the client is still sending: closing on unread data would reset the connection and
    // could lose the response
    let _ = timeout(Duration::from_secs(2), async {
        let (mut buf, mut left) = ([0u8; 8192], 1usize << 20);
        while let Ok(n) = s.read(&mut buf).await {
            if n == 0 || n > left {
                break;
            }
            left -= n;
        }
    })
    .await;
    Ok(())
}

type Refusal = (u16, &'static str);

/// `None` when the client closed without a full request head.
async fn read_request(s: &mut TcpStream) -> io::Result<Option<Result<Request, Refusal>>> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return Ok(Some(Err((431, "request head too large"))));
        }
        match s.read(&mut chunk).await? {
            0 => return Ok(None),
            n => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let mut req = match parse_head(&buf[..end]) {
        Ok(r) => r,
        Err(e) => return Ok(Some(Err(e))),
    };
    let len = match body_len(&req) {
        Ok(n) => n,
        Err(e) => return Ok(Some(Err(e))),
    };
    let mut body = buf.split_off(end + 4);
    if body.len() < len && req.header("Expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
        s.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
    }
    while body.len() < len {
        match s.read(&mut chunk).await? {
            0 => return Ok(None),
            n => body.extend_from_slice(&chunk[..n]),
        }
    }
    body.truncate(len);
    req.body = body;
    Ok(Some(Ok(req)))
}

fn parse_head(head: &[u8]) -> Result<Request, Refusal> {
    const BAD: Refusal = (400, "bad request");
    // header bytes outside UTF-8 are Latin-1, which is what browsers send
    let text = std::str::from_utf8(head).map(String::from).unwrap_or_else(|_| head.iter().map(|b| *b as char).collect());
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let (Some(method), Some(target), Some(version), None) = (first.next(), first.next(), first.next(), first.next()) else { return Err(BAD) };
    if !version.starts_with("HTTP/1.") || !target.starts_with('/') || method.is_empty() || !method.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(BAD);
    }
    let mut headers = vec![];
    for l in lines {
        let (name, value) = l.split_once(':').ok_or(BAD)?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.!#$%&'*+^`|~".contains(&b)) || value.contains(['\r', '\n', '\0']) {
            return Err(BAD);
        }
        headers.push((name.to_string(), value.trim().to_string()));
    }
    Ok(Request { method: method.into(), target: target.into(), headers, body: vec![] })
}

fn body_len(r: &Request) -> Result<usize, Refusal> {
    if r.header("Transfer-Encoding").is_some() {
        return Err((411, "send a Content-Length"));
    }
    if r.count("Content-Length") > 1 {
        return Err((400, "bad request"));
    }
    let Some(v) = r.header("Content-Length") else { return Ok(0) };
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
        return Err((400, "bad request"));
    }
    v.parse::<usize>().ok().filter(|n| *n <= MAX_BODY).ok_or((413, "body too large"))
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        302 => "Found",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    }
}

async fn write_response(s: &mut TcpStream, r: Response, head_only: bool) -> io::Result<()> {
    let len = match &r.body {
        Body::Bytes(b) => b.len() as u64,
        Body::File(_, n) => *n,
    };
    let mut head = format!("HTTP/1.1 {} {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nCross-Origin-Resource-Policy: same-origin\r\nReferrer-Policy: same-origin\r\n", r.status, reason(r.status));
    if r.status != 204 {
        head += &format!("Content-Length: {len}\r\n");
    }
    for (k, v) in &r.headers {
        head += &format!("{k}: {v}\r\n");
    }
    head += "\r\n";
    send(s, head.as_bytes()).await?;
    if head_only || r.status == 204 {
        return Ok(());
    }
    match r.body {
        Body::Bytes(b) => {
            for c in b.chunks(CHUNK) {
                send(s, c).await?;
            }
        }
        Body::File(f, len) => {
            let mut f = f.take(len);
            loop {
                let (back, chunk) = tokio::task::spawn_blocking(move || {
                    let mut chunk = Vec::with_capacity(CHUNK);
                    let r = f.by_ref().take(CHUNK as u64).read_to_end(&mut chunk);
                    (f, r.map(|_| chunk))
                })
                .await
                .map_err(io::Error::other)?;
                let chunk = chunk?;
                if chunk.is_empty() {
                    break;
                }
                send(s, &chunk).await?;
                f = back;
            }
        }
    }
    Ok(())
}

async fn send(s: &mut TcpStream, b: &[u8]) -> io::Result<()> {
    timeout(WRITE_TIMEOUT, s.write_all(b)).await.map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_request_head() {
        let r = parse_head(b"PATCH /a/_api/x/1?q HTTP/1.1\r\nHost: localhost:1\r\nX-Docsite-User: Jos\xe9").unwrap();
        assert_eq!((r.method.as_str(), r.target.as_str()), ("PATCH", "/a/_api/x/1?q"));
        assert_eq!(r.header("host"), Some("localhost:1"));
        assert_eq!(r.header("x-docsite-user"), Some("José"));
        for bad in ["GET / HTTP/2", "GET  / HTTP/1.1", "GET http://x/ HTTP/1.1", "get / HTTP/1.1", "GET / HTTP/1.1\r\nHost : x", "GET / HTTP/1.1\r\n folded", "GET /", ""] {
            assert_eq!(parse_head(bad.as_bytes()).unwrap_err().0, 400, "{bad:?}");
        }
    }

    #[test]
    fn limits_the_body() {
        let len = |h: &str| body_len(&parse_head(format!("PATCH / HTTP/1.1\r\n{h}").as_bytes()).unwrap());
        assert_eq!(len("Content-Length: 12"), Ok(12));
        assert_eq!(len("Host: x"), Ok(0));
        assert_eq!(len("Content-Length: 65537").unwrap_err().0, 413);
        assert_eq!(len("Content-Length: 99999999999999999999999").unwrap_err().0, 413);
        assert_eq!(len("Content-Length: +1").unwrap_err().0, 400);
        assert_eq!(len("Content-Length: 1\r\nContent-Length: 2").unwrap_err().0, 400);
        assert_eq!(len("Transfer-Encoding: chunked").unwrap_err().0, 411);
    }

    #[test]
    fn answers_over_a_socket_and_moves_past_a_taken_port() {
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap().block_on(async {
            let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let port = taken.local_addr().unwrap().port();
            assert!(bind(port, 1).await.is_err());
            let l = bind(port, 200).await.unwrap();
            let addr = l.local_addr().unwrap();
            assert!(addr.ip().is_loopback() && addr.port() > port);
            tokio::spawn(serve(l, Arc::new(|r: &Request| Response::text(200, &format!("{} {}", r.method, r.body.len())))));

            let ask = |raw: Vec<u8>| async move {
                let mut s = TcpStream::connect(addr).await.unwrap();
                s.write_all(&raw).await.unwrap();
                let mut out = String::new();
                s.read_to_string(&mut out).await.unwrap();
                out
            };
            let ok = ask(b"PATCH / HTTP/1.1\r\nContent-Length: 3\r\n\r\nabc".to_vec()).await;
            assert!(ok.starts_with("HTTP/1.1 200 OK\r\n") && ok.ends_with("\r\n\r\nPATCH 3\n"), "{ok}");
            assert!(ask(b"HEAD / HTTP/1.1\r\n\r\n".to_vec()).await.ends_with("\r\n\r\n"));
            let mut big = b"PATCH / HTTP/1.1\r\nContent-Length: 200000\r\n\r\n".to_vec();
            big.resize(big.len() + 200_000, b'x');
            assert!(ask(big).await.starts_with("HTTP/1.1 413 "));
            assert!(ask([b"GET / HTTP/1.1\r\nA: ".to_vec(), vec![b'a'; 20_000]].concat()).await.starts_with("HTTP/1.1 431 "));
        });
    }
}
