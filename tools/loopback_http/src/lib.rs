//! A server on the loopback address for a test of an HTTP client. It runs
//! on a thread of its own, reads one request on each connection, framed on
//! `Content-Length`, answers it as told, and keeps every request it read
//! until it is stopped.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// What the server does with a request once it has read it.
#[derive(Clone)]
pub enum Behavior {
    /// `200 OK`, `application/json`, this body.
    Ok(&'static str),
    /// This status, with a plain-text body.
    Status(u16, &'static str),
    /// `200 OK` with this content type and body, framed by its
    /// `Content-Length`.
    Sized(&'static str, Vec<u8>),
    /// `200 OK` with this content type and body, sent as one chunk with no
    /// `Content-Length`.
    Chunked(&'static str, Vec<u8>),
    /// These bytes, verbatim, whatever the client makes of them.
    Raw(Vec<u8>),
    /// No answer: the connection is held until the client drops it.
    Stall,
}

/// A server bound on `127.0.0.1` at a port the system chose, answering
/// every connection by one [`Behavior`]. Dropped, it stops taking
/// connections.
pub struct Server {
    url: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Vec<Vec<u8>>>>,
}

impl Server {
    /// The server started, answering by `behavior`.
    pub fn start(behavior: Behavior) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the loopback address");
        listener
            .set_nonblocking(true)
            .expect("a listener that does not block");
        let url = format!(
            "http://{}",
            listener.local_addr().expect("the bound address")
        );
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            let mut requests = Vec::new();
            while !stopped.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_nonblocking(false)
                            .expect("a connection that blocks");
                        requests.push(read_request(&mut stream));
                        answer(&mut stream, &behavior);
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(e) => panic!("accept: {e}"),
                }
            }
            requests
        });
        Server {
            url,
            stop,
            thread: Some(thread),
        }
    }

    /// The server's base URL, `http://127.0.0.1:<port>`.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Stops taking connections, and every request read, in the order its
    /// connection was taken.
    pub fn requests(mut self) -> Vec<Vec<u8>> {
        self.stop.store(true, Ordering::Release);
        self.thread
            .take()
            .expect("a server is stopped once")
            .join()
            .expect("the server's thread")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn answer(stream: &mut TcpStream, behavior: &Behavior) {
    match behavior {
        Behavior::Ok(body) => {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).expect("write the head");
            stream.write_all(body.as_bytes()).expect("write the body");
        }
        Behavior::Status(code, body) => {
            let reply = format!(
                "HTTP/1.1 {code} Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).expect("write the reply");
        }
        Behavior::Sized(content_type, body) => {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).expect("write the head");
            stream.write_all(body).expect("write the body");
        }
        Behavior::Chunked(content_type, body) => {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\n\
                 Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).expect("write the head");
            stream.write_all(body).expect("write the chunk");
            stream
                .write_all(b"\r\n0\r\n\r\n")
                .expect("write the last chunk");
        }
        Behavior::Raw(bytes) => {
            // A client that stops at its cap closes the connection part-way,
            // so the write may fail; that is the client's doing.
            let _ = stream.write_all(bytes);
        }
        Behavior::Stall => {
            let mut sink = [0u8; 64];
            while matches!(stream.read(&mut sink), Ok(n) if n > 0) {}
        }
    }
    let _ = stream.flush();
}

/// One request: its head and as much body as its `Content-Length` names.
fn read_request(stream: &mut TcpStream) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream.read(&mut chunk).expect("read the request");
        if n == 0 {
            return buf;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let wanted = end + 4 + content_length(&buf[..end]);
            while buf.len() < wanted {
                let n = stream.read(&mut chunk).expect("read the body");
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            return buf;
        }
    }
}

fn content_length(head: &[u8]) -> usize {
    String::from_utf8_lossy(head)
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse().expect("a length"))
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(url: &str, body: &str) -> Vec<u8> {
        let address = url.strip_prefix("http://").expect("an http URL");
        let mut stream = TcpStream::connect(address).expect("connect");
        write!(
            stream,
            "POST /p HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .expect("write the request");
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).expect("read the reply");
        reply
    }

    #[test]
    fn each_request_is_read_whole_answered_and_kept() {
        let server = Server::start(Behavior::Ok(r#"{"ok":true}"#));
        let url = server.url().to_owned();
        let first = post(&url, "one");
        let second = post(&url, "second body");
        let requests = server.requests();

        for reply in [&first, &second] {
            let reply = String::from_utf8_lossy(reply);
            assert!(reply.starts_with("HTTP/1.1 200 OK\r\n"), "{reply}");
            assert!(reply.ends_with(r#"{"ok":true}"#), "{reply}");
        }
        assert_eq!(requests.len(), 2);
        assert!(requests[0].starts_with(b"POST /p "));
        assert!(requests[0].ends_with(b"\r\n\r\none"));
        assert!(requests[1].ends_with(b"\r\n\r\nsecond body"));
    }

    #[test]
    fn a_status_is_answered_with_its_body() {
        let server = Server::start(Behavior::Status(404, "nope"));
        let reply = post(server.url(), "");
        assert_eq!(
            String::from_utf8_lossy(&reply),
            "HTTP/1.1 404 Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope"
        );
    }

    #[test]
    fn a_body_is_framed_by_its_length_or_as_one_chunk() {
        let server = Server::start(Behavior::Sized("audio/wav", b"RIFF".to_vec()));
        assert_eq!(
            String::from_utf8_lossy(&post(server.url(), "")),
            "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\n\
             Content-Length: 4\r\nConnection: close\r\n\r\nRIFF"
        );
        let server = Server::start(Behavior::Chunked("audio/wav", vec![b'x'; 26]));
        assert_eq!(
            String::from_utf8_lossy(&post(server.url(), "")),
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\n\
                 Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n\
                 1a\r\n{}\r\n0\r\n\r\n",
                "x".repeat(26)
            )
        );
    }

    #[test]
    fn a_server_that_took_nothing_stops_with_nothing() {
        assert!(Server::start(Behavior::Stall).requests().is_empty());
    }
}
