//! Verifying a downloaded artefact against a checksum file.
//!
//! The installer refuses to install a binary whose hash is not the hash that the
//! release published. The checksum file is the ordinary GNU form, one line of
//! `<hex>  <name>`, which is what `sha256sum` writes and what a release page
//! carries.
//!
//! A signature is stronger than a hash, and a hash from the same host as the
//! artefact proves only that the download is not corrupt. Signature
//! verification lands with the release pipeline; this module says so in its
//! error text rather than implying more than it checks.

use std::path::{Path, PathBuf};

use aerie_core::{AerieError, Result};

/// One line of a checksum file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    /// The lowercase hex digest.
    pub digest: String,
    /// The file name as the line gives it.
    pub name: String,
}

/// The result of a verification.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Verified {
    /// The file that was checked.
    pub path: PathBuf,
    /// The digest in the checksum file.
    pub expected: String,
    /// The digest of the file on disk.
    pub actual: String,
}

/// Parses a checksum file.
///
/// Lines that are empty or start with `#` are skipped. A malformed line is an
/// error, because a checksum file that half-parses is a checksum file that can
/// hide a missing artefact.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when a line is not `<hex>  <name>`.
pub fn parse_sums(text: &str) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let digest = parts.next().unwrap_or_default();
        let name = parts.next().unwrap_or_default().trim_start();
        let name = name.strip_prefix('*').unwrap_or(name);
        let digest_ok = digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit());
        if !digest_ok || name.is_empty() {
            return Err(AerieError::Invalid(format!(
                "line {} of the checksum file is not `<hex>  <name>`: {line}",
                number + 1
            )));
        }
        entries.push(Entry {
            digest: digest.to_ascii_lowercase(),
            name: name.to_owned(),
        });
    }
    if entries.is_empty() {
        return Err(AerieError::Invalid(
            "the checksum file holds no entry".to_owned(),
        ));
    }
    Ok(entries)
}

/// Returns the entry that names a file, comparing the base name.
#[must_use]
pub fn find<'a>(entries: &'a [Entry], path: &Path) -> Option<&'a Entry> {
    let name = path.file_name()?.to_string_lossy();
    entries
        .iter()
        .find(|entry| entry.name == name || entry.name.ends_with(&format!("/{name}")))
}

/// Verifies a file against a checksum file.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the file has no entry, and
/// [`AerieError::Integrity`] when the digests differ.
pub fn verify(path: &Path, sums: &Path) -> Result<Verified> {
    let text = std::fs::read_to_string(sums)
        .map_err(|e| AerieError::Config(format!("read {}: {e}", sums.display())))?;
    let entries = parse_sums(&text)?;
    let entry = find(&entries, path).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{} is not named in {}; a file without an entry cannot be verified",
            path.display(),
            sums.display()
        ))
    })?;
    let actual = aerie_core::hash::sha256_file_hex(path)?;
    if actual != entry.digest {
        return Err(AerieError::Integrity(format!(
            "{} hashes to {actual}, and {} names {}. Do not install it",
            path.display(),
            sums.display(),
            entry.digest
        )));
    }
    Ok(Verified {
        path: path.to_path_buf(),
        expected: entry.digest.clone(),
        actual,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn workspace() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn a_gnu_line_parses() {
        let entries = parse_sums(&format!("{DIGEST}  aerie.deb\n")).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "aerie.deb");
    }

    #[test]
    fn a_binary_marker_and_a_path_both_parse() {
        let entries =
            parse_sums(&format!("{DIGEST} *aerie.deb\n{DIGEST}  dist/aerie.rpm\n")).unwrap();
        assert_eq!(entries[0].name, "aerie.deb");
        assert_eq!(entries[1].name, "dist/aerie.rpm");
    }

    #[test]
    fn comments_and_blank_lines_are_skipped() {
        let entries = parse_sums(&format!("# a comment\n\n{DIGEST}  aerie.deb\n")).unwrap();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn a_malformed_line_is_refused() {
        assert!(parse_sums("aerrie.deb\n").is_err());
        assert!(parse_sums(&format!("{DIGEST}\n")).is_err());
        assert!(parse_sums("").is_err());
    }

    #[test]
    fn a_matching_file_verifies() {
        let dir = workspace();
        let file = dir.path().join("aerie.deb");
        std::fs::write(&file, b"abc").unwrap();
        let sums = dir.path().join("SHA256SUMS");
        std::fs::write(&sums, format!("{DIGEST}  aerie.deb\n")).unwrap();
        let verified = verify(&file, &sums).unwrap();
        assert_eq!(verified.actual, DIGEST);
    }

    #[test]
    fn a_changed_file_is_refused() {
        let dir = workspace();
        let file = dir.path().join("aerie.deb");
        std::fs::write(&file, b"tampered").unwrap();
        let sums = dir.path().join("SHA256SUMS");
        std::fs::write(&sums, format!("{DIGEST}  aerie.deb\n")).unwrap();
        let error = verify(&file, &sums).unwrap_err();
        assert_eq!(error.code(), "integrity");
    }

    #[test]
    fn a_file_without_an_entry_is_refused() {
        let dir = workspace();
        let file = dir.path().join("aerie.deb");
        std::fs::write(&file, b"abc").unwrap();
        let sums = dir.path().join("SHA256SUMS");
        std::fs::write(&sums, format!("{DIGEST}  other.deb\n")).unwrap();
        assert!(verify(&file, &sums).is_err());
    }

    #[test]
    fn a_path_in_the_checksum_file_matches_the_base_name() {
        let dir = workspace();
        let file = dir.path().join("aerie.deb");
        std::fs::write(&file, b"abc").unwrap();
        let sums = dir.path().join("SHA256SUMS");
        std::fs::write(&sums, format!("{DIGEST}  dist/aerie.deb\n")).unwrap();
        assert!(verify(&file, &sums).is_ok());
    }
}
