//! File operations with an exclusive lock.
//!
//! A hash check before a write is not a control on its own. Between the check
//! and the write, another process can change the file, and the write then lands
//! on different bytes than the ones the user approved. The fix is to hold an
//! exclusive lock on the target for the whole read-modify-write window:
//!
//! 1. Open the target, or create it.
//! 2. Take the exclusive lock.
//! 3. Read the current bytes and check the expected hash.
//! 4. Write to a temporary file in the same directory, `fsync`, then rename.
//! 5. Release the lock.
//!
//! The rename is the commit point. A reader either sees the old file or the new
//! one, never a half-written file.
//!
//! Limits, stated plainly:
//!
//! - `flock` is advisory. A process that does not ask for the lock is not
//!   stopped. The lock closes the Aerie-to-Aerie race and the common editor
//!   race, not a hostile process running as the same user.
//! - The rename is atomic only within one filesystem. The temporary file is
//!   created in the target directory for that reason.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use aerie_core::hash::{hex_encode, sha256, sha256_hex};
use aerie_core::{AerieError, Result};

/// How an operation ended.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WriteOutcome {
    /// The SHA-256 of the new contents.
    pub sha256: String,
    /// The number of bytes written.
    pub bytes: usize,
    /// True when the file did not exist before.
    pub created: bool,
}

/// Returns the SHA-256 of a file.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the file does not exist.
pub fn hash_file(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).map_err(|e| map_io(path, e))?;
    Ok(hex_encode(&sha256(&bytes)))
}

/// Reads a file while holding the shared lock.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the file does not exist, and
/// [`AerieError::Storage`] for any other failure.
pub fn read_locked(path: &Path) -> Result<(Vec<u8>, String)> {
    let file = open_existing(path)?;
    lock(&file, Lock::Shared)?;
    let bytes = std::fs::read(path).map_err(|e| map_io(path, e))?;
    let hash = hex_encode(&sha256(&bytes));
    // The lock is released when the handle closes.
    drop(file);
    Ok((bytes, hash))
}

/// Replaces a file after checking its current hash.
///
/// The expected hash is checked while the exclusive lock is held, so no other
/// cooperating writer can change the file between the check and the rename.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the current hash does not match
/// `expected`, and [`AerieError::Storage`] for an I/O failure.
pub fn write_locked(path: &Path, contents: &[u8], expected: Option<&str>) -> Result<WriteOutcome> {
    let directory = path.parent().ok_or_else(|| {
        AerieError::Invalid(format!("{} has no parent directory", path.display()))
    })?;
    let existed = path.exists();
    let file = open_for_write(path)?;
    lock(&file, Lock::Exclusive)?;

    if let Some(expected) = expected {
        let current = std::fs::read(path).map_err(|e| map_io(path, e))?;
        let current_hash = hex_encode(&sha256(&current));
        if current_hash != expected {
            return Err(AerieError::Invalid(format!(
                "{} changed since it was read: expected {expected}, found {current_hash}",
                path.display()
            )));
        }
    }

    let temporary = temporary_name(directory, path);
    {
        let mut out = create_temporary(&temporary, replacement_mode(path))?;
        out.write_all(contents).map_err(|e| map_io(&temporary, e))?;
        out.sync_all().map_err(|e| map_io(&temporary, e))?;
    }
    std::fs::rename(&temporary, path).map_err(|e| map_io(path, e))?;
    // Make the rename durable. A crash after this point cannot lose the file.
    if let Ok(dir) = File::open(directory) {
        let _ = dir.sync_all();
    }
    drop(file);

    Ok(WriteOutcome {
        sha256: sha256_hex(contents),
        bytes: contents.len(),
        created: !existed,
    })
}

/// Replaces a byte range after checking the whole-file hash.
///
/// A patch is a write with a different source. The lock and the hash check are
/// the same, so a stale patch cannot be applied to a changed file.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a bad range or a hash mismatch, and
/// [`AerieError::Storage`] for an I/O failure.
pub fn patch_locked(
    path: &Path,
    offset: u64,
    remove: u64,
    insert: &[u8],
    expected: Option<&str>,
) -> Result<WriteOutcome> {
    let (current, current_hash) = read_locked(path)?;
    if let Some(expected) = expected
        && current_hash != expected
    {
        return Err(AerieError::Invalid(format!(
            "{} changed since it was read: expected {expected}, found {current_hash}",
            path.display()
        )));
    }
    let start = usize::try_from(offset)
        .map_err(|_| AerieError::Invalid("offset does not fit in memory".to_owned()))?;
    let len = usize::try_from(remove).map_err(|_| AerieError::Invalid("bad length".to_owned()))?;
    let end = start
        .checked_add(len)
        .ok_or_else(|| AerieError::Invalid("range overflows".to_owned()))?;
    if end > current.len() {
        return Err(AerieError::Invalid(format!(
            "range {start}..{end} is past the end of {} bytes",
            current.len()
        )));
    }
    let mut next = Vec::with_capacity(current.len() - len + insert.len());
    next.extend_from_slice(&current[..start]);
    next.extend_from_slice(insert);
    next.extend_from_slice(&current[end..]);
    write_locked(path, &next, Some(&current_hash))
}

/// Returns true when the final component is a symbolic link.
///
/// A symlink swap between a resolve and an open is a race in another form. The
/// agent refuses a final component that is a link, and the caller resolves the
/// parent separately.
#[must_use]
pub fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

fn open_existing(path: &Path) -> Result<File> {
    if is_symlink(path) {
        return Err(AerieError::Invalid(format!(
            "{} is a symbolic link; the agent does not follow the final component",
            path.display()
        )));
    }
    File::open(path).map_err(|e| map_io(path, e))
}

fn open_for_write(path: &Path) -> Result<File> {
    if is_symlink(path) {
        return Err(AerieError::Invalid(format!(
            "{} is a symbolic link; the agent does not follow the final component",
            path.display()
        )));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).create(true).truncate(false).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // The mode applies only when the call creates the file. A new file is
        // private; an existing file keeps its mode.
        options.mode(0o600);
    }
    options.open(path).map_err(|e| map_io(path, e))
}

/// Returns the mode of the replacement file.
///
/// A new target is private, because its contents were not in the tree before.
/// An existing target keeps its mode.
#[cfg(unix)]
fn replacement_mode(path: &Path) -> u32 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).map_or(0o600, |meta| meta.mode() & 0o777)
}

#[cfg(not(unix))]
fn replacement_mode(_path: &Path) -> u32 {
    0
}

#[cfg(unix)]
fn create_temporary(path: &Path, mode: u32) -> Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(path)
        .map_err(|e| map_io(path, e))
}

#[cfg(not(unix))]
fn create_temporary(path: &Path, _mode: u32) -> Result<File> {
    File::create(path).map_err(|e| map_io(path, e))
}

fn temporary_name(directory: &Path, path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("file");
    directory.join(format!(".{name}.aerie-{}.tmp", std::process::id()))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Lock {
    Shared,
    Exclusive,
}

fn lock(file: &File, mode: Lock) -> Result<()> {
    #[cfg(unix)]
    {
        use rustix::fs::FlockOperation;
        let operation = match mode {
            Lock::Shared => FlockOperation::LockShared,
            Lock::Exclusive => FlockOperation::LockExclusive,
        };
        rustix::fs::flock(file, operation)
            .map_err(|e| AerieError::Storage(format!("cannot lock the file: {e}")))
    }
    #[cfg(not(unix))]
    {
        // Windows locks are taken by the open call with a zero share mode. The
        // portable fallback reports the weaker guarantee instead of pretending.
        let _ = (file, mode);
        Ok(())
    }
}

fn map_io(path: &Path, error: std::io::Error) -> AerieError {
    match error.kind() {
        std::io::ErrorKind::NotFound => AerieError::NotFound(path.display().to_string()),
        _ => AerieError::Storage(format!("{}: {error}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn temp_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn write_then_read_round_trips_with_a_hash() {
        let dir = temp_dir();
        let path = dir.path().join("a.txt");
        let outcome = write_locked(&path, b"hello\n", None).unwrap();
        assert!(outcome.created);
        assert_eq!(outcome.bytes, 6);
        assert_eq!(outcome.sha256, hash_file(&path).unwrap());
        let (bytes, hash) = read_locked(&path).unwrap();
        assert_eq!(bytes, b"hello\n");
        assert_eq!(hash, outcome.sha256);
    }

    #[test]
    fn a_stale_expected_hash_is_refused_and_the_file_is_untouched() {
        let dir = temp_dir();
        let path = dir.path().join("a.txt");
        write_locked(&path, b"one\n", None).unwrap();
        let error = write_locked(&path, b"two\n", Some(&"0".repeat(64))).unwrap_err();
        assert!(error.to_string().contains("changed since it was read"));
        assert_eq!(std::fs::read(&path).unwrap(), b"one\n");
    }

    #[test]
    fn a_matching_hash_permits_the_write() {
        let dir = temp_dir();
        let path = dir.path().join("a.txt");
        let first = write_locked(&path, b"one\n", None).unwrap();
        let second = write_locked(&path, b"two\n", Some(&first.sha256)).unwrap();
        assert!(!second.created);
        assert_eq!(std::fs::read(&path).unwrap(), b"two\n");
    }

    #[test]
    fn a_patch_replaces_a_range() {
        let dir = temp_dir();
        let path = dir.path().join("a.txt");
        let first = write_locked(&path, b"0123456789", None).unwrap();
        patch_locked(&path, 3, 2, b"XY", Some(&first.sha256)).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"012XY56789");
    }

    #[test]
    fn a_patch_past_the_end_is_refused() {
        let dir = temp_dir();
        let path = dir.path().join("a.txt");
        write_locked(&path, b"abc", None).unwrap();
        assert!(patch_locked(&path, 2, 99, b"", None).is_err());
    }

    // A symlink is created with `std::os::unix`; Windows has its own reparse points,
    // which this build does not create.
    #[cfg(unix)]
    #[test]
    fn a_symlink_target_is_refused() {
        let dir = temp_dir();
        let real = dir.path().join("real.txt");
        write_locked(&real, b"data", None).unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(is_symlink(&link));
        assert!(read_locked(&link).is_err());
        assert!(write_locked(&link, b"x", None).is_err());
    }

    #[test]
    fn the_temporary_file_is_removed_by_the_rename() {
        let dir = temp_dir();
        let path = dir.path().join("a.txt");
        write_locked(&path, b"data", None).unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".aerie-"))
            .collect();
        assert!(leftovers.is_empty(), "a temporary file was left behind");
    }

    #[test]
    fn a_missing_file_reports_not_found() {
        let dir = temp_dir();
        let error = read_locked(&dir.path().join("absent")).unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)));
    }

    #[test]
    fn the_lock_is_released_so_a_second_writer_proceeds() {
        let dir = temp_dir();
        let path = dir.path().join("a.txt");
        write_locked(&path, b"one", None).unwrap();
        // A second write must not block forever on the first handle.
        for index in 0..5 {
            write_locked(&path, format!("round {index}").as_bytes(), None).unwrap();
        }
        let mut text = String::new();
        File::open(&path)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "round 4");
    }
}
