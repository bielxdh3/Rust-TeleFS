//! Length-prefixed frames: `u32` little-endian length, then that many bytes of JSON.
//! The length is checked against [`MAX_FRAME`] BEFORE any buffer is allocated.

use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_FRAME: usize = 1 << 20;

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("frame of {0} bytes is over the {MAX_FRAME} byte limit")]
    TooLarge(usize),
    #[error("the peer closed the connection in the middle of a frame")]
    Truncated,
    #[error("malformed message: {0}")]
    Json(#[from] serde_json::Error),
}

/// `Ok(None)` is a clean end of stream between frames.
pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> Result<Option<Vec<u8>>, FrameError> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        match r.read(&mut len[got..]).await? {
            0 if got == 0 => return Ok(None),
            0 => return Err(FrameError::Truncated),
            n => got += n,
        }
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(FrameError::TooLarge(len));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            FrameError::Truncated
        } else {
            FrameError::Io(e)
        }
    })?;
    Ok(Some(buf))
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    w: &mut W,
    payload: &[u8],
) -> Result<(), FrameError> {
    if payload.len() > MAX_FRAME {
        return Err(FrameError::TooLarge(payload.len()));
    }
    // One write so a frame is never interleaved with another writer's bytes.
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    w.write_all(&out).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read_json<T: DeserializeOwned, R: AsyncRead + Unpin>(
    r: &mut R,
) -> Result<Option<T>, FrameError> {
    match read_frame(r).await? {
        Some(b) => Ok(Some(serde_json::from_slice(&b)?)),
        None => Ok(None),
    }
}

pub async fn write_json<T: Serialize, W: AsyncWrite + Unpin>(
    w: &mut W,
    v: &T,
) -> Result<(), FrameError> {
    write_frame(w, &serde_json::to_vec(v)?).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn round_trip_and_clean_eof() {
        let (mut a, mut b) = duplex(1 << 16);
        write_frame(&mut a, b"hello").await.unwrap();
        write_frame(&mut a, b"").await.unwrap();
        drop(a);
        assert_eq!(read_frame(&mut b).await.unwrap().unwrap(), b"hello");
        assert_eq!(read_frame(&mut b).await.unwrap().unwrap(), b"");
        assert!(read_frame(&mut b).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn oversized_length_is_refused_before_allocating() {
        let (mut a, mut b) = duplex(64);
        a.write_all(&u32::MAX.to_le_bytes()).await.unwrap();
        assert!(
            matches!(read_frame(&mut b).await, Err(FrameError::TooLarge(n)) if n == u32::MAX as usize)
        );
        let (mut a, _b) = duplex(64);
        let big = vec![0u8; MAX_FRAME + 1];
        assert!(matches!(
            write_frame(&mut a, &big).await,
            Err(FrameError::TooLarge(_))
        ));
    }

    #[tokio::test]
    async fn exactly_the_limit_is_accepted() {
        let (mut a, mut b) = duplex(MAX_FRAME + 16);
        let max = vec![7u8; MAX_FRAME];
        write_frame(&mut a, &max).await.unwrap();
        assert_eq!(read_frame(&mut b).await.unwrap().unwrap().len(), MAX_FRAME);
    }

    #[tokio::test]
    async fn truncated_frames_are_errors_not_eof() {
        let (mut a, mut b) = duplex(64);
        a.write_all(&[1, 0]).await.unwrap(); // half a length
        drop(a);
        assert!(matches!(
            read_frame(&mut b).await,
            Err(FrameError::Truncated)
        ));
        let (mut a, mut b) = duplex(64);
        a.write_all(&10u32.to_le_bytes()).await.unwrap();
        a.write_all(b"abc").await.unwrap(); // 3 of 10 bytes
        drop(a);
        assert!(matches!(
            read_frame(&mut b).await,
            Err(FrameError::Truncated)
        ));
    }

    #[tokio::test]
    async fn bad_json_is_a_json_error() {
        let (mut a, mut b) = duplex(64);
        write_frame(&mut a, b"{not json").await.unwrap();
        assert!(matches!(
            read_json::<serde_json::Value, _>(&mut b).await,
            Err(FrameError::Json(_))
        ));
    }
}
