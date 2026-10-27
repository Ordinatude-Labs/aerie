//! The guard for the working directory and the file paths of a job.
//!
//! A job may only run and write inside the roots that the config allows. The
//! guard canonicalises both sides of the comparison, so a symlink or a `..`
//! part cannot leave a root. The comparison is by path component, so the root
//! `/srv/app` does not allow the sibling `/srv/app2`.
//!
//! The guard fails closed. An empty root list refuses every path and names the
//! config field that must be set, because a machine with no root has nothing it
//! may run.

use std::path::{Path, PathBuf};

use aerie_core::{AerieError, Result};

/// Checks that a working directory is inside an allowed root.
///
/// The directory must exist. The guard resolves it with
/// [`std::fs::canonicalize`], and then compares it with the resolved roots by
/// path component.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the directory does not exist or cannot
/// be resolved, [`AerieError::Config`] when a root cannot be resolved, and
/// [`AerieError::PolicyDenied`] when the directory is outside every root or the
/// root list is empty.
pub fn check_cwd(cwd: &str, roots: &[String]) -> Result<()> {
    // A relative directory resolves against the daemon's own working directory,
    // so the same job would run somewhere different on every machine and could
    // land outside the roots through no fault of the caller. Refuse it and say
    // what to send instead.
    if !Path::new(cwd).is_absolute() {
        return Err(AerieError::PolicyDenied(format!(
            "the job working directory {cwd} is relative; send an absolute path inside an \
             allowed root, because a relative one resolves against the agent's own directory"
        )));
    }
    let resolved = std::fs::canonicalize(cwd).map_err(|error| {
        AerieError::Invalid(format!(
            "the job working directory {cwd} does not exist: {error}"
        ))
    })?;
    let roots = canonical_roots(roots)?;
    if roots.iter().any(|root| resolved.starts_with(root)) {
        return Ok(());
    }
    Err(AerieError::PolicyDenied(format!(
        "the job working directory {} is outside the allowed roots: {}",
        resolved.display(),
        display_roots(&roots)
    )))
}

/// Checks that a file path is inside an allowed root.
///
/// A path that does not exist yet is allowed when its parent resolves inside a
/// root, because that is the case that a write needs. A link that does not
/// resolve is refused, so a write cannot follow it to an outside target.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when a root cannot be resolved, and
/// [`AerieError::PolicyDenied`] when the path, or the parent of a new path, is
/// outside every root or the root list is empty. Returns [`AerieError::Invalid`]
/// when the path exists but cannot be resolved for another reason.
pub fn check_path(path: &str, roots: &[String]) -> Result<()> {
    let roots = canonical_roots(roots)?;
    let path = Path::new(path);
    let resolved = match std::fs::canonicalize(path) {
        Ok(resolved) => resolved,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if std::fs::symlink_metadata(path).is_ok() {
                return Err(AerieError::PolicyDenied(format!(
                    "the path {} is a link that does not resolve",
                    path.display()
                )));
            }
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            std::fs::canonicalize(parent).map_err(|error| {
                AerieError::PolicyDenied(format!(
                    "the parent of the path {} is outside the allowed roots: {}",
                    path.display(),
                    error
                ))
            })?
        }
        Err(error) => {
            return Err(AerieError::Invalid(format!(
                "the path {} cannot be resolved: {error}",
                path.display()
            )));
        }
    };
    if roots.iter().any(|root| resolved.starts_with(root)) {
        return Ok(());
    }
    Err(AerieError::PolicyDenied(format!(
        "the path {} is outside the allowed roots: {}",
        resolved.display(),
        display_roots(&roots)
    )))
}

/// Resolves every root once, and refuses an empty list.
fn canonical_roots(roots: &[String]) -> Result<Vec<PathBuf>> {
    if roots.is_empty() {
        return Err(AerieError::PolicyDenied(
            "the config must set `allowed_roots`; an empty list refuses every path".to_owned(),
        ));
    }
    roots
        .iter()
        .map(|root| {
            std::fs::canonicalize(root).map_err(|error| {
                AerieError::Config(format!(
                    "the allowed root {root} cannot be resolved: {error}"
                ))
            })
        })
        .collect()
}

/// Formats the resolved roots for a refusal message.
fn display_roots(roots: &[PathBuf]) -> String {
    roots
        .iter()
        .map(|root| root.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use tempfile::TempDir;

    use super::{check_cwd, check_path};
    use aerie_core::AerieError;

    fn roots(dir: &TempDir) -> Vec<String> {
        vec![dir.path().to_string_lossy().into_owned()]
    }

    fn text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn a_path_inside_a_root_passes() {
        let root = TempDir::new().unwrap();
        let inside = root.path().join("project");
        fs::create_dir(&inside).unwrap();
        let roots = roots(&root);
        check_cwd(&text(&inside), &roots).unwrap();
        check_path(&text(&inside), &roots).unwrap();
    }

    #[test]
    fn a_relative_working_directory_is_refused_by_name() {
        // A relative directory would resolve against the daemon's own working
        // directory, so the same job would run somewhere else on another machine.
        let root = TempDir::new().unwrap();
        let roots = roots(&root);
        let error = check_cwd(".", &roots).unwrap_err();
        assert!(
            error.message().contains("relative"),
            "the refusal must name the reason: {}",
            error.message()
        );
        assert!(matches!(error, AerieError::PolicyDenied(_)));
    }

    #[test]
    fn a_sibling_with_a_shared_prefix_is_refused() {
        let parent = TempDir::new().unwrap();
        let root = parent.path().join("app");
        let sibling = parent.path().join("app2");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&sibling).unwrap();
        let roots = vec![text(&root)];

        assert!(matches!(
            check_cwd(&text(&sibling), &roots),
            Err(AerieError::PolicyDenied(_))
        ));
        assert!(matches!(
            check_path(&text(&sibling), &roots),
            Err(AerieError::PolicyDenied(_))
        ));
    }

    #[test]
    fn a_parent_part_cannot_escape() {
        let parent = TempDir::new().unwrap();
        let root = parent.path().join("app");
        let outside = parent.path().join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        let roots = vec![text(&root)];
        let escaping = root.join("..").join("outside");

        assert!(matches!(
            check_cwd(&text(&escaping), &roots),
            Err(AerieError::PolicyDenied(_))
        ));
        assert!(matches!(
            check_path(&text(&escaping), &roots),
            Err(AerieError::PolicyDenied(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_that_points_outside_is_refused() {
        use std::os::unix::fs::symlink;

        let parent = TempDir::new().unwrap();
        let root = parent.path().join("app");
        let outside = parent.path().join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "secret").unwrap();
        let link = root.join("link");
        symlink(&outside, &link).unwrap();
        let file_link = root.join("file-link");
        symlink(outside.join("secret.txt"), &file_link).unwrap();
        let roots = vec![text(&root)];

        assert!(matches!(
            check_cwd(&text(&link), &roots),
            Err(AerieError::PolicyDenied(_))
        ));
        assert!(matches!(
            check_path(&text(&link), &roots),
            Err(AerieError::PolicyDenied(_))
        ));
        assert!(matches!(
            check_path(&text(&file_link), &roots),
            Err(AerieError::PolicyDenied(_))
        ));
    }

    #[test]
    fn an_empty_root_list_refuses() {
        let root = TempDir::new().unwrap();
        let inward = root.path().join("inside");
        fs::create_dir(&inward).unwrap();

        for result in [
            check_cwd(&text(&inward), &[]),
            check_path(&text(&inward), &[]),
        ] {
            match result {
                Err(AerieError::PolicyDenied(message)) => {
                    assert!(message.contains("allowed_roots"));
                }
                other => panic!("expected a policy refusal, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_write_path_inside_a_root_passes() {
        let root = TempDir::new().unwrap();
        let new_file = root.path().join("new-file.txt");
        assert!(!new_file.exists());
        check_path(&text(&new_file), &roots(&root)).unwrap();
    }

    #[test]
    fn a_missing_cwd_is_invalid() {
        let root = TempDir::new().unwrap();
        let missing = root.path().join("missing");

        assert!(matches!(
            check_cwd(&text(&missing), &roots(&root)),
            Err(AerieError::Invalid(_))
        ));
    }

    #[test]
    fn a_root_that_cannot_be_resolved_is_a_config_error() {
        let root = TempDir::new().unwrap();
        let missing = root.path().join("missing-root");
        let roots = vec![text(&missing)];

        assert!(matches!(
            check_cwd(&text(root.path()), &roots),
            Err(AerieError::Config(_))
        ));
        assert!(matches!(
            check_path(&text(root.path()), &roots),
            Err(AerieError::Config(_))
        ));
    }
}
