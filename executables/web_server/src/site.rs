//! Finds the file that a request target names.

use crate::host::{Directory, File};

/// Opens the file of `target` below `site`. `None` is the only result for each
/// refusal, so that the answer does not show what exists.
pub(crate) fn open<'a>(site: Directory<'a>, target: &str) -> Option<File<'a>> {
    let mut segments = segments(target)?;
    let name = segments.next_back()?;
    // One segment at a time: the host then refuses a symbolic link in each one.
    let mut directory = site;
    for segment in segments {
        directory = directory.open_directory(segment).ok()?;
    }
    directory.open_file(name).ok()
}

/// The segments of a target that follows the rules of Core issue 1436. The
/// target `/` names the file `index.html`.
fn segments(target: &str) -> Option<impl DoubleEndedIterator<Item = &[u8]>> {
    let path: &[u8] = match target.as_bytes().strip_prefix(b"/")? {
        [] => b"index.html",
        path => path,
    };
    let segments = path.split(|byte| *byte == b'/');
    let is_refused = |segment: &[u8]| {
        matches!(segment, [] | [b'.', ..])
            || segment
                .iter()
                .any(|byte| matches!(byte, b'%' | b'\\' | b'\0'))
    };
    (!segments.clone().any(is_refused)).then_some(segments)
}

/// The media type for the extension of `target`. A browser refuses a style
/// sheet or a script with a wrong type.
pub(crate) fn media_type(target: &str) -> &'static [u8] {
    const TYPES: [(&[u8], &[u8]); 9] = [
        (b".html", b"text/html; charset=utf-8"),
        (b".css", b"text/css; charset=utf-8"),
        (b".js", b"text/javascript; charset=utf-8"),
        (b".json", b"application/json"),
        (b".txt", b"text/plain; charset=utf-8"),
        (b".svg", b"image/svg+xml"),
        (b".png", b"image/png"),
        (b".jpg", b"image/jpeg"),
        (b".ico", b"image/x-icon"),
    ];
    if target == "/" {
        return TYPES[0].1;
    }
    TYPES
        .iter()
        .find(|(extension, _)| target.as_bytes().ends_with(extension))
        .map_or(&b"application/octet-stream"[..], |(_, media_type)| {
            *media_type
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_that_breaks_a_rule_is_refused() {
        for target in [
            "",
            "*",
            "a.html",
            "http://device/a.html",
            "//",
            "//a.html",
            "/pages/",
            "/pages//a.html",
            "/.",
            "/..",
            "/../secret",
            "/pages/../../secret",
            "/.hidden",
            "/pages/.hidden",
            "/%2e%2e/secret",
            "/a%00.html",
            "/..\\secret",
            "/a\\b",
            "/a\0b",
        ] {
            assert!(segments(target).is_none(), "{target:?}");
        }
    }
}
