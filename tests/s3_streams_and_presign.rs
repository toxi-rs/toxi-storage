//! Streaming, ranges, multipart and presigned URLs on the S3 backend,
//! against a local socket that answers with canned responses.

#![cfg(feature = "s3")]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::Client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use toxi_storage::s3::{S3Config, S3Storage};
use toxi_storage::Storage;

/// Whole requests the listener saw: head, then body.
type Seen = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

async fn read_request(socket: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 8192];
    let head_end = loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        let read = socket.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        data.extend_from_slice(&buffer[..read]);
    };
    let head = String::from_utf8_lossy(&data[..head_end]).into_owned();
    let length = head
        .lines()
        .find_map(|l| {
            let (name, value) = l.split_once(':')?;
            name.eq_ignore_ascii_case("content-length").then(|| value.trim().parse().ok())?
        })
        .unwrap_or(0usize);
    while data.len() < head_end + length {
        let read = socket.read(&mut buffer).await.ok()?;
        if read == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..read]);
    }
    Some((head, data[head_end..].to_vec()))
}

async fn canned(responses: Vec<String>) -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();

    tokio::spawn(async move {
        let mut responses = responses.into_iter();
        while let Ok((mut socket, _)) = listener.accept().await {
            let Some(request) = read_request(&mut socket).await else {
                continue;
            };
            log.lock().expect("not poisoned").push(request);
            let Some(response) = responses.next() else {
                break;
            };
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
        }
    });

    (addr, seen)
}

fn raw(status: &str, headers: &[(&str, &str)], body: &str) -> String {
    let mut response = format!("HTTP/1.1 {status}\r\n");
    for (name, value) in headers {
        response.push_str(&format!("{name}: {value}\r\n"));
    }
    response.push_str(&format!("content-length: {}\r\n", body.len()));
    response.push_str("connection: close\r\n\r\n");
    response.push_str(body);
    response
}

fn ok_etag() -> String {
    raw("200 OK", &[("etag", "\"abc\"")], "")
}

fn xml(body: &str) -> String {
    raw("200 OK", &[("content-type", "application/xml")], body)
}

fn client(addr: SocketAddr) -> Client {
    Client::from_conf(
        aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new("us-east-1"))
            .endpoint_url(format!("http://{addr}"))
            .credentials_provider(Credentials::new("key", "secret", None, None, "test"))
            .force_path_style(true)
            .build(),
    )
}

fn storage(addr: SocketAddr) -> S3Storage {
    S3Storage::from_client(client(addr), S3Config::new("bucket", "us-east-1"))
}

fn first_line(request: &(String, Vec<u8>)) -> &str {
    request.0.lines().next().unwrap_or_default()
}

fn reader(data: &[u8]) -> toxi_storage::ByteReader {
    Box::pin(std::io::Cursor::new(data.to_vec()))
}

#[tokio::test]
async fn a_small_stream_is_one_put() {
    let (addr, seen) = canned(vec![ok_etag()]).await;

    let stored = storage(addr).put_stream("a.txt", reader(b"hello")).await.expect("put");

    assert_eq!(stored.size, 5);
    assert_eq!(stored.mime_type, "text/plain");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(first_line(&seen[0]).starts_with("PUT /bucket/a.txt"), "{}", first_line(&seen[0]));
    assert!(!first_line(&seen[0]).contains("uploads"));
}

const STARTED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<InitiateMultipartUploadResult><Bucket>bucket</Bucket><Key>big.bin</Key><UploadId>up1</UploadId></InitiateMultipartUploadResult>"#;

const FINISHED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<CompleteMultipartUploadResult><Location>x</Location><Bucket>bucket</Bucket><Key>big.bin</Key><ETag>"all"</ETag></CompleteMultipartUploadResult>"#;

#[tokio::test]
async fn a_big_stream_goes_up_in_parts() {
    let (addr, seen) =
        canned(vec![xml(STARTED), ok_etag(), ok_etag(), ok_etag(), xml(FINISHED)]).await;

    let stored = storage(addr)
        .with_part_size(4)
        .put_stream("big.bin", reader(b"0123456789"))
        .await
        .expect("multipart");
    assert_eq!(stored.size, 10);

    let seen = seen.lock().unwrap();
    let lines: Vec<&str> = seen.iter().map(first_line).collect();
    assert_eq!(seen.len(), 5, "{lines:?}");
    assert!(lines[0].starts_with("POST /bucket/big.bin?uploads"), "{}", lines[0]);
    for (n, part) in [b"0123".as_slice(), b"4567", b"89"].iter().enumerate() {
        let request = &seen[n + 1];
        let line = first_line(request);
        assert!(line.starts_with("PUT /bucket/big.bin?"), "{line}");
        assert!(line.contains(&format!("partNumber={}", n + 1)), "{line}");
        assert!(line.contains("uploadId=up1"), "{line}");
        // the body may be chunk-encoded with a checksum trailer, the part is in it
        assert!(request.1.windows(part.len()).any(|w| w == *part), "part {}", n + 1);
    }
    assert!(lines[4].starts_with("POST /bucket/big.bin?"), "{}", lines[4]);
    assert!(lines[4].contains("uploadId=up1"), "{}", lines[4]);
}

#[tokio::test]
async fn a_failed_part_aborts_the_upload() {
    let denied = r#"<?xml version="1.0" encoding="UTF-8"?>
<Error><Code>AccessDenied</Code><Message>no</Message></Error>"#;
    let (addr, seen) = canned(vec![
        xml(STARTED),
        raw("403 Forbidden", &[("content-type", "application/xml")], denied),
        raw("204 No Content", &[], ""),
    ])
    .await;

    let result = storage(addr).with_part_size(4).put_stream("big.bin", reader(b"01234567")).await;
    assert!(result.is_err());

    let seen = seen.lock().unwrap();
    let last = first_line(seen.last().unwrap());
    assert!(last.starts_with("DELETE /bucket/big.bin?"), "{last}");
    assert!(last.contains("uploadId=up1"), "{last}");
}

#[tokio::test]
async fn get_stream_reads_the_body() {
    let (addr, _) = canned(vec![raw("200 OK", &[("content-type", "text/plain")], "streamed body")]).await;

    let mut stream = storage(addr).get_stream("a.txt").await.expect("stream");
    let mut text = String::new();
    stream.read_to_string(&mut text).await.expect("read");
    assert_eq!(text, "streamed body");
}

#[tokio::test]
async fn get_range_asks_for_just_those_bytes() {
    let (addr, seen) = canned(vec![raw("206 Partial Content", &[("content-range", "bytes 2-4/10")], "234")]).await;

    let part = storage(addr).get_range("a.bin", 2..5).await.expect("range");
    assert_eq!(&part[..], b"234");
    let head = seen.lock().unwrap()[0].0.to_ascii_lowercase();
    assert!(head.contains("range: bytes=2-4"), "{head}");
}

#[tokio::test]
async fn a_range_past_the_end_is_empty() {
    let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<Error><Code>InvalidRange</Code><Message>The requested range is not satisfiable</Message></Error>"#;
    let (addr, _) = canned(vec![raw("416 Requested Range Not Satisfiable", &[("content-type", "application/xml")], body)]).await;

    assert!(storage(addr).get_range("a.bin", 100..200).await.expect("empty").is_empty());
}

#[tokio::test]
async fn presigned_urls_are_signed_and_expire() {
    // presigning is local, nothing is sent
    let storage = storage("127.0.0.1:9".parse().unwrap());

    let get = storage.presigned_get("avatars/1.png", Duration::from_secs(600)).await.expect("get url");
    assert!(get.contains("/bucket/avatars/1.png?"), "{get}");
    assert!(get.contains("X-Amz-Signature="), "{get}");
    assert!(get.contains("X-Amz-Expires=600"), "{get}");

    let put = storage.presigned_put("avatars/1.png", Duration::from_secs(60)).await.expect("put url");
    assert!(put.contains("X-Amz-Signature="), "{put}");
    assert_ne!(get, put);

    assert!(storage.presigned_get("a", Duration::from_secs(8 * 24 * 3600)).await.is_err());
    assert!(storage.presigned_put("../a", Duration::from_secs(60)).await.is_err());
}
