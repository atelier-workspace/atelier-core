//! The bytes on a connection, cut into frames: each is its length (4
//! bytes) then its bytes.

use iroh::endpoint::{RecvStream, SendStream};

/// The largest frame accepted: a whole workspace's changes fit many times
/// (2,000 documents send about 1 MB); a device that announces more is
/// refused before anything is read.
pub(crate) const MAX_FRAME_BYTES: usize = 256 * 1024 * 1024;

/// Writes `bytes` as one frame.
pub(crate) async fn write_frame(send: &mut SendStream, bytes: &[u8]) -> Result<(), String> {
    let length = u32::try_from(bytes.len())
        .ok()
        .filter(|length| *length as usize <= MAX_FRAME_BYTES)
        .ok_or_else(|| format!("a frame of {} bytes is too large", bytes.len()))?;
    send.write_all(&length.to_be_bytes())
        .await
        .map_err(|error| error.to_string())?;
    send.write_all(bytes)
        .await
        .map_err(|error| error.to_string())
}

/// Reads the next frame.
///
/// # Errors
///
/// The connection ended or failed, or the frame announced is too large.
pub(crate) async fn read_frame(recv: &mut RecvStream) -> Result<Vec<u8>, String> {
    read_frame_up_to(recv, MAX_FRAME_BYTES).await
}

/// [`read_frame`] with a lower limit, for a device that proved nothing.
pub(crate) async fn read_frame_up_to(
    recv: &mut RecvStream,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let mut length = [0; 4];
    recv.read_exact(&mut length)
        .await
        .map_err(|error| error.to_string())?;
    let length = u32::from_be_bytes(length) as usize;
    if length > limit {
        return Err(format!("a frame of {length} bytes is too large"));
    }
    let mut bytes = vec![0; length];
    recv.read_exact(&mut bytes)
        .await
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}
