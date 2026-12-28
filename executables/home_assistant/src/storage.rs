//! The configuration and token files. See [`guest_interface::storage`]. The
//! access token stays in its own file, and is never logged.

use crate::configuration::Configuration;
use crate::error::{Error, Result};
pub use guest_interface::storage::{MAXIMUM_TOKEN_LENGTH, Storage};
use guest_interface::storage::{TOKEN_FILE, is_valid_token};
use std::{
    fs,
    io::{ErrorKind, Read},
    string::String,
    vec::Vec,
};

const CONFIGURATION_FILE: &str = "configuration.json";
/// Largest configuration file read.
const MAXIMUM_CONFIGURATION_SIZE: usize = 16 * 1024;
/// Largest import file read: only its first non-empty line is used.
const MAXIMUM_IMPORT_SIZE: u64 = 4 * 1024;

/// The configuration, or `None` when there is none yet.
pub fn load(storage: &Storage) -> Result<Option<Configuration>> {
    let text = storage.read(CONFIGURATION_FILE, MAXIMUM_CONFIGURATION_SIZE)?;
    text.map(|text| Configuration::parse(&text)).transpose()
}

pub fn save(storage: &Storage, configuration: &Configuration) -> Result<()> {
    let json = configuration.to_json();
    Ok(storage.write(CONFIGURATION_FILE, &json, MAXIMUM_CONFIGURATION_SIZE)?)
}

/// Checks a token before it is stored or sent: not empty, at most
/// [`MAXIMUM_TOKEN_LENGTH`] bytes, printable ASCII only. Each refusal says
/// which rule broke.
pub fn validate_token(token: &str) -> Result<()> {
    if token.is_empty() {
        return Err(Error::MissingToken);
    }
    if token.len() > MAXIMUM_TOKEN_LENGTH {
        return Err(Error::ImportTooLong);
    }
    if !is_valid_token(token) {
        return Err(Error::ImportInvalid);
    }
    Ok(())
}

pub fn save_token(storage: &Storage, token: &str) -> Result<()> {
    let token = token.trim();
    validate_token(token)?;
    Ok(storage.write(TOKEN_FILE, token, MAXIMUM_TOKEN_LENGTH)?)
}

/// Deletes the token file.
pub fn remove_token(storage: &Storage) -> Result<()> {
    match fs::remove_file(storage.directory().join(TOKEN_FILE)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(_) => Err(Error::Storage),
    }
}

/// Reads a token from a file the user points at, such as one on an SD
/// card: the first non-empty line, trimmed of spaces, its line end and a
/// leading byte order mark. The source file is only read, never changed.
/// The token passes the same rules as the token file, and each refusal
/// says which rule broke.
pub fn read_token_file(path: &str) -> Result<String> {
    let file = fs::File::open(path).map_err(|error| match error.kind() {
        ErrorKind::NotFound => Error::ImportMissing,
        _ => Error::ImportRead,
    })?;
    let mut bytes = Vec::new();
    file.take(MAXIMUM_IMPORT_SIZE)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::ImportRead)?;
    // The read may stop in the middle of a character at the limit; the
    // first line is before it, so a lossy tail does not matter.
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    let line = text.lines().map(str::trim).find(|line| !line.is_empty());
    match line {
        None => Err(Error::ImportEmpty),
        Some(line) => validate_token(line).map(|()| String::from(line)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn directory(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(std::format!(
            "xila-home-assistant-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        path
    }

    fn configuration() -> Configuration {
        Configuration {
            url: String::from("http://homeassistant.local:8123"),
            refresh_seconds: 30,
            entities: std::vec![String::from("light.living_room")],
        }
    }

    #[test]
    fn configuration_and_token_round_trip() {
        let path = directory("round-trip");
        let storage = Storage::new(&path);
        assert_eq!(load(&storage), Ok(None));
        assert_eq!(storage.token(), Ok(None));

        let saved = configuration();
        save(&storage, &saved).unwrap();
        save_token(&storage, "eyJhbGciOi\n").unwrap();
        assert_eq!(load(&storage), Ok(Some(saved.clone())));
        assert_eq!(storage.token().unwrap().as_deref(), Some("eyJhbGciOi"));

        // Saving again replaces the file.
        let mut changed = saved;
        changed.refresh_seconds = 60;
        save(&storage, &changed).unwrap();
        assert_eq!(load(&storage).unwrap().unwrap().refresh_seconds, 60);
        assert!(!path.join(".configuration.json.new").exists());

        assert_eq!(save_token(&storage, "  "), Err(Error::MissingToken));
        assert_eq!(save_token(&storage, "two words"), Err(Error::ImportInvalid));
        assert_eq!(save_token(&storage, "héllo"), Err(Error::ImportInvalid));
        assert_eq!(
            save_token(&storage, &"a".repeat(MAXIMUM_TOKEN_LENGTH + 1)),
            Err(Error::ImportTooLong)
        );
        save_token(&storage, "eyJhbGciOi").unwrap();
        fs::write(path.join(CONFIGURATION_FILE), "{").unwrap();
        assert_eq!(load(&storage), Err(Error::Configuration));

        remove_token(&storage).unwrap();
        assert_eq!(storage.token(), Ok(None));
        remove_token(&storage).unwrap();

        // A configuration that could not be read back is not written.
        let huge = Configuration {
            entities: (0..2_000)
                .map(|index| std::format!("sensor.sensor_{index}"))
                .collect(),
            ..configuration()
        };
        assert_eq!(save(&storage, &huge), Err(Error::TooLarge));
        assert_eq!(
            fs::read_to_string(path.join(CONFIGURATION_FILE)).unwrap(),
            "{"
        );
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn reads_a_token_from_an_import_file() {
        let path = directory("import");
        let file = path.join("token.txt");
        fs::create_dir_all(&path).unwrap();

        assert_eq!(
            read_token_file(path.join("missing.txt").to_str().unwrap()),
            Err(Error::ImportMissing)
        );
        fs::write(&file, "\n  \n").unwrap();
        assert_eq!(
            read_token_file(file.to_str().unwrap()),
            Err(Error::ImportEmpty)
        );
        // The first non-empty line, trimmed of spaces and its line end.
        fs::write(&file, "\n  glsa_token  \r\nsecond line\n").unwrap();
        assert_eq!(
            read_token_file(file.to_str().unwrap()).unwrap(),
            "glsa_token"
        );
        // The source file is not changed.
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "\n  glsa_token  \r\nsecond line\n"
        );
        // A leading byte order mark is trimmed.
        fs::write(&file, "\u{FEFF}glsa_token\n").unwrap();
        assert_eq!(
            read_token_file(file.to_str().unwrap()).unwrap(),
            "glsa_token"
        );
        for (contents, expected) in [
            ("two words\n", Error::ImportInvalid),
            ("tab\tbed\n", Error::ImportInvalid),
            ("héllo\n", Error::ImportInvalid),
            (
                &format!("{}\n", "a".repeat(MAXIMUM_TOKEN_LENGTH + 1)),
                Error::ImportTooLong,
            ),
        ] {
            fs::write(&file, contents).unwrap();
            assert_eq!(read_token_file(file.to_str().unwrap()), Err(expected));
        }
        fs::remove_dir_all(path).unwrap();
    }
}
