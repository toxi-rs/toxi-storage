//! `put_stream` on S3: one `PutObject` for a small stream, a multipart
//! upload once it outgrows one part.

use super::S3Storage;
use crate::{validate_storage_path, ByteReader, Result, Storage, StorageError, StoredFile};
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart};
use bytes::Bytes;
use tokio::io::AsyncReadExt;

/// Up to `size` bytes, fewer only at the end of the stream.
async fn read_part(reader: &mut ByteReader, size: usize) -> Result<Bytes> {
    let mut buffer = Vec::with_capacity(size);
    reader.take(size as u64).read_to_end(&mut buffer).await?;
    Ok(Bytes::from(buffer))
}

pub(super) async fn put_stream(
    s3: &S3Storage,
    path: &str,
    mut reader: ByteReader,
) -> Result<StoredFile> {
    validate_storage_path(path)?;
    let part_size = s3.part_size;

    let first = read_part(&mut reader, part_size).await?;
    if first.len() < part_size {
        // the whole thing fit in one part, no need for the multipart dance
        return s3.put(path, first).await;
    }

    let content_type = mime_guess::from_path(path).first_or_octet_stream().to_string();
    let created = s3
        .client
        .create_multipart_upload()
        .bucket(&s3.config.bucket)
        .key(path)
        .content_type(&content_type)
        .send()
        .await
        .map_err(|e| StorageError::S3(format!("multipart start failed: {e}")))?;
    let upload_id = created
        .upload_id()
        .ok_or_else(|| StorageError::S3("multipart start returned no upload id".into()))?
        .to_string();

    match upload_parts(s3, path, &upload_id, first, reader).await {
        Ok(size) => Ok(StoredFile {
            path: path.to_string(),
            size,
            mime_type: content_type,
            url: s3.public_url(path),
        }),
        Err(e) => {
            // left alone, the parts sit in the bucket and are billed
            let _ = s3
                .client
                .abort_multipart_upload()
                .bucket(&s3.config.bucket)
                .key(path)
                .upload_id(&upload_id)
                .send()
                .await;
            Err(e)
        }
    }
}

async fn upload_parts(
    s3: &S3Storage,
    path: &str,
    upload_id: &str,
    first: Bytes,
    mut reader: ByteReader,
) -> Result<u64> {
    let mut parts = Vec::new();
    let mut size = 0u64;
    let mut chunk = first;
    let mut number = 1;

    loop {
        let len = chunk.len();
        size += len as u64;
        let uploaded = s3
            .client
            .upload_part()
            .bucket(&s3.config.bucket)
            .key(path)
            .upload_id(upload_id)
            .part_number(number)
            .body(ByteStream::from(chunk))
            .send()
            .await
            .map_err(|e| StorageError::S3(format!("part {number} failed: {e}")))?;
        parts.push(
            CompletedPart::builder()
                .part_number(number)
                .set_e_tag(uploaded.e_tag().map(str::to_string))
                .build(),
        );

        if len < s3.part_size {
            break;
        }
        chunk = read_part(&mut reader, s3.part_size).await?;
        if chunk.is_empty() {
            break;
        }
        number += 1;
    }

    s3.client
        .complete_multipart_upload()
        .bucket(&s3.config.bucket)
        .key(path)
        .upload_id(upload_id)
        .multipart_upload(CompletedMultipartUpload::builder().set_parts(Some(parts)).build())
        .send()
        .await
        .map_err(|e| StorageError::S3(format!("multipart finish failed: {e}")))?;
    Ok(size)
}
