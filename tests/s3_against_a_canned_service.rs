//! The S3 backend against a socket that answers with canned responses.
//!
//! No AWS account, no credentials and no network: the client is pointed at
//! a listener on localhost that replies with the XML the service would.

#![cfg(feature = "s3")]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::Client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use toxi_storage::s3::{S3Config, S3Storage};
use toxi_storage::{Storage, StorageError};

/// The request lines a test's listener saw, in order.
type Seen = Arc<Mutex<Vec<String>>>;

/// Answer each request with the next canned response, then hang up.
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

            let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
            log.lock()
                .expect("not poisoned")
                .push(request.lines().next().unwrap_or_default().to_string());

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
    response.push_str("connection: close\r\n\r\n");
    response.push_str(body);
    response
}

fn listing(keys: &[String], next: Option<&str>) -> String {
    let contents: String = keys
        .iter()
        .map(|key| format!("<Contents><Key>{key}</Key><Size>1</Size></Contents>"))
        .collect();
    let truncated = next.is_some();
    let token = next
        .map(|t| format!("<NextContinuationToken>{t}</NextContinuationToken>"))
        .unwrap_or_default();

    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
<Name>bucket</Name><KeyCount>{}</KeyCount><MaxKeys>1000</MaxKeys>
<IsTruncated>{truncated}</IsTruncated>{token}{contents}
</ListBucketResult>"#,
        keys.len()
    );

    let length = body.len().to_string();
    raw(
        "200 OK",
        &[("content-type", "application/xml"), ("content-length", &length)],
        &body,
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

fn keys(range: std::ops::Range<usize>) -> Vec<String> {
    range.map(|n| format!("avatars/{n}.png")).collect()
}

#[tokio::test]
async fn list_returns_everything_past_the_first_page() {
    let first = keys(0..1000);
    let second = keys(1000..1001);
    let (addr, seen) = canned(vec![
        listing(&first, Some("page-two")),
        listing(&second, None),
    ])
    .await;

    let listed = storage(addr).list("avatars").await.expect("listed");

    assert_eq!(listed.len(), 1001, "a 1000 key page is not the whole prefix");
    assert_eq!(listed[0], "avatars/0.png");
    assert_eq!(listed[1000], "avatars/1000.png");

    let seen = seen.lock().expect("not poisoned");
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert!(!seen[0].contains("continuation-token"), "{}", seen[0]);
    assert!(seen[1].contains("continuation-token=page-two"), "{}", seen[1]);
}

#[tokio::test]
async fn list_follows_the_token_for_as_many_pages_as_it_takes() {
    let (addr, seen) = canned(vec![
        listing(&keys(0..2), Some("two")),
        listing(&keys(2..4), Some("three")),
        listing(&keys(4..5), None),
    ])
    .await;

    let listed = storage(addr).list("avatars").await.expect("listed");

    assert_eq!(listed, keys(0..5));
    assert_eq!(seen.lock().expect("not poisoned").len(), 3);
}

#[tokio::test]
async fn one_page_still_costs_one_request() {
    let (addr, seen) = canned(vec![listing(&keys(0..2), None)]).await;

    let listed = storage(addr).list("avatars").await.expect("listed");

    assert_eq!(listed, keys(0..2));
    assert_eq!(seen.lock().expect("not poisoned").len(), 1);
}

#[tokio::test]
async fn an_empty_prefix_is_an_empty_vec() {
    let (addr, _) = canned(vec![listing(&[], None)]).await;

    assert!(storage(addr).list("nothing").await.expect("listed").is_empty());
}

#[tokio::test]
async fn exists_is_false_for_a_404_rather_than_an_error() {
    let (addr, _) = canned(vec![raw("404 Not Found", &[("content-length", "0")], "")]).await;

    assert!(!storage(addr).exists("gone.png").await.expect("checked"));
}

#[tokio::test]
async fn get_reports_a_missing_object_as_not_found() {
    let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<Error><Code>NoSuchKey</Code><Message>The specified key does not exist.</Message></Error>"#;
    let length = body.len().to_string();
    let (addr, _) = canned(vec![raw(
        "404 Not Found",
        &[("content-type", "application/xml"), ("content-length", &length)],
        body,
    )])
    .await;

    let error = storage(addr).get("gone.png").await.unwrap_err();
    assert!(
        matches!(error, StorageError::NotFound(ref path) if path == "gone.png"),
        "{error}"
    );
}

#[tokio::test]
async fn metadata_carries_a_timestamp_in_both_fields() {
    let (addr, _) = canned(vec![raw(
        "200 OK",
        &[
            ("content-length", "16"),
            ("content-type", "image/png"),
            ("last-modified", "Wed, 21 Oct 2015 07:28:00 GMT"),
        ],
        "",
    )])
    .await;

    let metadata = storage(addr).metadata("avatars/1.png").await.expect("metadata");

    assert_eq!(metadata.size, 16);
    assert_eq!(metadata.mime_type, "image/png");
    assert_eq!(metadata.modified_at, Some(1_445_412_480));
    assert_eq!(metadata.created_at, metadata.modified_at);
}

#[tokio::test]
async fn metadata_reports_a_missing_object_as_not_found() {
    let (addr, _) = canned(vec![raw("404 Not Found", &[("content-length", "0")], "")]).await;

    let error = storage(addr).metadata("gone.png").await.unwrap_err();
    assert!(matches!(error, StorageError::NotFound(_)), "{error}");
}
