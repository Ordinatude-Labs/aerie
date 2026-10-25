//! Frame and chunk size limits.
//!
//! A limit is checked before a message is parsed, so a hostile peer cannot
//! make the process allocate without bound.

use aerie_core::{AerieError, Result};

/// The largest frame that the hub or the agent accepts, in bytes.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

/// The largest job output or terminal chunk, in bytes.
pub const MAX_CHUNK_BYTES: usize = 64 * 1024;

/// The smallest chunk size that the hub will send.
pub const MIN_CHUNK_BYTES: usize = 16 * 1024;

/// The largest single file read that the fs tool may request.
pub const MAX_READ_BYTES: u64 = 16 * 1024 * 1024;

/// The largest number of environment entries in one job.
pub const MAX_ENV_ENTRIES: usize = 128;

/// Checks a frame length against [`MAX_FRAME_BYTES`].
///
/// # Errors
///
/// Returns [`AerieError::Protocol`] when the frame is empty or too large.
pub fn check_frame_len(len: usize) -> Result<()> {
    if len == 0 {
        return Err(AerieError::Protocol("empty frame".to_owned()));
    }
    if len > MAX_FRAME_BYTES {
        return Err(AerieError::Protocol(format!(
            "frame of {len} bytes exceeds the limit of {MAX_FRAME_BYTES}"
        )));
    }
    Ok(())
}

/// Checks a chunk length against [`MAX_CHUNK_BYTES`].
///
/// # Errors
///
/// Returns [`AerieError::Protocol`] when the chunk is empty or too large.
pub fn check_chunk_len(len: usize) -> Result<()> {
    if len == 0 {
        return Err(AerieError::Protocol("empty chunk".to_owned()));
    }
    if len > MAX_CHUNK_BYTES {
        return Err(AerieError::Protocol(format!(
            "chunk of {len} bytes exceeds the limit of {MAX_CHUNK_BYTES}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_limits() {
        assert!(check_frame_len(1).is_ok());
        assert!(check_frame_len(MAX_FRAME_BYTES).is_ok());
        assert!(check_frame_len(0).is_err());
        assert!(check_frame_len(MAX_FRAME_BYTES + 1).is_err());
    }

    #[test]
    fn chunk_limits() {
        assert!(check_chunk_len(MAX_CHUNK_BYTES).is_ok());
        assert!(check_chunk_len(0).is_err());
        assert!(check_chunk_len(MAX_CHUNK_BYTES + 1).is_err());
    }
}
