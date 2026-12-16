//! Content-addressed storage for `.crate` files.
//!
//! Blobs live at `{root}/blobs/{aa}/{bb}/{sha256}`. Uploads stream into
//! `{root}/tmp/<random>`, are hashed on the way, fsynced and then renamed into
//! place. A blob is never deleted except by an explicit admin action.

use std::{
    fmt::Debug,
    io,
    path::{Path, PathBuf},
};

use anyhow::Result;
use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::{BoxStream, StreamExt};
use rand::distr::{Alphanumeric, SampleString};
use sha2::{Digest, Sha256};
use sqlx::PgExecutor;
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

const TMP_NAME_LEN: usize = 32;

/// Result of storing one blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobPut {
    /// Lowercase hex SHA-256 of the content.
    pub sha256: String,
    /// Number of bytes stored.
    pub size: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum BlobError {
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("blob I/O failed: {0}")]
    Io(#[from] io::Error),
}

/// Storage backend for blobs. Object-safe so it can be held as `Arc<dyn BlobStore>`.
#[async_trait]
pub trait BlobStore: Send + Sync + Debug {
    /// Store the content of `stream`, returning its digest and size.
    ///
    /// When `expected_sha256` is given and does not match the content, nothing
    /// is kept and `BlobError::ChecksumMismatch` is returned.
    async fn put_stream(
        &self,
        stream: BoxStream<'static, io::Result<Bytes>>,
        expected_sha256: Option<&str>,
    ) -> Result<BlobPut, BlobError>;

    /// Open a stored blob. Returns its size and a stream of its content, or
    /// `None` when there is no such blob or the digest is malformed.
    async fn open(
        &self,
        sha256: &str,
    ) -> Result<Option<(u64, BoxStream<'static, io::Result<Bytes>>)>>;

    /// Whether a blob with this digest is stored.
    async fn exists(&self, sha256: &str) -> bool;
}

/// Blob store on the local filesystem, rooted at a directory.
#[derive(Debug, Clone)]
pub struct FsBlobStore {
    root: PathBuf,
}

impl FsBlobStore {
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Final location of a digest, or `None` if the digest is not 64 lowercase
    /// hex characters. The check keeps caller-supplied digests out of paths.
    fn path_for(&self, sha256: &str) -> Option<PathBuf> {
        if !is_sha256_hex(sha256) {
            return None;
        }
        Some(
            self.root
                .join("blobs")
                .join(&sha256[0..2])
                .join(&sha256[2..4])
                .join(sha256),
        )
    }
}

fn is_sha256_hex(candidate: &str) -> bool {
    candidate.len() == 64
        && candidate
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Write `stream` to `tmp`, returning the hex digest and byte count. The file
/// is closed and synced before this returns.
async fn write_hashed(
    tmp: &Path,
    mut stream: BoxStream<'static, io::Result<Bytes>>,
) -> Result<(String, u64), BlobError> {
    let mut file = tokio::fs::File::create_new(tmp).await?;
    let mut hasher = Sha256::new();
    let mut size: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let bytes = chunk?;
        hasher.update(&bytes);
        size += u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        file.write_all(&bytes).await?;
    }
    file.sync_all().await?;
    Ok((hex::encode(hasher.finalize()), size))
}

/// Move a finished temp file to its final path. If the target already exists
/// it holds the same content, so the temp file is dropped instead.
async fn place(tmp: &Path, dest: &Path) -> io::Result<()> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    if tokio::fs::try_exists(dest).await? {
        discard(tmp).await;
        return Ok(());
    }
    tokio::fs::rename(tmp, dest).await
}

/// Remove a temp file after a failed upload. Best effort: the upload has
/// already failed and the original error is what the caller needs.
async fn discard(tmp: &Path) {
    let _ = tokio::fs::remove_file(tmp).await;
}

#[async_trait]
impl BlobStore for FsBlobStore {
    async fn put_stream(
        &self,
        stream: BoxStream<'static, io::Result<Bytes>>,
        expected_sha256: Option<&str>,
    ) -> Result<BlobPut, BlobError> {
        let tmp_dir = self.root.join("tmp");
        tokio::fs::create_dir_all(&tmp_dir).await?;
        let tmp = tmp_dir.join(Alphanumeric.sample_string(&mut rand::rng(), TMP_NAME_LEN));

        let (actual, size) = match write_hashed(&tmp, stream).await {
            Ok(written) => written,
            Err(err) => {
                discard(&tmp).await;
                return Err(err);
            }
        };

        // Hex digits may come in either case. Both sides are compared lowercased.
        if let Some(expected) = expected_sha256
            && !expected.eq_ignore_ascii_case(&actual)
        {
            discard(&tmp).await;
            return Err(BlobError::ChecksumMismatch {
                expected: expected.to_owned(),
                actual,
            });
        }

        let dest = self
            .path_for(&actual)
            .expect("a digest produced by Sha256 is valid hex");
        if let Err(err) = place(&tmp, &dest).await {
            discard(&tmp).await;
            return Err(err.into());
        }
        Ok(BlobPut {
            sha256: actual,
            size,
        })
    }

    async fn open(
        &self,
        sha256: &str,
    ) -> Result<Option<(u64, BoxStream<'static, io::Result<Bytes>>)>> {
        let Some(path) = self.path_for(sha256) else {
            return Ok(None);
        };
        let file = match tokio::fs::File::open(&path).await {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let size = file.metadata().await?.len();
        Ok(Some((size, ReaderStream::new(file).boxed())))
    }

    async fn exists(&self, sha256: &str) -> bool {
        match self.path_for(sha256) {
            Some(path) => tokio::fs::try_exists(path).await.unwrap_or(false),
            None => false,
        }
    }
}

/// Record a stored blob in the `blobs` table. Recording the same digest twice
/// is a no-op.
///
/// # Errors
///
/// Returns an error if the size does not fit in `bigint` or the insert fails.
pub async fn record(executor: impl PgExecutor<'_>, blob: &BlobPut) -> Result<()> {
    sqlx::query("INSERT INTO blobs (sha256, size) VALUES ($1, $2) ON CONFLICT (sha256) DO NOTHING")
        .bind(&blob.sha256)
        .bind(i64::try_from(blob.size)?)
        .execute(executor)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use futures::stream;
    use sqlx::PgPool;
    use tempfile::TempDir;

    use super::*;

    const HELLO: &str = "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9";
    const OTHER: &str = "0000000000000000000000000000000000000000000000000000000000000000";

    fn chunks(parts: &[&'static [u8]]) -> BoxStream<'static, io::Result<Bytes>> {
        let items: Vec<io::Result<Bytes>> = parts
            .iter()
            .map(|part| Ok(Bytes::from_static(part)))
            .collect();
        stream::iter(items).boxed()
    }

    fn store() -> (TempDir, FsBlobStore) {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = FsBlobStore::new(dir.path().to_path_buf());
        (dir, store)
    }

    /// Number of regular files below `dir`; a missing directory counts as zero.
    fn file_count(dir: &Path) -> usize {
        let Ok(entries) = fs::read_dir(dir) else {
            return 0;
        };
        entries
            .map(|entry| {
                let path = entry.expect("dir entry").path();
                if path.is_dir() { file_count(&path) } else { 1 }
            })
            .sum()
    }

    async fn collect(mut stream: BoxStream<'static, io::Result<Bytes>>) -> Vec<u8> {
        let mut out = Vec::new();
        while let Some(chunk) = stream.next().await {
            out.extend_from_slice(&chunk.expect("chunk"));
        }
        out
    }

    #[tokio::test]
    async fn put_and_open_roundtrip() {
        let (_dir, store) = store();
        let put = store
            .put_stream(chunks(&[b"hello ", b"world"]), None)
            .await
            .expect("put");
        assert_eq!(
            put,
            BlobPut {
                sha256: HELLO.into(),
                size: 11
            }
        );
        assert!(store.exists(HELLO).await);

        let (size, stream) = store.open(HELLO).await.expect("open").expect("present");
        assert_eq!(size, 11);
        assert_eq!(collect(stream).await, b"hello world");
    }

    #[tokio::test]
    async fn put_with_matching_checksum_ok() {
        let (_dir, store) = store();
        let put = store
            .put_stream(chunks(&[b"hello world"]), Some(HELLO))
            .await
            .expect("put with matching checksum");
        assert_eq!(put.sha256, HELLO);
    }

    #[tokio::test]
    async fn put_with_uppercase_expected_checksum_ok() {
        let (_dir, store) = store();
        let put = store
            .put_stream(chunks(&[b"hello world"]), Some(&HELLO.to_ascii_uppercase()))
            .await
            .expect("hex case does not change the digest");
        assert_eq!(put.sha256, HELLO);
    }

    #[tokio::test]
    async fn put_with_wrong_checksum_leaves_nothing() {
        let (dir, store) = store();
        let err = store
            .put_stream(chunks(&[b"hello world"]), Some(OTHER))
            .await
            .expect_err("mismatch must fail");
        match err {
            BlobError::ChecksumMismatch { expected, actual } => {
                assert_eq!(expected, OTHER);
                assert_eq!(actual, HELLO);
            }
            other @ BlobError::Io(_) => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(file_count(&dir.path().join("tmp")), 0);
        assert_eq!(file_count(&dir.path().join("blobs")), 0);
        assert!(!store.exists(HELLO).await);
    }

    #[tokio::test]
    async fn put_same_content_twice_dedupes() {
        let (dir, store) = store();
        let first = store
            .put_stream(chunks(&[b"hello world"]), None)
            .await
            .expect("first put");
        let second = store
            .put_stream(chunks(&[b"hello world"]), None)
            .await
            .expect("second put");
        assert_eq!(first, second);
        assert_eq!(file_count(&dir.path().join("blobs")), 1);
        assert_eq!(file_count(&dir.path().join("tmp")), 0);
    }

    #[tokio::test]
    async fn stream_error_mid_upload_leaves_nothing() {
        let (dir, store) = store();
        let items: Vec<io::Result<Bytes>> = vec![
            Ok(Bytes::from_static(b"hello")),
            Err(io::Error::other("connection reset")),
        ];
        let err = store
            .put_stream(stream::iter(items).boxed(), None)
            .await
            .expect_err("stream error must fail the upload");
        assert!(matches!(err, BlobError::Io(_)), "unexpected error: {err:?}");
        assert_eq!(file_count(&dir.path().join("tmp")), 0);
        assert_eq!(file_count(&dir.path().join("blobs")), 0);
    }

    #[tokio::test]
    async fn placement_failure_removes_temp_file() {
        let (dir, store) = store();
        // A regular file where the `blobs` directory must go makes placement fail
        // after the content has been written and verified.
        fs::write(dir.path().join("blobs"), b"not a directory").expect("write blocker");
        let err = store
            .put_stream(chunks(&[b"hello world"]), None)
            .await
            .expect_err("placement must fail");
        assert!(matches!(err, BlobError::Io(_)), "unexpected error: {err:?}");
        assert_eq!(file_count(&dir.path().join("tmp")), 0);
    }

    #[tokio::test]
    async fn malformed_digest_is_rejected() {
        let (_dir, store) = store();
        for bad in ["../../etc/passwd", "HELLO", "", &HELLO[..63]] {
            assert!(!store.exists(bad).await, "exists({bad:?})");
            assert!(
                store.open(bad).await.expect("open").is_none(),
                "open({bad:?})"
            );
        }
    }

    #[tokio::test]
    async fn open_missing_blob_is_none() {
        let (_dir, store) = store();
        assert!(store.open(HELLO).await.expect("open").is_none());
    }

    #[sqlx::test]
    async fn record_is_idempotent(pool: PgPool) {
        let blob = BlobPut {
            sha256: HELLO.into(),
            size: 11,
        };
        record(&pool, &blob).await.expect("first record");
        record(&pool, &blob)
            .await
            .expect("second record is a no-op");
        let (count, size): (i64, i64) =
            sqlx::query_as("SELECT count(*), max(size) FROM blobs WHERE sha256 = $1")
                .bind(HELLO)
                .fetch_one(&pool)
                .await
                .expect("count rows");
        assert_eq!((count, size), (1, 11));
    }
}
