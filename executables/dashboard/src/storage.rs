//! The configuration and token files. See [`guest_interface::storage`].

use crate::configuration::Configuration;
use crate::error::{Error, Result};
pub use guest_interface::storage::{MAXIMUM_TOKEN_LENGTH, Storage};
use guest_interface::storage::{TOKEN_FILE, is_valid_token};

const CONFIGURATION_FILE: &str = "configuration.json";
/// Largest configuration file read; a full dashboard cache fits easily.
const MAXIMUM_CONFIGURATION_SIZE: usize = 128 * 1024;

/// The configuration, or `None` when there is none yet.
pub fn load(storage: &Storage) -> Result<Option<Configuration>> {
    let text = storage.read(CONFIGURATION_FILE, MAXIMUM_CONFIGURATION_SIZE)?;
    text.map(|text| Configuration::parse(&text)).transpose()
}

pub fn save(storage: &Storage, configuration: &Configuration) -> Result<()> {
    let json = configuration.to_json();
    Ok(storage.write(CONFIGURATION_FILE, &json, MAXIMUM_CONFIGURATION_SIZE)?)
}

pub fn save_token(storage: &Storage, token: &str) -> Result<()> {
    let token = token.trim();
    if !is_valid_token(token) {
        return Err(Error::MissingToken);
    }
    Ok(storage.write(TOKEN_FILE, token, MAXIMUM_TOKEN_LENGTH)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::configuration::Panel;
    use std::{fs, path::PathBuf, string::String};

    fn directory(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(std::format!("xila-dashboard-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        path
    }

    #[test]
    fn configuration_and_token_round_trip() {
        let path = directory("round-trip");
        let storage = Storage::new(&path);
        assert_eq!(load(&storage), Ok(None));
        assert_eq!(storage.token(), Ok(None));

        let configuration = Configuration {
            url: String::from("https://grafana.example.com"),
            data_source: String::from("prometheus"),
            refresh_seconds: 60,
            panels: std::vec![Panel {
                title: String::from("Load"),
                expression: String::from("node_load1"),
                ..Panel::new()
            }],
            ..Configuration::default()
        };
        save(&storage, &configuration).unwrap();
        save_token(&storage, " glsa_example\n").unwrap();
        assert_eq!(load(&storage), Ok(Some(configuration.clone())));
        assert_eq!(storage.token().unwrap().as_deref(), Some("glsa_example"));

        // Saving again replaces the file.
        let mut changed = configuration;
        changed.refresh_seconds = 120;
        save(&storage, &changed).unwrap();
        assert_eq!(load(&storage).unwrap().unwrap().refresh_seconds, 120);
        assert!(!path.join(".configuration.json.new").exists());

        assert_eq!(save_token(&storage, "  "), Err(Error::MissingToken));
        assert_eq!(save_token(&storage, "two words"), Err(Error::MissingToken));
        assert_eq!(save_token(&storage, "héllo"), Err(Error::MissingToken));
        assert_eq!(
            save_token(&storage, &"a".repeat(MAXIMUM_TOKEN_LENGTH + 1)),
            Err(Error::MissingToken)
        );
        save_token(&storage, "glsa_example").unwrap();
        fs::write(path.join(CONFIGURATION_FILE), "{").unwrap();
        assert_eq!(load(&storage), Err(Error::Configuration));

        // A configuration that could not be read back is not written.
        let huge = Configuration {
            url: String::from("https://grafana.example.com"),
            data_source: String::from("prometheus"),
            hidden: (0..20_000)
                .map(|index| std::format!("panel-{index}"))
                .collect(),
            ..Configuration::default()
        };
        assert_eq!(save(&storage, &huge), Err(Error::TooLarge));
        assert_eq!(
            fs::read_to_string(path.join(CONFIGURATION_FILE)).unwrap(),
            "{"
        );
        fs::remove_dir_all(path).unwrap();
    }
}
