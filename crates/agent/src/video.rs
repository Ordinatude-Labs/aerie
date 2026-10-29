//! Screen recording.
//!
//! A recording is a sequence of frames, and a sequence of frames is only evidence when a
//! player can open it. So this module writes a real file: an AVI container with one
//! MJPEG stream, which every player of the last twenty-five years reads and which needs
//! one small pure-Rust encoder for the frames and no container library at all.
//!
//! The alternative — a directory of PNGs and a note — was rejected because a person who
//! is handed evidence should not have to assemble it. The AVI header is a small, stable
//! structure, and `scripts/video-check.sh` runs `ffprobe` over a recording the binary
//! produced, so the claim that a player can open it is a tested one.
//!
//! The limits are the plan's: ten minutes, and a frame rate of at most fifteen a second,
//! which is enough for a screen flow and slow enough that the recording stays smaller than
//! the screen it came from.

use aerie_core::{AerieError, Result};

/// The longest one recording may be, in seconds.
pub const MAX_SECS: u64 = 10 * 60;

/// The fastest frame rate a recording may use.
pub const MAX_FPS: u8 = 15;

/// The largest recording this build will make, in bytes.
pub const MAX_BYTES: usize = 256 * 1024 * 1024;

/// The JPEG quality of one frame.
///
/// A screen recording is text and flat colour, which compresses badly at a low quality:
/// 75 keeps an editor's text readable and is the reason a frame is worth keeping.
pub const QUALITY: u8 = 75;

/// Encodes one RGB frame as a JPEG.
///
/// # Errors
///
/// Returns [`AerieError::Internal`] when the encoder refuses the buffer.
pub fn jpeg(width: u16, height: u16, rgb: &[u8]) -> Result<Vec<u8>> {
    let expected = usize::from(width) * usize::from(height) * 3;
    if rgb.len() != expected {
        return Err(AerieError::Internal(format!(
            "a {width}x{height} frame needs {expected} bytes and the buffer holds {}",
            rgb.len()
        )));
    }
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, QUALITY)
        .encode(rgb, width, height, jpeg_encoder::ColorType::Rgb)
        .map_err(|e| AerieError::Internal(format!("encode a frame: {e}")))?;
    Ok(out)
}

/// Returns the RGB pixels of one PNG.
///
/// The capture backend produces a PNG because that is what a still is stored as. A
/// recording needs the pixels, so they are decoded once here rather than stored twice.
///
/// # Errors
///
/// Returns [`AerieError::Protocol`] when the PNG cannot be decoded.
pub fn rgb_of_png(png: &[u8]) -> Result<(u16, u16, Vec<u8>)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(png));
    let mut reader = decoder
        .read_info()
        .map_err(|e| AerieError::Protocol(format!("read a frame: {e}")))?;
    let mut buffer = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buffer)
        .map_err(|e| AerieError::Protocol(format!("decode a frame: {e}")))?;
    let width = u16::try_from(info.width)
        .map_err(|_| AerieError::Protocol("the frame is too wide".to_owned()))?;
    let height = u16::try_from(info.height)
        .map_err(|_| AerieError::Protocol("the frame is too tall".to_owned()))?;
    // The capture backend writes 8-bit RGB, which is the only colour type a recording
    // accepts: a palette or a 16-bit frame would have to be converted, and converting it
    // silently would be a claim about colour that this code cannot make.
    if info.color_type != png::ColorType::Rgb || info.bit_depth != png::BitDepth::Eight {
        return Err(AerieError::Protocol(format!(
            "a recording needs 8-bit RGB frames and this one is {:?} {:?}",
            info.color_type, info.bit_depth
        )));
    }
    Ok((width, height, buffer))
}

/// Writes a four-byte tag.
fn tag(out: &mut Vec<u8>, text: &[u8; 4]) {
    out.extend_from_slice(text);
}

/// Writes one little-endian 32-bit value.
fn u32_at(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// Writes one little-endian 16-bit value.
fn u16_at(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// Builds one AVI file with one MJPEG stream.
///
/// The structure is the one every player expects: a `RIFF` with an `AVI ` form, a `hdrl`
/// list that says what the stream is, a `movi` list that holds the frames, and an `idx1`
/// index so a player can seek without reading the file. A frame is one `00dc` chunk and
/// is padded to an even length, which RIFF requires.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for no frames or a size that does not fit the header.
pub fn avi(width: u16, height: u16, fps: u8, frames: &[Vec<u8>]) -> Result<Vec<u8>> {
    if frames.is_empty() {
        return Err(AerieError::Invalid(
            "a recording needs at least one frame".to_owned(),
        ));
    }
    if fps == 0 {
        return Err(AerieError::Invalid("a frame rate of zero".to_owned()));
    }
    let count = u32::try_from(frames.len())
        .map_err(|_| AerieError::Invalid("too many frames".to_owned()))?;
    let micros = 1_000_000u32 / u32::from(fps);
    let largest = frames.iter().map(Vec::len).max().unwrap_or(0);
    let largest = u32::try_from(largest).unwrap_or(u32::MAX);

    let mut out = Vec::with_capacity(frames.iter().map(Vec::len).sum::<usize>() + 4096);
    tag(&mut out, b"RIFF");
    u32_at(&mut out, 0); // the size is written at the end
    tag(&mut out, b"AVI ");

    // hdrl
    tag(&mut out, b"LIST");
    let hdrl_size_at = out.len();
    u32_at(&mut out, 0);
    tag(&mut out, b"hdrl");

    tag(&mut out, b"avih");
    u32_at(&mut out, 56);
    u32_at(&mut out, micros);
    u32_at(&mut out, largest.saturating_mul(u32::from(fps)));
    u32_at(&mut out, 0);
    u32_at(&mut out, 0x10); // AVIF_HASINDEX
    u32_at(&mut out, count);
    u32_at(&mut out, 0);
    u32_at(&mut out, 1); // one stream
    u32_at(&mut out, largest);
    u32_at(&mut out, u32::from(width));
    u32_at(&mut out, u32::from(height));
    for _ in 0..4 {
        u32_at(&mut out, 0);
    }

    // strl
    tag(&mut out, b"LIST");
    let strl_size_at = out.len();
    u32_at(&mut out, 0);
    tag(&mut out, b"strl");

    tag(&mut out, b"strh");
    u32_at(&mut out, 56);
    tag(&mut out, b"vids");
    tag(&mut out, b"MJPG");
    u32_at(&mut out, 0);
    u16_at(&mut out, 0);
    u16_at(&mut out, 0);
    u32_at(&mut out, 0);
    u32_at(&mut out, 1); // dwScale
    u32_at(&mut out, u32::from(fps)); // dwRate
    u32_at(&mut out, 0); // dwStart
    u32_at(&mut out, count);
    u32_at(&mut out, largest);
    u32_at(&mut out, u32::MAX); // dwQuality: the default
    u32_at(&mut out, 0); // dwSampleSize
    u16_at(&mut out, 0);
    u16_at(&mut out, 0);
    u16_at(&mut out, width);
    u16_at(&mut out, height);

    tag(&mut out, b"strf");
    u32_at(&mut out, 40);
    u32_at(&mut out, 40);
    u32_at(&mut out, u32::from(width));
    u32_at(&mut out, u32::from(height));
    u16_at(&mut out, 1); // planes
    u16_at(&mut out, 24); // bits
    tag(&mut out, b"MJPG");
    u32_at(&mut out, u32::from(width) * u32::from(height) * 3);
    for _ in 0..4 {
        u32_at(&mut out, 0);
    }

    let strl_size = u32::try_from(out.len() - strl_size_at - 4).unwrap_or(0);
    out[strl_size_at..strl_size_at + 4].copy_from_slice(&strl_size.to_le_bytes());
    let hdrl_size = u32::try_from(out.len() - hdrl_size_at - 4).unwrap_or(0);
    out[hdrl_size_at..hdrl_size_at + 4].copy_from_slice(&hdrl_size.to_le_bytes());

    // movi
    tag(&mut out, b"LIST");
    let movi_size_at = out.len();
    u32_at(&mut out, 0);
    let movi_start = out.len();
    tag(&mut out, b"movi");
    let mut offsets = Vec::with_capacity(frames.len());
    for frame in frames {
        // The index offset is from the start of the `movi` fourcc, which is what every
        // player assumes and what the reference decoder checks first.
        offsets.push(u32::try_from(out.len() - movi_start).unwrap_or(0));
        tag(&mut out, b"00dc");
        u32_at(&mut out, u32::try_from(frame.len()).unwrap_or(u32::MAX));
        out.extend_from_slice(frame);
        if frame.len() % 2 == 1 {
            out.push(0);
        }
    }
    let movi_size = u32::try_from(out.len() - movi_size_at - 4).unwrap_or(0);
    out[movi_size_at..movi_size_at + 4].copy_from_slice(&movi_size.to_le_bytes());

    // idx1
    tag(&mut out, b"idx1");
    let index_size = u32::try_from(frames.len() * 16).unwrap_or(0);
    u32_at(&mut out, index_size);
    for (frame, offset) in frames.iter().zip(offsets) {
        tag(&mut out, b"00dc");
        u32_at(&mut out, 0x10); // AVIIF_KEYFRAME: every MJPEG frame is one
        u32_at(&mut out, offset);
        u32_at(&mut out, u32::try_from(frame.len()).unwrap_or(u32::MAX));
    }

    let riff_size = u32::try_from(out.len() - 8)
        .map_err(|_| AerieError::Invalid("the recording is too large for an AVI".to_owned()))?;
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    Ok(out)
}

/// Records `seconds` of frames at `fps` and returns one AVI.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a duration or rate outside the limits, and what the
/// backend returns when a frame cannot be read. A recording that reaches
/// [`MAX_BYTES`] stops there and says so through its length: the plan's ten minutes at
/// fifteen frames a second of a large screen would otherwise fill a disk.
pub fn record(
    backend: &dyn crate::capture::Capture,
    seconds: u64,
    fps: u8,
) -> Result<(Vec<u8>, u32)> {
    if seconds == 0 || seconds > MAX_SECS {
        return Err(AerieError::Invalid(format!(
            "a recording is between 1 and {MAX_SECS} seconds, not {seconds}"
        )));
    }
    if fps == 0 || fps > MAX_FPS {
        return Err(AerieError::Invalid(format!(
            "a recording runs at 1 to {MAX_FPS} frames a second, not {fps}"
        )));
    }
    let interval = std::time::Duration::from_micros(1_000_000 / u64::from(fps));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    let mut frames = Vec::new();
    let mut size = 0usize;
    let mut width = 0u16;
    let mut height = 0u16;
    while std::time::Instant::now() < deadline {
        let started = std::time::Instant::now();
        let frame = backend.frame()?;
        let (frame_width, frame_height, rgb) = rgb_of_png(&frame.png)?;
        if frames.is_empty() {
            width = frame_width;
            height = frame_height;
        } else if frame_width != width || frame_height != height {
            // A screen that changes size mid-recording is a machine that changed, and a
            // stream with two frame sizes is a stream no player will accept.
            return Err(AerieError::Internal(format!(
                "the screen changed from {width}x{height} to {frame_width}x{frame_height} \
                 during the recording"
            )));
        }
        let jpeg = jpeg(frame_width, frame_height, &rgb)?;
        size += jpeg.len();
        if size > MAX_BYTES {
            break;
        }
        frames.push(jpeg);
        let spent = started.elapsed();
        if spent < interval {
            std::thread::sleep(interval - spent);
        }
    }
    let count = u32::try_from(frames.len()).unwrap_or(0);
    Ok((avi(width, height, fps, &frames)?, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(count: usize) -> Vec<Vec<u8>> {
        (0..count)
            .map(|index| vec![u8::try_from(index).unwrap_or(0); 16])
            .collect()
    }

    #[test]
    fn an_avi_names_one_mjpeg_stream_and_counts_its_frames() {
        let file = avi(64, 48, 5, &frames(3)).unwrap();
        assert_eq!(&file[0..4], b"RIFF");
        assert_eq!(&file[8..12], b"AVI ");
        assert_eq!(
            u32::from_le_bytes(file[4..8].try_into().unwrap()) as usize,
            file.len() - 8,
            "the RIFF size counts the file after the size field"
        );
        assert_eq!(&file[12..16], b"LIST");
        assert_eq!(&file[20..24], b"hdrl");
        assert_eq!(&file[24..28], b"avih");
        // dwTotalFrames is the fifth word of the avih payload.
        let avih = 32;
        assert_eq!(
            u32::from_le_bytes(file[avih + 16..avih + 20].try_into().unwrap()),
            3
        );
        assert_eq!(
            u32::from_le_bytes(file[avih + 32..avih + 36].try_into().unwrap()),
            64,
            "the width is in avih"
        );
        assert_eq!(
            u32::from_le_bytes(file[avih + 36..avih + 40].try_into().unwrap()),
            48
        );
        // The stream handler is MJPEG and the frame rate is dwRate/dwScale.
        assert!(
            file.windows(4).any(|window| window == b"MJPG"),
            "the handler and the compression are both MJPG"
        );
        let jpeg_count = file.windows(4).filter(|window| window == b"00dc").count();
        assert_eq!(
            jpeg_count, 6,
            "one chunk header and one index entry per frame"
        );
        let index = file.len() - (16 * 3) - 8;
        assert_eq!(&file[index..index + 4], b"idx1");
        assert_eq!(
            u32::from_le_bytes(file[index + 4..index + 8].try_into().unwrap()),
            48
        );
    }

    #[test]
    fn an_odd_frame_is_padded_and_the_index_still_points_at_it() {
        // An odd-length frame is padded to an even length, which RIFF requires: a file
        // that is one byte short is a file a player refuses.
        let file = avi(8, 8, 1, &[vec![1u8; 7], vec![2u8; 7]]).unwrap();
        assert_eq!(file.len() % 2, 0);
        let index = file.len() - 32 - 8;
        let first = u32::from_le_bytes(file[index + 16..index + 20].try_into().unwrap()) as usize;
        // The first chunk starts at the offset the index names, measured from the movi
        // fourcc. Find the movi fourcc and check the tag there.
        let movi = file
            .windows(4)
            .position(|window| window == b"movi")
            .unwrap();
        assert_eq!(&file[movi + first..movi + first + 4], b"00dc");
        assert_eq!(
            u32::from_le_bytes(file[movi + first + 4..movi + first + 8].try_into().unwrap()),
            7
        );
    }

    #[test]
    fn a_recording_needs_frames_and_a_rate() {
        assert!(avi(8, 8, 1, &[]).is_err());
        assert!(avi(8, 8, 0, &frames(1)).is_err());
    }

    #[test]
    fn a_limit_outside_the_plan_is_refused() {
        struct NoFrames;
        impl crate::capture::Capture for NoFrames {
            fn frame(&self) -> aerie_core::Result<crate::capture::Frame> {
                Err(AerieError::Internal("no display".to_owned()))
            }
        }
        assert!(record(&NoFrames, 0, 5).is_err());
        assert!(record(&NoFrames, MAX_SECS + 1, 5).is_err());
        assert!(record(&NoFrames, 1, 0).is_err());
        assert!(record(&NoFrames, 1, MAX_FPS + 1).is_err());
    }
}
