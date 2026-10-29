//! Screenshots.
//!
//! The default is that nothing is kept. A frame is encoded, hashed, and dropped:
//! the hash and the size prove what was seen without becoming a copy of it. A
//! frame holds whatever happened to be on the screen, and nothing in the pipeline
//! knows what that was, so the safe rule is the one that keeps nothing.
//!
//! `--keep` writes the frame into `<data-dir>/captures` with mode `0600` and prunes
//! anything older than a day. It is plaintext on this machine, and the command says
//! so, because an agent holds no store key since the approval key moved to the hub:
//! the encrypted place for a capture is the hub's store, reached through the file
//! tool.
//!
//! The backend speaks X11 itself instead of running a screenshot utility, so the
//! agent does not depend on a tool that may not be installed and does not have to
//! parse its output. Wayland needs a portal over D-Bus, which this build does not
//! have: on a Wayland session the command says so instead of returning a black
//! frame.

use std::path::{Path, PathBuf};

use aerie_core::{AerieError, Result};

/// A frame that has been read and encoded.
pub struct Frame {
    /// Width in pixels.
    pub width: u16,
    /// Height in pixels.
    pub height: u16,
    /// The PNG bytes.
    pub png: Vec<u8>,
}

/// Reads one frame from the display.
pub trait Capture {
    /// Reads the whole screen.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when there is no display to read, and
    /// [`AerieError::Internal`] when the read fails.
    fn frame(&self) -> Result<Frame>;
}

/// What one capture produced.
pub struct Taken {
    /// Width in pixels.
    pub width: u16,
    /// Height in pixels.
    pub height: u16,
    /// The SHA-256 of the encoded frame, in hex.
    pub sha256: String,
    /// The size of the encoded frame in bytes.
    pub bytes: usize,
    /// Where the frame was written, when it was kept.
    pub path: Option<PathBuf>,
    /// The expired frames that a keep run removed.
    pub pruned: usize,
}

/// How long a kept frame lives.
pub const KEEP_FOR_SECS: i64 = 24 * 60 * 60;

/// Takes one frame and keeps it only when `keep` is set.
///
/// # Errors
///
/// Returns what the backend returns, and [`AerieError::Storage`] when a kept frame
/// cannot be written.
pub fn take(capture: &dyn Capture, data_dir: &Path, keep: bool) -> Result<Taken> {
    let frame = capture.frame()?;
    let sha256 = aerie_core::hash::sha256_hex(&frame.png);
    let bytes = frame.png.len();
    if !keep {
        return Ok(Taken {
            width: frame.width,
            height: frame.height,
            sha256,
            bytes,
            path: None,
            pruned: 0,
        });
    }
    let dir = data_dir.join("captures");
    std::fs::create_dir_all(&dir)
        .map_err(|e| AerieError::Storage(format!("create the capture directory: {e}")))?;
    let pruned = prune(&dir)?;
    let path = dir.join(format!("{sha256}.png"));
    write_private(&path, &frame.png)?;
    Ok(Taken {
        width: frame.width,
        height: frame.height,
        sha256,
        bytes,
        path: Some(path),
        pruned,
    })
}

/// Deletes kept frames older than [`KEEP_FOR_SECS`] and returns how many went.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the directory cannot be read or a file
/// cannot be removed. A removal that fails is an error and not a silent skip: the
/// rule is that a frame is gone after a day.
pub fn prune(dir: &Path) -> Result<usize> {
    let mut removed = 0;
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => {
            return Err(AerieError::Storage(format!(
                "read the capture directory: {error}"
            )));
        }
    };
    for entry in entries {
        let entry = entry.map_err(|e| AerieError::Storage(format!("read a capture: {e}")))?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("png") {
            continue;
        }
        let modified = match entry.metadata().and_then(|data| data.modified()) {
            Ok(stamp) => stamp,
            Err(_) => continue,
        };
        let Ok(age) = modified.elapsed() else {
            continue;
        };
        if i64::try_from(age.as_secs()).unwrap_or(0) > KEEP_FOR_SECS {
            std::fs::remove_file(&path)
                .map_err(|e| AerieError::Storage(format!("remove {}: {e}", path.display())))?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write as _;
    let mut file = options
        .open(path)
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
    file.write_all(bytes)
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
    file.sync_all()
        .map_err(|e| AerieError::Storage(format!("sync {}: {e}", path.display())))?;
    Ok(())
}

/// Encodes a byte buffer as an 8-bit PNG.
///
/// # Errors
///
/// Returns [`AerieError::Internal`] when the encoder refuses the image.
pub fn encode_png(width: u16, height: u16, rgb: &[u8]) -> Result<Vec<u8>> {
    let expected = usize::from(width) * usize::from(height) * 3;
    if width == 0 || height == 0 || rgb.len() != expected {
        return Err(AerieError::Internal(format!(
            "a {width}x{height} frame needs {expected} bytes and the buffer holds {}",
            rgb.len()
        )));
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, u32::from(width), u32::from(height));
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| AerieError::Internal(format!("PNG header: {e}")))?;
        writer
            .write_image_data(rgb)
            .map_err(|e| AerieError::Internal(format!("PNG data: {e}")))?;
    }
    Ok(out)
}

/// Reads the screen over X11.
#[cfg(unix)]
pub struct X11Capture;

#[cfg(unix)]
impl Capture for X11Capture {
    fn frame(&self) -> Result<Frame> {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};

        if std::env::var_os("DISPLAY").is_none() {
            return Err(AerieError::Config(
                "there is no X11 display to capture; a Wayland session needs a portal and this \
                 build has none"
                    .to_owned(),
            ));
        }
        let (connection, screen_number) = x11rb::connect(None)
            .map_err(|e| AerieError::Config(format!("connect to the display: {e}")))?;
        let screen = &connection.setup().roots[screen_number];
        let geometry = connection
            .get_geometry(screen.root)
            .map_err(|e| AerieError::Internal(format!("read the screen geometry: {e}")))?
            .reply()
            .map_err(|e| AerieError::Internal(format!("read the screen geometry: {e}")))?;
        let image = connection
            .get_image(
                ImageFormat::Z_PIXMAP,
                screen.root,
                0,
                0,
                geometry.width,
                geometry.height,
                !0,
            )
            .map_err(|e| AerieError::Internal(format!("read the screen: {e}")))?
            .reply()
            .map_err(|e| AerieError::Internal(format!("read the screen: {e}")))?;
        let pixels = usize::from(geometry.width) * usize::from(geometry.height);
        let channels = image.data.len().checked_div(pixels).unwrap_or(0);
        let mut rgb = Vec::with_capacity(pixels * 3);
        match channels {
            // BGRX, the layout of every 24-bit visual Xvfb and Xorg offer.
            4 => {
                for pixel in image.data.chunks_exact(4) {
                    rgb.push(pixel[2]);
                    rgb.push(pixel[1]);
                    rgb.push(pixel[0]);
                }
            }
            3 => {
                for pixel in image.data.chunks_exact(3) {
                    rgb.push(pixel[2]);
                    rgb.push(pixel[1]);
                    rgb.push(pixel[0]);
                }
            }
            other => {
                return Err(AerieError::Internal(format!(
                    "the display returned {other} bytes per pixel, which this build does not read"
                )));
            }
        }
        Ok(Frame {
            width: geometry.width,
            height: geometry.height,
            png: encode_png(geometry.width, geometry.height, &rgb)?,
        })
    }
}

/// A backend for a platform with no display protocol in this build.
#[cfg(not(unix))]
pub struct X11Capture;

#[cfg(not(unix))]
impl Capture for X11Capture {
    fn frame(&self) -> Result<Frame> {
        Err(AerieError::Config(
            "capture is not built for this platform".to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(Frame);

    impl Capture for Fixed {
        fn frame(&self) -> Result<Frame> {
            Ok(Frame {
                width: self.0.width,
                height: self.0.height,
                png: self.0.png.clone(),
            })
        }
    }

    fn black(width: u16, height: u16) -> Frame {
        let rgb = vec![0u8; usize::from(width) * usize::from(height) * 3];
        Frame {
            width,
            height,
            png: encode_png(width, height, &rgb).unwrap(),
        }
    }

    #[test]
    fn a_frame_is_hashed_and_dropped_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let frame = black(4, 3);
        let expected = aerie_core::hash::sha256_hex(&frame.png);
        let taken = take(&Fixed(frame), dir.path(), false).unwrap();
        assert_eq!(taken.sha256, expected);
        assert_eq!(taken.width, 4);
        assert_eq!(taken.path, None);
        assert!(
            std::fs::read_dir(dir.path()).unwrap().next().is_none(),
            "nothing may be written when nothing was asked for"
        );
    }

    #[test]
    fn keeping_writes_one_private_file() {
        let dir = tempfile::tempdir().unwrap();
        let taken = take(&Fixed(black(2, 2)), dir.path(), true).unwrap();
        let path = taken.path.expect("the frame was kept");
        assert_eq!(path.parent().unwrap(), dir.path().join("captures"));
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(aerie_core::hash::sha256_hex(&bytes), taken.sha256);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "a kept frame is readable by its owner only");
        }
    }

    #[test]
    fn an_old_frame_is_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let captures = dir.path().join("captures");
        std::fs::create_dir_all(&captures).unwrap();
        let old = captures.join("old.png");
        std::fs::write(&old, b"x").unwrap();
        let when = std::time::SystemTime::now() - std::time::Duration::from_secs(60 * 60 * 25);
        filetime_set(&old, when);
        let removed = prune(&captures).unwrap();
        assert_eq!(removed, 1);
        assert!(!old.exists());
    }

    #[test]
    fn a_png_is_what_the_encoder_says() {
        let png = encode_png(3, 2, &[255u8; 18]).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        let decoder = png::Decoder::new(std::io::Cursor::new(&png));
        let mut reader = decoder.read_info().unwrap();
        let mut buffer = vec![0u8; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buffer).unwrap();
        assert_eq!(info.width, 3);
        assert_eq!(info.height, 2);
        assert!(buffer[..info.buffer_size()].iter().all(|byte| *byte == 255));
    }

    /// Reads a real screen.
    ///
    /// This runs only when `AERIE_CAPTURE_TEST` is set, because a test that reads
    /// whichever display happens to be in the environment would photograph a
    /// developer's desktop. `scripts/capture-check.sh` sets it under Xvfb, and that
    /// is where the proof is.
    #[cfg(unix)]
    #[test]
    fn the_x11_backend_reads_the_screen() {
        if std::env::var_os("AERIE_CAPTURE_TEST").is_none() || std::env::var_os("DISPLAY").is_none()
        {
            return;
        }
        let frame = X11Capture.frame().expect("the virtual display is readable");
        assert!(frame.width > 0 && frame.height > 0);
        let decoder = png::Decoder::new(std::io::Cursor::new(&frame.png));
        let mut reader = decoder.read_info().unwrap();
        let mut buffer = vec![0u8; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buffer).unwrap();
        assert_eq!(u32::from(frame.width), info.width);
        assert_eq!(u32::from(frame.height), info.height);
        // Xvfb starts with a black root window, so every pixel is black and the
        // read is not a frame of uninitialised memory.
        assert!(
            buffer[..info.buffer_size()].iter().all(|byte| *byte == 0),
            "the virtual screen should be black"
        );
    }

    #[test]
    fn a_short_buffer_is_refused() {
        assert!(encode_png(4, 4, &[0u8; 3]).is_err());
        assert!(encode_png(0, 4, &[]).is_err());
    }

    /// Sets a file's modification time on Unix, so an old frame can be made.
    fn filetime_set(path: &Path, when: std::time::SystemTime) {
        let seconds = when
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_secs())
            .unwrap_or(0);
        let status = std::process::Command::new("touch")
            .arg("-d")
            .arg(format!("@{seconds}"))
            .arg(path)
            .status();
        assert!(
            matches!(status, Ok(status) if status.success()),
            "touch failed"
        );
    }
}
