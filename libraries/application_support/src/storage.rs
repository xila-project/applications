//! File operations in the private configuration directory supplied by the runner.

use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

/// The private configuration directory supplied by the runner.
pub fn configuration_directory() -> Option<PathBuf> {
    std::env::var_os("XILA_APPLICATION_CONFIGURATION").map(PathBuf::from)
}

pub enum ConfigurationReadError {
    TooLarge,
    Storage,
}

/// Checks the size of an optional file before reading it.
pub fn check_configuration_size(path: &Path, maximum: u64) -> Result<bool, ConfigurationReadError> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.len() > maximum => Err(ConfigurationReadError::TooLarge),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(ConfigurationReadError::Storage),
    }
}

pub fn read_configuration(
    path: &Path,
    maximum: u64,
) -> Result<Option<String>, ConfigurationReadError> {
    if !check_configuration_size(path, maximum)? {
        return Ok(None);
    }
    fs::read_to_string(path)
        .map(Some)
        .map_err(|_| ConfigurationReadError::Storage)
}

/// Writes a temporary file in the same directory, then renames it over `name`.
pub fn write_replacement(directory: &Path, name: &str, contents: &[u8]) -> io::Result<()> {
    if !directory.is_dir() {
        fs::create_dir_all(directory)?;
    }
    let mut temporary_name = String::with_capacity(name.len() + 5);
    temporary_name.push('.');
    temporary_name.push_str(name);
    temporary_name.push_str(".new");
    let temporary = directory.join(temporary_name);
    let result = (|| {
        let mut file = fs::File::create(&temporary)?;
        file.write_all(contents)?;
        file.flush()?;
        drop(file);
        fs::rename(&temporary, directory.join(name))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

pub const MAXIMUM_TOKEN_LENGTH: usize = 512;

/// A token must contain only printable ASCII without spaces.
pub fn is_valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= MAXIMUM_TOKEN_LENGTH
        && token.bytes().all(|byte| byte.is_ascii_graphic())
}

pub enum TokenReadError {
    InvalidToken,
    TooLarge,
    Storage,
}

/// Reads one printable token. An empty or missing file yields `None`.
pub fn read_token(path: &Path) -> Result<Option<String>, TokenReadError> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(TokenReadError::Storage),
    };
    // Read one byte more than the longest token and its line end.
    let mut bytes = Vec::new();
    file.take(MAXIMUM_TOKEN_LENGTH as u64 + 2)
        .read_to_end(&mut bytes)
        .map_err(|_| TokenReadError::Storage)?;
    let text = String::from_utf8(bytes).map_err(|_| TokenReadError::InvalidToken)?;
    let token = text.trim();
    if token.is_empty() {
        return Ok(None);
    }
    if token.len() > MAXIMUM_TOKEN_LENGTH {
        return Err(TokenReadError::TooLarge);
    }
    if !is_valid_token(token) {
        return Err(TokenReadError::InvalidToken);
    }
    Ok(Some(String::from(token)))
}
