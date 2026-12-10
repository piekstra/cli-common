//! `BlockingTransport` sends a byte body as given and honours a request's
//! own timeout, against a one-shot server on 127.0.0.1.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::{Duration, Instant};

use pk_cli_core::block_on;
use pk_cli_core::transport::{HttpRequest, Transport};
use pk_cli_http::BlockingTransport;

/// Accept one connection, read the request head and `Content-Length` bytes
/// of body, answer `status`, and hand back the head and the body.
fn one_exchange(status: &'static str) -> (String, thread::JoinHandle<(String, Vec<u8>)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut seen = Vec::new();
        let mut buf = [0u8; 4096];
        let head_end = loop {
            let n = conn.read(&mut buf).unwrap();
            assert!(n > 0, "the connection closed before the head ended");
            seen.extend_from_slice(&buf[..n]);
            if let Some(i) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
        };
        let head = String::from_utf8_lossy(&seen[..head_end]).to_string();
        let len: usize = head
            .lines()
            .find_map(|l| {
                let (name, value) = l.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().unwrap())
            })
            .unwrap_or(0);
        let mut body = seen[head_end..].to_vec();
        while body.len() < len {
            let n = conn.read(&mut buf).unwrap();
            body.extend_from_slice(&buf[..n]);
        }
        let answer = format!(
            "HTTP/1.1 {status}\r\nRange: bytes=0-{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            len.saturating_sub(1)
        );
        conn.write_all(answer.as_bytes()).unwrap();
        (head, body)
    });
    (base, server)
}

#[test]
fn a_byte_body_arrives_unchanged() {
    // Not UTF-8: a text body could not carry it.
    let piece: Vec<u8> = (0..=255u8).cycle().take(300_000).collect();
    let (base, server) = one_exchange("308 Resume Incomplete");
    let t = BlockingTransport::new().unwrap();
    let resp = block_on(
        t.send(
            HttpRequest::new("PUT", format!("{base}/upload?upload_id=u1"))
                .header("Content-Range", "bytes 0-299999/600000")
                .bytes(piece.clone())
                .timeout(Duration::from_secs(30)),
        ),
    )
    .unwrap();
    // A 308 is the upload protocol's answer, not a redirect to follow.
    assert_eq!(resp.status, 308);
    assert_eq!(resp.header_value("range"), Some("bytes=0-299999"));
    let (head, body) = server.join().unwrap();
    assert!(
        head.starts_with("PUT /upload?upload_id=u1 HTTP/1.1\r\n"),
        "{head}"
    );
    assert!(
        head.to_ascii_lowercase().contains("content-length: 300000"),
        "{head}"
    );
    assert_eq!(body, piece);
}

#[test]
fn a_request_timeout_replaces_the_transports_own() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    // Accept and never answer.
    let held = thread::spawn(move || {
        let conn = listener.accept().unwrap();
        thread::sleep(Duration::from_secs(2));
        drop(conn);
    });
    let t = BlockingTransport::new().unwrap();
    let started = Instant::now();
    let e = block_on(
        t.send(
            HttpRequest::new("PUT", format!("{base}/slow"))
                .bytes(vec![1u8; 16])
                .timeout(Duration::from_millis(300)),
        ),
    )
    .unwrap_err();
    assert!(
        started.elapsed() < Duration::from_millis(1800),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(e.exit_code(), 5, "{e}");
    held.join().unwrap();
}

#[test]
fn a_request_with_both_bodies_is_refused_before_it_leaves() {
    // Nothing listens on the port: a request that left would fail as exit 5.
    let mut both = HttpRequest::new("PUT", "http://127.0.0.1:9/up").body("text");
    both.bytes = Some(vec![1, 2, 3]);
    let e = block_on(BlockingTransport::new().unwrap().send(both)).unwrap_err();
    assert_eq!(
        (e.exit_code(), e.reason()),
        (1, Some(pk_cli_core::transport::UNSENDABLE_BODY))
    );
}
