//! The files of an application.
//!
//! They live in the private configuration directory of the application, which
//! the WebAssembly runner creates for each user with owner-only permissions and
//! passes in `XILA_APPLICATION_CONFIGURATION`.

use std::{
    format, fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    string::String,
    vec::Vec,
};

/// The file of the access token. The token is never in another file.
pub const TOKEN_FILE: &str = "token";
/// Largest token accepted.
pub const MAXIMUM_TOKEN_LENGTH: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The file is larger than the application reads.
    TooLarge,
    /// The token file holds anything but one printable token.
    InvalidToken,
    /// The file could not be read or written.
    Storage,
}

pub type Result<T> = core::result::Result<T, Error>;

/// A token is sent in a header or a request body: printable ASCII only, so
/// that no character can end the line or break the body.
pub fn is_valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= MAXIMUM_TOKEN_LENGTH
        && token.bytes().all(|byte| byte.is_ascii_graphic())
}

pub struct Storage {
    directory: PathBuf,
}

impl Storage {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    /// The directory given by the runner.
    pub fn from_environment() -> Option<Self> {
        std::env::var_os("XILA_APPLICATION_CONFIGURATION").map(Self::new)
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Reads a file of at most `maximum` bytes. `None` when it does not exist.
    // Inlined with the constant limit of a caller, it needs up to 8.8 KB more.
    #[inline(never)]
    pub fn read(&self, name: &str, maximum: usize) -> Result<Option<String>> {
        let path = self.directory.join(name);
        let length = match fs::metadata(&path) {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Error::Storage),
        };
        if length > maximum as u64 {
            return Err(Error::TooLarge);
        }
        let mut bytes = Vec::with_capacity(length as usize);
        fs::File::open(&path)
            .and_then(|file| file.take(maximum as u64 + 1).read_to_end(&mut bytes))
            .map_err(|_| Error::Storage)?;
        // The file can grow after the first check.
        if bytes.len() > maximum {
            return Err(Error::TooLarge);
        }
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| Error::Storage)
    }

    /// Writes a temporary file, then renames it over `name`, so a failed
    /// write leaves the previous file in place. A text of more than `maximum`
    /// bytes is refused: a file that cannot be read back would stop the
    /// application from starting.
    pub fn write(&self, name: &str, text: &str, maximum: usize) -> Result<()> {
        if text.len() > maximum {
            return Err(Error::TooLarge);
        }
        if !self.directory.is_dir() {
            fs::create_dir_all(&self.directory).map_err(|_| Error::Storage)?;
        }
        let temporary = self.directory.join(format!(".{name}.new"));
        let result = (|| {
            let mut file = fs::File::create(&temporary)?;
            file.write_all(text.as_bytes())?;
            file.flush()?;
            drop(file);
            fs::rename(&temporary, self.directory.join(name))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result.map_err(|_| Error::Storage)
    }

    /// The saved token, or `None` when there is none. A file that holds
    /// anything but one printable token (several lines, spaces, control
    /// characters) is [`Error::InvalidToken`], so it is never sent.
    pub fn token(&self) -> Result<Option<String>> {
        let file = match fs::File::open(self.directory.join(TOKEN_FILE)) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Error::Storage),
        };
        // One byte more than the longest token and its line end, so that a
        // larger file is noticed without being read whole.
        let mut bytes = Vec::new();
        file.take(MAXIMUM_TOKEN_LENGTH as u64 + 2)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Storage)?;
        let text = String::from_utf8(bytes).map_err(|_| Error::InvalidToken)?;
        let token = text.trim();
        if token.is_empty() {
            return Ok(None);
        }
        if token.len() > MAXIMUM_TOKEN_LENGTH {
            return Err(Error::TooLarge);
        }
        if !is_valid_token(token) {
            return Err(Error::InvalidToken);
        }
        Ok(Some(String::from(token)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn storage(name: &str) -> Storage {
        let name = format!("xila-guest-interface-{name}-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&path);
        Storage::new(path)
    }

    #[test]
    fn a_file_has_the_same_limit_for_the_read_and_the_write() {
        let storage = storage("file");
        assert_eq!(storage.read("a", 4), Ok(None));
        storage.write("a", "1234", 4).unwrap();
        assert_eq!(storage.write("a", "12345", 4), Err(Error::TooLarge));
        // The refused text did not replace the file.
        assert_eq!(storage.read("a", 4).unwrap().as_deref(), Some("1234"));
        assert_eq!(storage.read("a", 3), Err(Error::TooLarge));
        storage.write("a", "", 4).unwrap();
        assert_eq!(storage.read("a", 4).unwrap().as_deref(), Some(""));
        assert!(!storage.directory().join(".a.new").exists());
        fs::write(storage.directory().join("a"), [0xff]).unwrap();
        assert_eq!(storage.read("a", 4), Err(Error::Storage));
        fs::remove_dir_all(storage.directory()).unwrap();
    }

    /// A token file written by hand must not carry a header line of its own.
    #[test]
    fn a_token_file_holds_one_printable_token() {
        let storage = storage("token");
        assert_eq!(storage.token(), Ok(None));
        storage.write(TOKEN_FILE, " \n", 4).unwrap();
        assert_eq!(storage.token(), Ok(None));
        let write = |text: &str| storage.write(TOKEN_FILE, text, 100_000).unwrap();
        write(" token\r\n");
        assert_eq!(storage.token().unwrap().as_deref(), Some("token"));
        for bad in [
            "a\r\nX-Injected: 1",
            "two\nlines",
            "tab\tbed",
            "\u{1}",
            "héllo",
        ] {
            write(bad);
            assert_eq!(storage.token(), Err(Error::InvalidToken), "{bad:?}");
        }
        write(&"a".repeat(MAXIMUM_TOKEN_LENGTH));
        assert!(storage.token().is_ok());
        write(&"a".repeat(100_000));
        assert_eq!(storage.token(), Err(Error::TooLarge));
        fs::remove_dir_all(storage.directory()).unwrap();
    }
}
