//! Path containment and the protected lists.
//!
//! The checks are lexical. They do not touch the filesystem, so they work
//! before the agent opens a file. The agent repeats the check after it resolves
//! a symbolic link.

use std::path::{Component, Path, PathBuf};

use aerie_core::{AerieError, Result};

/// Paths that hold credentials. A job cannot read them without an approval.
pub const PROTECTED_PATHS: &[&str] = &[
    "~/.ssh",
    "~/.gnupg",
    "~/.aws",
    "~/.azure",
    "~/.config/gcloud",
    "~/.config/aerie",
    "~/.kube",
    "~/.docker/config.json",
    "~/.config/gh",
    "~/.password-store",
    "~/.netrc",
    "/etc/shadow",
    "/etc/gshadow",
    "/etc/sudoers",
    "/etc/sudoers.d",
    "/var/lib/aerie",
    "/etc/aerie",
    "/var/db/sudo",
    "id_rsa",
    "id_ed25519",
    ".pem",
    ".env",
    // A browser profile holds the cookie jar and the saved passwords. The jar
    // is a session credential for every site the user is signed in to, so a
    // read of it is a credential read and not a reading of history.
    "~/.mozilla/firefox",
    "~/.config/google-chrome",
    "~/.config/chromium",
    "~/.config/BraveSoftware",
    "~/Library/Application Support/Google/Chrome",
    "~/Library/Application Support/Firefox",
    "Cookies",
    "Login Data",
    "logins.json",
];

/// Paths that start code at boot, at login, or at service start.
///
/// A change here is a persistence change. It is R3 and needs an approval for
/// the exact diff.
pub const PERSISTENCE_PATHS: &[&str] = &[
    "/etc/cron.d",
    "/etc/crontab",
    "/var/spool/cron",
    "/etc/systemd/system",
    "/lib/systemd/system",
    "/usr/lib/systemd/system",
    "/etc/init.d",
    "/etc/rc.local",
    "/etc/rc.d",
    "/Library/LaunchAgents",
    "/Library/LaunchDaemons",
    "~/.config/systemd/user",
    "~/.config/autostart",
    "~/.ssh/authorized_keys",
    "~/.bashrc",
    "~/.bash_profile",
    "~/.profile",
    "~/.zshrc",
    "~/.config/fish/config.fish",
];

/// Normalizes a path without touching the filesystem.
///
/// The function removes `.` components and folds `..` where it can. It refuses
/// a path that climbs above its start, and it refuses a NUL byte.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a NUL byte or an escaping `..`.
pub fn normalize(path: &str) -> Result<PathBuf> {
    if path.contains('\0') {
        return Err(AerieError::Invalid("path holds a NUL byte".to_owned()));
    }
    let mut parts: Vec<Component<'_>> = Vec::new();
    let mut depth = 0i32;
    let mut rooted = false;
    for component in Path::new(path).components() {
        match component {
            Component::Prefix(prefix) => {
                parts.push(Component::Prefix(prefix));
            }
            Component::RootDir => {
                rooted = true;
                parts.push(Component::RootDir);
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return Err(AerieError::Invalid(format!(
                        "path escapes its start: {path}"
                    )));
                }
                depth -= 1;
                parts.pop();
            }
            Component::Normal(name) => {
                depth += 1;
                parts.push(Component::Normal(name));
            }
        }
    }
    let mut out = PathBuf::new();
    for part in parts {
        out.push(part.as_os_str());
    }
    if out.as_os_str().is_empty() {
        if rooted {
            out.push(std::path::MAIN_SEPARATOR.to_string());
        } else {
            out.push(".");
        }
    }
    Ok(out)
}

/// Returns true when `path` is inside `root` or is `root`.
#[must_use]
pub fn is_inside(root: &Path, path: &Path) -> bool {
    path == root || path.starts_with(root)
}

/// Returns true when `path` is inside any of the roots.
#[must_use]
pub fn is_inside_any(roots: &[PathBuf], path: &Path) -> bool {
    roots.iter().any(|root| is_inside(root, path))
}

/// Returns true when the path is in the protected list or matches an extra
/// entry.
#[must_use]
pub fn is_protected(path: &Path, extra: &[String]) -> bool {
    matches_any(PROTECTED_PATHS, path) || extra.iter().any(|entry| matches_one(entry, path))
}

/// Returns true when the path is in the persistence list.
#[must_use]
pub fn is_persistence(path: &Path) -> bool {
    matches_any(PERSISTENCE_PATHS, path)
}

/// Returns the protected entries that match the path.
///
/// The UI shows the match, so the user knows why the action was refused.
#[must_use]
pub fn protected_matches(path: &Path) -> Vec<&'static str> {
    PROTECTED_PATHS
        .iter()
        .copied()
        .filter(|entry| matches_one(entry, path))
        .collect()
}

fn matches_any(entries: &[&'static str], path: &Path) -> bool {
    entries.iter().any(|entry| matches_one(entry, path))
}

fn matches_one(entry: &str, path: &Path) -> bool {
    if let Some(entry_path) = entry.strip_prefix("~/") {
        // A home-relative entry matches the same tail under any home directory. The
        // comparison walks components and not the rendered string: on Windows a path
        // renders with backslashes, so a `contains("/.aws")` check never matched there
        // and a credential read was classified R0 - a policy that failed open on a
        // platform rather than refusing.
        let wanted: Vec<&str> = entry_path.split('/').collect();
        let parts: Vec<String> = path
            .components()
            .filter_map(|component| match component {
                Component::Normal(name) => name.to_str().map(str::to_owned),
                _ => None,
            })
            .collect();
        return !wanted.is_empty()
            && parts.len() >= wanted.len()
            && parts
                .windows(wanted.len())
                .any(|window| window.iter().zip(&wanted).all(|(part, want)| part == want));
    }
    if !entry.contains('/') {
        // A bare entry names a file or an extension: `id_rsa`, `.pem`, `.env`.
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        if entry.starts_with('.') {
            return name == entry || name.ends_with(entry);
        }
        return name == entry;
    }
    path == Path::new(entry) || path.starts_with(Path::new(entry))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_home_entry_matches_on_components_and_not_on_a_separator() {
        // The check compares components, so it does not depend on how a platform
        // renders a path. `.awsX` is not `.aws`, which the substring version would have
        // accepted.
        assert!(is_protected(
            Path::new("/home/u/.aws/credentials"),
            &[]
        ));
        assert!(!is_protected(
            Path::new("/home/u/.awsX/credentials"),
            &[]
        ));
        assert!(is_protected(Path::new("/root/.ssh/id_ed25519"), &[]));
    }

    #[test]
    fn normalize_folds_dot_and_parent() {
        assert_eq!(
            normalize("/srv/app/./src/../Cargo.toml").unwrap(),
            Path::new("/srv/app/Cargo.toml")
        );
        assert_eq!(normalize("a/b/../c").unwrap(), Path::new("a/c"));
        assert_eq!(normalize(".").unwrap(), Path::new("."));
        assert_eq!(normalize("/").unwrap(), Path::new("/"));
    }

    #[test]
    fn normalize_refuses_escape() {
        assert!(normalize("../etc/passwd").is_err());
        assert!(normalize("/../etc/passwd").is_err());
        assert_eq!(
            normalize("/srv/app/../../etc/passwd").unwrap(),
            Path::new("/etc/passwd"),
            "an absolute path may leave a root; the containment check catches it"
        );
        assert!(normalize("/srv/app/..").is_ok());
    }

    #[test]
    fn normalize_refuses_nul() {
        assert!(normalize("/tmp/a\0b").is_err());
    }

    #[test]
    fn containment_is_strict_at_the_boundary() {
        let root = Path::new("/srv/app");
        assert!(is_inside(root, Path::new("/srv/app")));
        assert!(is_inside(root, Path::new("/srv/app/src/main.rs")));
        assert!(!is_inside(root, Path::new("/srv/application")));
        assert!(!is_inside(root, Path::new("/srv")));
    }

    #[test]
    fn protected_paths_match() {
        assert!(is_protected(Path::new("/etc/shadow"), &[]));
        assert!(is_protected(Path::new("/home/u/.ssh/id_ed25519"), &[]));
        assert!(is_protected(Path::new("/var/lib/aerie/master.key"), &[]));
        assert!(!is_protected(Path::new("/srv/app/src/main.rs"), &[]));
        assert!(!is_protected(Path::new("/etc/hostname"), &[]));
    }

    #[test]
    fn a_browser_profile_is_a_credential_store() {
        // The cookie jar is a session credential for every signed-in site, so a
        // read of it is a credential read.
        for path in [
            "/home/u/.mozilla/firefox/abc.default/cookies.sqlite",
            "/home/u/.config/google-chrome/Default/Cookies",
            "/home/u/.config/chromium/Default/Login Data",
        ] {
            assert!(is_protected(Path::new(path), &[]), "{path}");
        }
        assert!(!is_protected(
            Path::new("/home/u/.config/nvim/init.lua"),
            &[]
        ));
    }

    #[test]
    fn credential_names_match_any_directory() {
        assert!(is_protected(Path::new("/srv/app/id_rsa"), &[]));
        assert!(is_protected(Path::new("/srv/app/id_ed25519"), &[]));
        assert!(is_protected(Path::new("/srv/app/server.pem"), &[]));
        assert!(is_protected(Path::new("/srv/app/.env"), &[]));
        assert!(is_protected(Path::new("/srv/app/prod.env"), &[]));
        assert!(is_protected(
            Path::new("/home/u/.config/aerie/master.key"),
            &[]
        ));
        assert!(!is_protected(Path::new("/srv/app/main.rs"), &[]));
        assert!(!is_protected(Path::new("/srv/app/environment.txt"), &[]));
    }

    #[test]
    fn extra_protected_entry_is_honored() {
        let extra = vec!["/srv/secrets".to_owned()];
        assert!(is_protected(Path::new("/srv/secrets/a"), &extra));
        assert!(!is_protected(Path::new("/srv/other"), &extra));
    }

    #[test]
    fn persistence_paths_match() {
        assert!(is_persistence(Path::new("/etc/cron.d/job")));
        assert!(is_persistence(Path::new("/home/u/.ssh/authorized_keys")));
        assert!(is_persistence(Path::new("/home/u/.bashrc")));
        assert!(!is_persistence(Path::new("/srv/app/README.md")));
    }

    #[test]
    fn protected_matches_are_reportable() {
        assert_eq!(
            protected_matches(Path::new("/etc/shadow")),
            vec!["/etc/shadow"]
        );
    }
}
