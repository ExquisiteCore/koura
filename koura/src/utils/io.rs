use std::{
    io::{Read, SeekFrom},
    pin::Pin,
};

use bytes::Bytes;
use digest::{Digest, common::hazmat::SerializableState};
use md5::Md5;
use sha1::Sha1;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt};

pub trait AsyncReadSeek: AsyncRead + AsyncSeek + Send + Unpin {}
impl<T: AsyncRead + AsyncSeek + Send + Unpin> AsyncReadSeek for T {}
pub type AsyncStream = Box<dyn AsyncReadSeek + Send + Sync>;

/// Block size used for NTQQ Highway streaming SHA-1 checkpoints (1 MiB).
pub const SHA1_STREAM_BLOCK_SIZE: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct StreamHashes {
    pub(crate) size: usize,
    pub(crate) md5: [u8; 16],
    pub(crate) sha1: [u8; 20],
    pub(crate) sha1_states: Vec<Bytes>,
}

#[macro_export]
macro_rules! stream_hash {
    ($stream:expr, $($hasher:ident),*) => {{
        use std::io::SeekFrom;
        use digest::Digest;
        use tokio::io::{AsyncReadExt, AsyncSeekExt};

        let mut buffer = [0u8; 1024*8];
        let mut total_size = 0;
        loop {
            let count = $stream.read(&mut buffer).await?;
            if count == 0 { break; }
            let chunk = &buffer[..count];
            $( $hasher.update(chunk); )*
            total_size += count
        }
        $stream.seek(SeekFrom::Start(0)).await?;
        (total_size, $( $hasher.finalize() ),*)
    }};
}

/// Extracts the 20-byte intermediate SHA-1 state (`H0..H4`) encoded in little-endian word order,
/// matching NTQQ's `Sha1Stream.Hash(digest, bigEndian: false)` format.
pub(crate) fn sha1_intermediate_state_le(hasher: &Sha1) -> Bytes {
    // `sha1::Sha1::serialize()` already encodes the five 32-bit state words in little-endian order
    // in the first 20 bytes, matching NTQQ Highway's streaming SHA-1 checkpoint format.
    Bytes::copy_from_slice(&hasher.serialize()[..20])
}

/// Computes size, MD5, final SHA-1, and 1 MiB intermediate SHA-1 checkpoints from a synchronous reader.
pub(crate) fn hash_reader_with_sha1_stream<R: Read>(
    reader: &mut R,
) -> std::io::Result<StreamHashes> {
    let mut md5_hasher = Md5::new();
    let mut sha1_hasher = Sha1::new();
    let mut sha1_states = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut size = 0usize;
    let mut block_remaining = SHA1_STREAM_BLOCK_SIZE;

    loop {
        let to_read = buf.len().min(block_remaining);
        let count = reader.read(&mut buf[..to_read])?;
        if count == 0 {
            break;
        }
        let chunk = &buf[..count];
        md5_hasher.update(chunk);
        sha1_hasher.update(chunk);
        size += count;
        block_remaining -= count;
        if block_remaining == 0 {
            sha1_states.push(sha1_intermediate_state_le(&sha1_hasher));
            block_remaining = SHA1_STREAM_BLOCK_SIZE;
        }
    }

    Ok(StreamHashes {
        size,
        md5: md5_hasher.finalize().into(),
        sha1: sha1_hasher.finalize().into(),
        sha1_states,
    })
}

/// Computes `(intermediate_sha1_states, final_sha1)` from an async reader at 1 MiB boundaries.
pub async fn sha1_stream<R: AsyncRead + Unpin>(
    stream: &mut R,
) -> anyhow::Result<(Vec<Vec<u8>>, [u8; 20])> {
    let mut sha1_hasher = Sha1::new();
    let mut sha1_states: Vec<Vec<u8>> = Vec::new();
    let mut buffer = Vec::with_capacity(SHA1_STREAM_BLOCK_SIZE);
    loop {
        buffer.clear();
        let n = stream
            .take(SHA1_STREAM_BLOCK_SIZE as u64)
            .read_to_end(&mut buffer)
            .await?;
        if n == 0 {
            break;
        }
        sha1_hasher.update(&buffer);
        if n == SHA1_STREAM_BLOCK_SIZE {
            sha1_states.push(sha1_intermediate_state_le(&sha1_hasher).to_vec());
        } else {
            break;
        }
    }
    let final_hash = sha1_hasher.finalize().into();
    Ok((sha1_states, final_hash))
}

/// Computes size, MD5, final SHA-1, and 1 MiB intermediate SHA-1 checkpoints from an async seekable
/// stream and rewinds it back to offset 0.
#[allow(dead_code)]
pub(crate) async fn hash_async_stream_with_sha1_stream<R: AsyncRead + AsyncSeek + Unpin>(
    stream: &mut R,
) -> anyhow::Result<StreamHashes> {
    Pin::new(&mut *stream).seek(SeekFrom::Start(0)).await?;
    let mut md5_hasher = Md5::new();
    let mut sha1_hasher = Sha1::new();
    let mut sha1_states = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut size = 0usize;
    let mut block_remaining = SHA1_STREAM_BLOCK_SIZE;

    loop {
        let to_read = buf.len().min(block_remaining);
        let count = stream.read(&mut buf[..to_read]).await?;
        if count == 0 {
            break;
        }
        let chunk = &buf[..count];
        md5_hasher.update(chunk);
        sha1_hasher.update(chunk);
        size += count;
        block_remaining -= count;
        if block_remaining == 0 {
            sha1_states.push(sha1_intermediate_state_le(&sha1_hasher));
            block_remaining = SHA1_STREAM_BLOCK_SIZE;
        }
    }

    Pin::new(&mut *stream).seek(SeekFrom::Start(0)).await?;
    Ok(StreamHashes {
        size,
        md5: md5_hasher.finalize().into(),
        sha1: sha1_hasher.finalize().into(),
        sha1_states,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn sha1_intermediate_state_is_little_endian_words() {
        // Initial SHA-1 state words: H0=0x67452301, H1=0xEFCDAB89, H2=0x98BADCFE,
        // H3=0x10325476, H4=0xC3D2E1F0.
        let hasher = Sha1::new();
        let state = sha1_intermediate_state_le(&hasher);
        let expected: Vec<u8> = [
            0x67452301u32,
            0xEFCDAB89,
            0x98BADCFE,
            0x10325476,
            0xC3D2E1F0,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        assert_eq!(state.as_ref(), expected.as_slice());
    }

    #[test]
    fn hash_reader_with_sha1_stream_handles_block_boundaries() {
        // Below 1 MiB -> 0 intermediate checkpoints
        let small = vec![0xABu8; 1024];
        let hashes = hash_reader_with_sha1_stream(&mut Cursor::new(&small)).unwrap();
        assert_eq!(hashes.size, 1024);
        assert!(hashes.sha1_states.is_empty());
        assert_eq!(hashes.sha1, <[u8; 20]>::from(Sha1::digest(&small)));

        // Exactly 1 MiB -> 1 intermediate checkpoint
        let exact = vec![0x42u8; SHA1_STREAM_BLOCK_SIZE];
        let hashes = hash_reader_with_sha1_stream(&mut Cursor::new(&exact)).unwrap();
        assert_eq!(hashes.size, SHA1_STREAM_BLOCK_SIZE);
        assert_eq!(hashes.sha1_states.len(), 1);
        assert_eq!(hashes.sha1_states[0].len(), 20);
        assert_eq!(hashes.sha1, <[u8; 20]>::from(Sha1::digest(&exact)));

        // 2.25 MiB -> 2 intermediate checkpoints
        let multi = vec![0x11u8; SHA1_STREAM_BLOCK_SIZE * 2 + 256 * 1024];
        let hashes = hash_reader_with_sha1_stream(&mut Cursor::new(&multi)).unwrap();
        assert_eq!(hashes.size, multi.len());
        assert_eq!(hashes.sha1_states.len(), 2);
        assert_ne!(hashes.sha1_states[0], hashes.sha1_states[1]);
        assert_eq!(hashes.sha1, <[u8; 20]>::from(Sha1::digest(&multi)));
    }
}
