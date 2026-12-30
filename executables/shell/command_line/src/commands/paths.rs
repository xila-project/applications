//! How the commands read a path argument.

use alloc::borrow::ToOwned;
use xila::file_system::{Path, PathOwned};

use crate::{Error, Result};

/// The longest path that `find` and `tree` accept and build.
#[cfg(feature = "file-utilities")]
pub(super) const MAX_PATH_BYTES: usize = 1024;

/// Join a relative path to `base`. An absolute path stays as it is.
pub(crate) fn join_path(base: &Path, path: &str) -> PathOwned {
    // `Path::join` refuses only an absolute path.
    let path = Path::from_str(path);
    base.join(path).unwrap_or_else(|| path.to_owned())
}

/// `join_path`, then remove `.` and `..` from a path that was relative.
pub(super) fn join_canonical_path(base: &Path, path: &str) -> PathOwned {
    let joined = join_path(base, path);
    if Path::from_str(path).is_absolute() {
        joined
    } else {
        joined.canonicalize()
    }
}

/// `join_canonical_path` for a valid path.
pub(super) fn resolve_path(base: &Path, path: &str) -> Result<PathOwned> {
    if !Path::from_str(path).is_valid() {
        return Err(Error::InvalidPath);
    }
    Ok(join_canonical_path(base, path))
}

/// `resolve_path` that also removes `.` and `..` from an absolute path, and
/// refuses a path longer than `MAX_PATH_BYTES`.
#[cfg(feature = "file-utilities")]
pub(super) fn resolve_bounded_path(base: &Path, path: &str) -> Result<PathOwned> {
    let is_absolute = Path::from_str(path).is_absolute();
    let base_length = if is_absolute { 0 } else { base.get_length() };
    if base_length + path.len() > MAX_PATH_BYTES {
        return Err(Error::InvalidPath);
    }
    let path = resolve_path(base, path)?.canonicalize();
    if path.get_length() > MAX_PATH_BYTES {
        return Err(Error::InvalidPath);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &Path = Path::from_str("/home/user");

    #[test]
    fn a_relative_path_starts_at_the_base() {
        for (path, joined, canonical) in [
            ("", "/home/user", "/home/user"),
            ("docs", "/home/user/docs", "/home/user/docs"),
            ("../a/./b", "/home/user/../a/./b", "/home/a/b"),
        ] {
            assert_eq!(join_path(BASE, path).as_str(), joined);
            assert_eq!(join_canonical_path(BASE, path).as_str(), canonical);
            assert_eq!(resolve_path(BASE, path).unwrap().as_str(), canonical);
        }
    }

    #[test]
    fn an_absolute_path_stays_as_it_is() {
        for path in ["/tmp", "/tmp/../var"] {
            assert_eq!(join_path(BASE, path).as_str(), path);
            assert_eq!(join_canonical_path(BASE, path).as_str(), path);
            assert_eq!(resolve_path(BASE, path).unwrap().as_str(), path);
        }
    }

    #[test]
    fn only_resolve_path_refuses_nul() {
        for (path, resolved) in [("a b:?", Ok("/home/user/a b:?")), ("a\0b", Err(()))] {
            let result = resolve_path(BASE, path);
            assert_eq!(
                result.as_ref().map(|path| path.as_str()).map_err(|_| ()),
                resolved
            );
        }
        assert_eq!(
            join_canonical_path(BASE, "a\0b").as_str(),
            "/home/user/a\0b"
        );
    }

    #[cfg(feature = "file-utilities")]
    #[test]
    fn a_bounded_path_is_canonical_and_has_a_limit() {
        for (path, resolved) in [
            ("", "/home/user"),
            ("nested", "/home/user/nested"),
            ("../other", "/home/other"),
            ("/tmp/../var", "/var"),
        ] {
            assert_eq!(resolve_bounded_path(BASE, path).unwrap().as_str(), resolved);
        }
        let longest = alloc::format!("/{}", "x".repeat(MAX_PATH_BYTES - 1));
        assert!(resolve_bounded_path(BASE, &longest).is_ok());
        for path in ["bad\0name", &longest[1..], &alloc::format!("{longest}x")] {
            assert!(matches!(
                resolve_bounded_path(BASE, path),
                Err(Error::InvalidPath)
            ));
        }
    }
}
