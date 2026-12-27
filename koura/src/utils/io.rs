use bytes::Bytes;
use digest::{Digest, common::hazmat::SerializableState};
use sha1::Sha1;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek};

pub trait AsyncReadSeek: AsyncRead + AsyncSeek + Send + Unpin {}
impl<T: AsyncRead + AsyncSeek + Send + Unpin> AsyncReadSeek for T {}
pub type AsyncStream = Box<dyn AsyncReadSeek + Send + Sync>;

/// Default piece size (1 MiB) for cumulative SHA-1 state computation.
pub const SHA1_STATE_PIECE_SIZE: usize = 1 << 20;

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

/// Extracts the 20-byte little-endian SHA-1 intermediate compression state from `hasher`.
pub fn sha1_state(hasher: &Sha1) -> [u8; 20] {
    let mut state = [0u8; 20];
    state.copy_from_slice(&hasher.serialize()[..20]);
    state
}

/// Computes cumulative little-endian SHA-1 compression states at each `piece_size` boundary
/// before EOF, followed by the final standard SHA-1 digest of the entire stream.
pub async fn compute_sha1_states<R: AsyncRead + Unpin>(
    stream: &mut R,
    piece_size: usize,
) -> anyhow::Result<Vec<Bytes>> {
    let piece_size = piece_size.max(1);
    let mut hasher = Sha1::new();
    let mut states = Vec::new();
    let mut buffer = Vec::new();
    let mut has_full_piece = false;

    loop {
        buffer.clear();
        let n = stream
            .take(piece_size as u64)
            .read_to_end(&mut buffer)
            .await?;
        if n == 0 {
            break;
        }
        // Only emit the previous boundary's intermediate state when more data follows.
        if has_full_piece {
            states.push(Bytes::copy_from_slice(&sha1_state(&hasher)));
        }
        hasher.update(&buffer);
        if n < piece_size {
            break;
        }
        has_full_piece = true;
    }

    states.push(Bytes::copy_from_slice(hasher.finalize().as_slice()));
    Ok(states)
}
