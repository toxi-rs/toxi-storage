//! S3 copy, rename and list_recursive against canned responses.

#![cfg(feature = "s3")]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::Client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use toxi_storage::s3::{S3Config, S3Storage};
use toxi_storage::{Storage, StorageError};

type Seen = Arc<Mutex<Vec<String>>>;

/// Answer each request with the next canned response, logging the whole
/// request head.
async fn canned(responses: Vec<String>) -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        let mut responses = responses.into_iter();
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buffer = vec![0u8; 16 * 1024];
            let read = socket.read(&mut buffer).await.unwrap_or(0);
            if read == 0 {
                continue;
            }
            log.lock().unwrap().push(String::from_utf8_lossy(&buffer[..read]).into_owned());
            let Some(response) = responses.next() else { break };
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
    response.push_str(&format!("content-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()));
    response
}

fn head_ok(size: u64) -> String {
    let mut response = format!("HTTP/1.1 200 OK\r\ncontent-length: {size}\r\ncontent-type: text/plain\r\n");
    response.push_str("connection: close\r\n\r\n");
    response
}

fn copied() -> String {
    raw(
        "200 OK",
        &[("content-type", "application/xml")],
        r#"<?xml version="1.0" encoding="UTF-8"?>
<CopyObjectResult><ETag>"abc"</ETag><LastModified>2026-01-01T00:00:00.000Z</LastModified></CopyObjectResult>"#,
    )
}

fn storage(addr: SocketAddr) -> S3Storage {
    let client = Client::from_conf(
        aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new("us-east-1"))
            .endpoint_url(format!("http://{addr}"))
            .credentials_provider(Credentials::new("key", "secret", None, None, "test"))
            .force_path_style(true)
            .build(),
    );
    S3Storage::from_client(client, S3Config::new("bucket", "us-east-1"))
}

fn first_line(request: &str) -> &str {
    request.lines().next().unwrap_or_default()
}

#[tokio::test]
async fn copy_is_a_server_side_copy() {
    let (addr, seen) = canned(vec![head_ok(12), copied()]).await;
    let stored = storage(addr).copy("docs/a b.txt", "backup/a.txt").await.expect("copied");
    assert_eq!(stored.path, "backup/a.txt");
    assert_eq!(stored.size, 12);

    let seen = seen.lock().unwrap();
    assert!(first_line(&seen[0]).starts_with("HEAD /bucket/docs/a%20b.txt"), "{}", seen[0]);
    assert!(first_line(&seen[1]).starts_with("PUT /bucket/backup/a.txt"), "{}", seen[1]);
    let source = seen[1]
        .lines()
        .find(|l| l.to_ascii_lowercase().starts_with("x-amz-copy-source:"))
        .expect("copy source header");
    assert!(source.ends_with("bucket/docs/a%20b.txt"), "{source}");
}

#[tokio::test]
async fn rename_copies_then_deletes() {
    let (addr, seen) = canned(vec![head_ok(3), copied(), raw("204 No Content", &[], "")]).await;
    let stored = storage(addr).rename("a.txt", "b.txt").await.expect("renamed");
    assert_eq!(stored.path, "b.txt");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert!(first_line(&seen[2]).starts_with("DELETE /bucket/a.txt"), "{}", seen[2]);
}

#[tokio::test]
async fn copy_of_a_missing_object_is_not_found() {
    let (addr, seen) = canned(vec![raw("404 Not Found", &[], "")]).await;
    let error = storage(addr).copy("gone.txt", "b.txt").await.unwrap_err();
    assert!(matches!(error, StorageError::NotFound(_)), "{error}");
    assert_eq!(seen.lock().unwrap().len(), 1, "nothing copied");
}

#[tokio::test]
async fn list_recursive_is_a_directory_prefix() {
    let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
<Name>bucket</Name><KeyCount>2</KeyCount><MaxKeys>1000</MaxKeys><IsTruncated>false</IsTruncated>
<Contents><Key>docs/x/b.txt</Key><Size>1</Size></Contents>
<Contents><Key>docs/a.txt</Key><Size>1</Size></Contents>
</ListBucketResult>"#;
    let (addr, seen) = canned(vec![raw("200 OK", &[("content-type", "application/xml")], body)]).await;
    let listed = storage(addr).list_recursive("docs").await.expect("listed");
    assert_eq!(listed, vec!["docs/a.txt", "docs/x/b.txt"]);
    let seen = seen.lock().unwrap();
    assert!(first_line(&seen[0]).contains("prefix=docs%2F"), "{}", seen[0]);
}
