//! Screenshots.
//!
//! The default is that nothing is kept. A frame is encoded, hashed, and dropped:
//! the hash and the size prove what was seen without becoming a copy of it. A
//! frame holds whatever happened to be on the screen, and nothing in the pipeline
//! knows what that was, so the safe rule is the one that keeps nothing.
//!
//! `--keep` writes the frame into `<data-dir>/captures` with mode `0600` and prunes
//! anything older than a day. The file is sealed, not plaintext: the key is derived
//! from this machine's own identity secret, which is the one key an agent holds. An
//! agent holds no store key since the approval key moved to the hub, and the store key
//! would be the wrong one anyway — the file has to be opened on the machine that took
//! it. `aerie-agent capture show <sha256>` opens one frame and audits that it did.
//!
//! The backend speaks X11 itself instead of running a screenshot utility, so the
//! agent does not depend on a tool that may not be installed and does not have to
//! parse its output. A Wayland session has no root window to read, so there the frame
//! comes from the desktop portal over D-Bus — see [`crate::portal`] — and the session,
//! not the presence of `DISPLAY`, chooses the backend: Xwayland's root holds the X11
//! clients only, and a frame with the native windows missing is worse than none.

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

/// What one capture reads.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Target {
    /// The whole screen.
    #[default]
    Screen,
    /// One window, by its X identifier.
    Window(u32),
    /// The window the window manager says is focused.
    Active,
}

impl Target {
    /// Parses what the command line said.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for text that is neither a number nor `active`.
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        if text.eq_ignore_ascii_case("active") {
            return Ok(Self::Active);
        }
        text.parse::<u32>().map(Self::Window).map_err(|_| {
            AerieError::Invalid(format!("{text} is not a window identifier or `active`"))
        })
    }
}

/// Reads one frame from the display.
pub trait Capture {
    /// Reads one frame.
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
    /// The SHA-256 of the encoded frame, in hex. It is the name of the sealed file, and
    /// it proves what was seen without being a copy of it.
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

/// How long a quarantined frame lives.
///
/// A frame that is marked sensitive is one the operator expects to be a problem, so it
/// is held far more briefly than a kept one and it is held in a separate directory that
/// `capture --purge` empties. Fifteen minutes is long enough to look at it in the
/// session that produced it and short enough that a forgotten one is gone.
pub const QUARANTINE_FOR_SECS: i64 = 15 * 60;

/// What happens to a frame after it is read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Retention {
    /// Hashed and dropped.
    Discard,
    /// Sealed into the capture directory for a day.
    Keep,
    /// Sealed into the quarantine directory for fifteen minutes.
    Quarantine,
}

/// The file name a kept frame is given. The plaintext never reaches the disk.
pub const SEALED_EXTENSION: &str = "sealed";

/// The magic that opens a sealed frame, so a file that is not one is refused by name
/// rather than by a decryption failure.
const SEAL_MAGIC: &[u8; 12] = b"AERIE-CAP-1\n";

/// Derives the key a frame is sealed with.
///
/// The machine's own identity secret is the only key an agent holds, and it is already
/// the thing that says who this machine is. The derivation is bound to the machine
/// identifier, so one machine's secret cannot open another machine's frames.
#[must_use]
pub fn seal_key(secret_hex: &str, machine_id: &str) -> Option<[u8; 32]> {
    let secret = decode_hex(secret_hex)?;
    if secret.len() != 32 {
        return None;
    }
    let hkdf = hkdf::Hkdf::<sha2::Sha256>::new(Some(b"aerie-capture-v1"), &secret);
    let mut key = [0u8; 32];
    hkdf.expand(machine_id.as_bytes(), &mut key).ok()?;
    Some(key)
}

/// Decodes lowercase or uppercase hex.
fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for pair in bytes.chunks_exact(2) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        out.push(u8::try_from(high * 16 + low).ok()?);
    }
    Some(out)
}

/// Seals one frame with a derived key.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the key does not fit the cipher, which cannot
/// happen for the 32 bytes [`seal_key`] returns.
pub fn seal(key: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>> {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Nonce};
    use rand::RngCore as _;
    let cipher =
        Aes256Gcm::new_from_slice(key).map_err(|_| AerieError::Crypto("bad key".to_owned()))?;
    let mut nonce_bytes = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext)
        .map_err(|_| AerieError::Crypto("seal failed".to_owned()))?;
    let mut out = Vec::with_capacity(SEAL_MAGIC.len() + 12 + ciphertext.len());
    out.extend_from_slice(SEAL_MAGIC);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Opens one sealed frame.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the file is not a sealed frame or the tag does
/// not verify, which is what a wrong key and a tampered file both look like.
pub fn open(key: &[u8; 32], sealed: &[u8]) -> Result<Vec<u8>> {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Nonce};
    let body = sealed
        .strip_prefix(SEAL_MAGIC.as_slice())
        .ok_or_else(|| AerieError::Crypto("this file is not a sealed frame".to_owned()))?;
    if body.len() <= 12 {
        return Err(AerieError::Crypto(
            "the sealed frame is too short".to_owned(),
        ));
    }
    let (nonce_bytes, ciphertext) = body.split_at(12);
    let cipher =
        Aes256Gcm::new_from_slice(key).map_err(|_| AerieError::Crypto("bad key".to_owned()))?;
    cipher
        .decrypt(Nonce::from_slice(nonce_bytes), ciphertext)
        .map_err(|_| AerieError::Crypto("the sealed frame does not open".to_owned()))
}

/// Takes one frame and keeps it only when `keep` is set.
///
/// # Errors
///
/// Returns what the backend returns, and [`AerieError::Storage`] when a kept frame
/// cannot be written.
pub fn take(
    capture: &dyn Capture,
    data_dir: &Path,
    retention: Retention,
    key: Option<&[u8; 32]>,
) -> Result<Taken> {
    let frame = capture.frame()?;
    let sha256 = aerie_core::hash::sha256_hex(&frame.png);
    let bytes = frame.png.len();
    if retention == Retention::Discard {
        return Ok(Taken {
            width: frame.width,
            height: frame.height,
            sha256,
            bytes,
            path: None,
            pruned: 0,
        });
    }
    // A frame that is kept at all is sealed. Keeping one in the clear is not an
    // option the command offers, because the pixels are the thing worth protecting.
    let Some(key) = key else {
        return Err(AerieError::Config(
            "keeping a frame needs this machine's identity: the frame is sealed with a key \
             derived from it, and there is no unambiguous key without one"
                .to_owned(),
        ));
    };
    let dir = match retention {
        Retention::Quarantine => data_dir.join("captures").join(QUARANTINE_DIR),
        _ => data_dir.join("captures"),
    };
    std::fs::create_dir_all(&dir)
        .map_err(|e| AerieError::Storage(format!("create the capture directory: {e}")))?;
    let pruned = prune(&dir)?;
    let path = dir.join(format!("{sha256}.{SEALED_EXTENSION}"));
    write_private(&path, &seal(key, &frame.png)?)?;
    Ok(Taken {
        width: frame.width,
        height: frame.height,
        sha256,
        bytes,
        path: Some(path),
        pruned,
    })
}

/// The directory a sensitive frame is held in, inside the capture directory.
pub const QUARANTINE_DIR: &str = "quarantine";

/// Empties the quarantine directory and returns how many frames went.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the directory cannot be read or a file cannot be
/// removed. The rule is that a purged frame is gone, so a removal that fails is an
/// error and not a silent skip.
pub fn purge(dir: &Path) -> Result<usize> {
    let quarantine = dir.join(QUARANTINE_DIR);
    let mut removed = 0;
    let entries = match std::fs::read_dir(&quarantine) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => {
            return Err(AerieError::Storage(format!(
                "read the quarantine directory: {error}"
            )));
        }
    };
    for entry in entries {
        let entry =
            entry.map_err(|e| AerieError::Storage(format!("read a quarantined frame: {e}")))?;
        let path = entry.path();
        if path.is_file() {
            std::fs::remove_file(&path)
                .map_err(|e| AerieError::Storage(format!("remove {}: {e}", path.display())))?;
            removed += 1;
        }
    }
    Ok(removed)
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
    // A quarantined frame has minutes, not a day, so the short life is applied to the
    // subdirectory as well as the day to this one.
    if dir.join(QUARANTINE_DIR).is_dir() {
        removed += purge_expired(&dir.join(QUARANTINE_DIR), QUARANTINE_FOR_SECS)?;
    }
    for entry in entries {
        let entry = entry.map_err(|e| AerieError::Storage(format!("read a capture: {e}")))?;
        let path = entry.path();
        if path.is_dir() {
            continue;
        }
        // A frame written by an older build is a `.png` and is pruned with the rest:
        // a retention rule that skips the files it does not recognise is not one.
        if !matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some(SEALED_EXTENSION | "png")
        ) {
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

/// Deletes the frames in one directory older than `lifetime` seconds.
fn purge_expired(dir: &Path, lifetime: i64) -> Result<usize> {
    let mut removed = 0;
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => {
            return Err(AerieError::Storage(format!(
                "read {}: {error}",
                dir.display()
            )));
        }
    };
    for entry in entries {
        let entry = entry.map_err(|e| AerieError::Storage(format!("read a frame: {e}")))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|data| data.modified()) else {
            continue;
        };
        let Ok(age) = modified.elapsed() else {
            continue;
        };
        if i64::try_from(age.as_secs()).unwrap_or(0) > lifetime {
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

/// Reads the screen, or one window, over X11.
#[cfg(unix)]
pub struct X11Capture {
    /// What to read.
    pub target: Target,
}

#[cfg(unix)]
impl X11Capture {
    /// Reads the whole screen.
    #[must_use]
    pub const fn screen() -> Self {
        Self {
            target: Target::Screen,
        }
    }
}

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
        // A window capture reads that window and nothing behind it. The screen itself is
        // the default because it is the one target that always exists.
        let window = match self.target {
            Target::Screen => None,
            Target::Window(id) => Some(id),
            Target::Active => Some(active_window(&connection, screen.root)?),
        };
        let (root, x, y, width, height) = match window {
            None => {
                let geometry = connection
                    .get_geometry(screen.root)
                    .map_err(|e| AerieError::Internal(format!("read the screen geometry: {e}")))?
                    .reply()
                    .map_err(|e| AerieError::Internal(format!("read the screen geometry: {e}")))?;
                (screen.root, 0, 0, geometry.width, geometry.height)
            }
            Some(window) => {
                let geometry = connection
                    .get_geometry(window)
                    .map_err(|e| AerieError::Internal(format!("read the window geometry: {e}")))?
                    .reply()
                    .map_err(|e| {
                        AerieError::NotFound(format!("window {window} does not exist: {e}"))
                    })?;
                if geometry.width == 0 || geometry.height == 0 {
                    return Err(AerieError::NotFound(format!(
                        "window {window} has no area to capture"
                    )));
                }
                // A window is read from the root at its own offset, because a window that
                // is partly off-screen has no content where it is not.
                (
                    screen.root,
                    geometry.x,
                    geometry.y,
                    geometry.width,
                    geometry.height,
                )
            }
        };
        let image = connection
            .get_image(ImageFormat::Z_PIXMAP, root, x, y, width, height, !0)
            .map_err(|e| AerieError::Internal(format!("read the screen: {e}")))?
            .reply()
            .map_err(|e| AerieError::Internal(format!("read the screen: {e}")))?;
        let pixels = usize::from(width) * usize::from(height);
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
            width,
            height,
            png: encode_png(width, height, &rgb)?,
        })
    }
}

/// Returns the window the window manager says is focused.
///
/// The property is the window manager's, so a display without one — Xvfb, or a bare
/// session — has nothing to report and says so rather than capturing the root window
/// and calling it the active one.
#[cfg(unix)]
fn active_window(connection: &impl x11rb::connection::Connection, root: u32) -> Result<u32> {
    use x11rb::protocol::xproto::ConnectionExt as _;
    let atom = connection
        .intern_atom(false, b"_NET_ACTIVE_WINDOW")
        .map_err(|e| AerieError::Internal(format!("ask for the property atom: {e}")))?
        .reply()
        .map_err(|e| AerieError::Internal(format!("ask for the property atom: {e}")))?
        .atom;
    let reply = connection
        .get_property(
            false,
            root,
            atom,
            x11rb::protocol::xproto::AtomEnum::WINDOW,
            0,
            1,
        )
        .map_err(|e| AerieError::Internal(format!("read the active window: {e}")))?
        .reply()
        .map_err(|e| AerieError::Internal(format!("read the active window: {e}")))?;
    let window = reply
        .value32()
        .and_then(|mut values| values.next())
        .filter(|window| *window != 0)
        .ok_or_else(|| {
            AerieError::Config(
                "no window manager reported an active window; name one with --window <id>"
                    .to_owned(),
            )
        })?;
    Ok(window)
}

/// A backend for a platform with no display protocol in this build.
#[cfg(not(unix))]
pub struct X11Capture;

#[cfg(not(unix))]
impl X11Capture {
    /// Reads the whole screen.
    #[must_use]
    pub const fn screen() -> Self {
        Self
    }
}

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

    /// A key for the tests, derived the way the command derives one.
    fn key() -> [u8; 32] {
        seal_key(&"a7".repeat(32), "m-1").unwrap()
    }

    #[test]
    fn a_frame_is_hashed_and_dropped_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let frame = black(4, 3);
        let expected = aerie_core::hash::sha256_hex(&frame.png);
        let taken = take(&Fixed(frame), dir.path(), Retention::Discard, Some(&key())).unwrap();
        assert_eq!(taken.sha256, expected);
        assert_eq!(taken.width, 4);
        assert_eq!(taken.path, None);
        assert!(
            std::fs::read_dir(dir.path()).unwrap().next().is_none(),
            "nothing may be written when nothing was asked for"
        );
    }

    #[test]
    fn keeping_writes_one_private_file_that_only_this_machine_opens() {
        let dir = tempfile::tempdir().unwrap();
        let frame = black(2, 2);
        let png = frame.png.clone();
        let taken = take(&Fixed(frame), dir.path(), Retention::Keep, Some(&key())).unwrap();
        let path = taken.path.expect("the frame was kept");
        assert_eq!(path.parent().unwrap(), dir.path().join("captures"));
        assert_eq!(
            path.extension().and_then(|ext| ext.to_str()),
            Some(SEALED_EXTENSION)
        );
        // The hash names the frame, and the plaintext is what the key opens.
        assert_eq!(aerie_core::hash::sha256_hex(&png), taken.sha256);
        let bytes = std::fs::read(&path).unwrap();
        assert_ne!(bytes, png, "the file on disk is not the PNG");
        assert_eq!(open(&key(), &bytes).unwrap(), png);
        // Another machine's key does not open it, and neither does a wrong one.
        let other = seal_key(&"b3".repeat(32), "m-1").unwrap();
        assert!(open(&other, &bytes).is_err());
        let another = seal_key(&"a7".repeat(32), "m-2").unwrap();
        assert!(
            open(&another, &bytes).is_err(),
            "the derivation is bound to the machine"
        );
        // A plaintext PNG from an older build is refused by name.
        assert!(open(&key(), &png).is_err());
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
        let sealed = captures.join(format!("old.{SEALED_EXTENSION}"));
        std::fs::write(&old, b"x").unwrap();
        std::fs::write(&sealed, b"y").unwrap();
        let when = std::time::SystemTime::now() - std::time::Duration::from_secs(60 * 60 * 25);
        filetime_set(&old, when);
        filetime_set(&sealed, when);
        let removed = prune(&captures).unwrap();
        assert_eq!(removed, 2, "a plaintext frame and a sealed one both go");
        assert!(!old.exists());
        assert!(!sealed.exists());
    }

    #[test]
    fn a_sensitive_frame_is_quarantined_and_purged() {
        let dir = tempfile::tempdir().unwrap();
        let taken = take(
            &Fixed(black(3, 2)),
            dir.path(),
            Retention::Quarantine,
            Some(&key()),
        )
        .unwrap();
        let path = taken.path.expect("the frame was quarantined");
        assert_eq!(
            path.parent()
                .unwrap()
                .file_name()
                .and_then(|name| name.to_str()),
            Some(QUARANTINE_DIR)
        );
        // A second frame stays, and a purge removes both.
        take(
            &Fixed(black(2, 2)),
            dir.path(),
            Retention::Quarantine,
            Some(&key()),
        )
        .unwrap();
        assert_eq!(purge(&dir.path().join("captures")).unwrap(), 2);
        assert_eq!(
            purge(&dir.path().join("captures")).unwrap(),
            0,
            "nothing is left"
        );
    }

    #[test]
    fn a_quarantined_frame_has_minutes_and_a_kept_one_has_a_day() {
        let dir = tempfile::tempdir().unwrap();
        let captures = dir.path().join("captures");
        let quarantine = captures.join(QUARANTINE_DIR);
        std::fs::create_dir_all(&quarantine).unwrap();
        let kept = captures.join(format!("kept.{SEALED_EXTENSION}"));
        let old_quarantined = quarantine.join(format!("held.{SEALED_EXTENSION}"));
        let fresh_quarantined = quarantine.join(format!("fresh.{SEALED_EXTENSION}"));
        for path in [&kept, &old_quarantined, &fresh_quarantined] {
            std::fs::write(path, b"x").unwrap();
        }
        // Twenty minutes old: gone from quarantine, still inside the day for a keep.
        let when = std::time::SystemTime::now() - std::time::Duration::from_secs(20 * 60);
        filetime_set(&old_quarantined, when);
        filetime_set(&kept, when);
        let removed = prune(&captures).unwrap();
        assert_eq!(removed, 1, "the old quarantined frame and nothing else");
        assert!(!old_quarantined.exists());
        assert!(kept.exists());
        assert!(fresh_quarantined.exists());
    }

    #[test]
    fn a_target_is_a_window_id_or_the_active_window() {
        assert_eq!(Target::parse("12345").unwrap(), Target::Window(12345));
        assert_eq!(Target::parse("active").unwrap(), Target::Active);
        assert_eq!(Target::parse(" ACTIVE ").unwrap(), Target::Active);
        assert!(Target::parse("root").is_err());
        assert!(Target::parse("").is_err());
    }

    #[test]
    fn keeping_without_a_key_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let error = match take(&Fixed(black(2, 2)), dir.path(), Retention::Keep, None) {
            Ok(_) => panic!("a frame without a key must not be kept"),
            Err(reason) => reason.to_string(),
        };
        assert!(error.contains("identity"), "{error}");
        assert!(
            std::fs::read_dir(dir.path()).unwrap().next().is_none(),
            "nothing was written"
        );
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
        let frame = X11Capture::screen()
            .frame()
            .expect("the virtual display is readable");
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

    /// Reads one window that this test creates.
    ///
    /// Gated the same way as the screen test: it runs only when `AERIE_CAPTURE_TEST` is
    /// set, because it puts a window on whatever display is in the environment.
    #[cfg(unix)]
    #[test]
    fn the_x11_backend_reads_one_window_and_not_the_screen() {
        if std::env::var_os("AERIE_CAPTURE_TEST").is_none() || std::env::var_os("DISPLAY").is_none()
        {
            return;
        }
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{ConnectionExt as _, CreateWindowAux, WindowClass};
        let (connection, screen_number) = x11rb::connect(None).unwrap();
        let screen = &connection.setup().roots[screen_number];
        let window = connection.generate_id().unwrap();
        connection
            .create_window(
                x11rb::COPY_FROM_PARENT as u8,
                window,
                screen.root,
                10,
                20,
                64,
                48,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().background_pixel(0xff_00_00),
            )
            .unwrap();
        connection.map_window(window).unwrap();
        connection.flush().unwrap();
        // A mapped window is not necessarily drawn yet.
        for _ in 0..50 {
            let geometry = connection.get_geometry(window).unwrap().reply().unwrap();
            if geometry.width == 64 && geometry.height == 48 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let frame = X11Capture {
            target: Target::Window(window),
        }
        .frame()
        .expect("the window is readable");
        assert_eq!(
            (frame.width, frame.height),
            (64, 48),
            "the window, not the screen"
        );
        let decoder = png::Decoder::new(std::io::Cursor::new(&frame.png));
        let mut reader = decoder.read_info().unwrap();
        let mut buffer = vec![0u8; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buffer).unwrap();
        assert_eq!((info.width, info.height), (64, 48));
        // The window was given a red background, so the frame is not the black root.
        assert!(
            buffer[..info.buffer_size()]
                .chunks_exact(3)
                .any(|pixel| pixel[0] > 200),
            "the window's own pixels are in the frame"
        );
        // A window that does not exist is refused by name rather than captured empty.
        let error = match (X11Capture {
            target: Target::Window(window + 1),
        })
        .frame()
        {
            Ok(_) => panic!("a window that does not exist must not produce a frame"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("does not exist"), "{error}");
        // A display with no window manager has no active window to report.
        let error = match (X11Capture {
            target: Target::Active,
        })
        .frame()
        {
            Ok(_) => panic!("an active window is not known without a window manager"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("--window"), "{error}");
        // The window is removed again: the screen test asserts that the root window is
        // black, and a mapped window would be part of the screen.
        connection.destroy_window(window).unwrap();
        connection.flush().unwrap();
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
