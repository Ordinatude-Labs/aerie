//! The machine name.
//!
//! The environment is not a source of truth for a host name. `HOSTNAME` is set
//! by an interactive shell and is absent in a service or a non-interactive
//! process, and a fallback of `unknown` in the fleet view is worse than no
//! answer: an operator cannot tell two machines apart. Ask the kernel.

/// Returns the host name of this machine.
///
/// # Errors
///
/// Returns [`crate::AerieError::Internal`] when the kernel call fails.
pub fn host_name() -> crate::Result<String> {
    #[cfg(unix)]
    {
        let uname = rustix::system::uname();
        let name = uname.nodename().to_string_lossy().trim().to_owned();
        if name.is_empty() {
            return Err(crate::AerieError::Internal(
                "the kernel returned an empty host name".to_owned(),
            ));
        }
        Ok(name)
    }
    #[cfg(not(unix))]
    {
        match std::env::var("COMPUTERNAME") {
            Ok(name) if !name.trim().is_empty() => Ok(name.trim().to_owned()),
            _ => Err(crate::AerieError::Internal(
                "the host name is not available".to_owned(),
            )),
        }
    }
}

/// Returns the host name, or `unknown` when the kernel call fails.
///
/// Use this only where a name is informative and not decisive.
#[must_use]
pub fn host_name_or_unknown() -> String {
    host_name().unwrap_or_else(|_| "unknown".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_name_is_not_empty() {
        let name = host_name().unwrap();
        assert!(!name.is_empty());
        assert!(!name.contains('\0'));
        assert_eq!(name, host_name_or_unknown());
    }
}
