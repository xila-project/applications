//! The settings and profiles files. See [`guest_interface::storage`].

use crate::configuration::Settings;
use crate::error::Result;
use crate::layout::Layout;
use crate::profile::Profiles;
pub use guest_interface::storage::Storage;

const SETTINGS_FILE: &str = "settings.json";
const PROFILES_FILE: &str = "profiles.json";
/// Largest file read.
const MAXIMUM_FILE_SIZE: usize = 16 * 1024;

/// The settings, or `None` when there is no settings file yet.
pub fn load_settings(storage: &Storage) -> Result<Option<Settings>> {
    let text = storage.read(SETTINGS_FILE, MAXIMUM_FILE_SIZE)?;
    text.map(|text| Settings::parse(&text)).transpose()
}

pub fn save_settings(storage: &Storage, settings: &Settings) -> Result<()> {
    Ok(storage.write(SETTINGS_FILE, &settings.to_json(), MAXIMUM_FILE_SIZE)?)
}

/// The profiles, or `None` when there is no profiles file yet. Every
/// `keys` text is checked with `layout`, so the report of ignored
/// buttons matches the layout the shortcuts compile with.
pub fn load_profiles(storage: &Storage, layout: Layout) -> Result<Option<Profiles>> {
    let text = storage.read(PROFILES_FILE, MAXIMUM_FILE_SIZE)?;
    text.map(|text| Profiles::parse(&text, layout)).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use std::{fs, path::PathBuf};

    fn directory(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("xila-shortcuts-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        path
    }

    #[test]
    fn settings_round_trip() {
        let path = directory("round-trip");
        let storage = Storage::new(&path);
        assert_eq!(load_settings(&storage), Ok(None));
        assert_eq!(load_profiles(&storage, Layout::Qwerty), Ok(None));

        let settings = Settings {
            profile: crate::profile::Profile::Macos,
            layout: crate::layout::Layout::Azerty,
            mouse_pad: false,
        };
        save_settings(&storage, &settings).unwrap();
        assert_eq!(load_settings(&storage), Ok(Some(settings.clone())));
        assert!(!path.join(".settings.json.new").exists());

        // Saving again replaces the file.
        let changed = Settings {
            mouse_pad: true,
            ..settings
        };
        save_settings(&storage, &changed).unwrap();
        assert_eq!(load_settings(&storage), Ok(Some(changed)));

        // An invalid file is reported, not silently defaulted.
        fs::write(path.join(SETTINGS_FILE), "{").unwrap();
        assert_eq!(load_settings(&storage), Err(Error::Configuration));
        fs::write(path.join(SETTINGS_FILE), "not json").unwrap();
        assert_eq!(load_settings(&storage), Err(Error::Configuration));

        // A too large file is refused.
        fs::write(path.join(SETTINGS_FILE), "a".repeat(20 * 1024)).unwrap();
        assert_eq!(load_settings(&storage), Err(Error::TooLarge));
        // Small settings still save over the too large file.
        save_settings(&storage, &Settings::default()).unwrap();
        assert_eq!(load_settings(&storage), Ok(Some(Settings::default())));
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn profiles_round_trip() {
        let path = directory("profiles");
        let storage = Storage::new(&path);
        let profiles = Profiles::parse(
            r#"{"profiles": [{"id": "windows", "buttons": [{"id": "screenshot", "keys": "Win+Shift+S"}]}]}"#,
            Layout::Qwerty,
        )
        .unwrap();
        // Profiles are only read, never written by the application, but the
        // storage can write them back for tests.
        let text = profiles.to_json();
        storage
            .write(PROFILES_FILE, &text, MAXIMUM_FILE_SIZE)
            .unwrap();
        assert_eq!(load_profiles(&storage, Layout::Qwerty), Ok(Some(profiles)));
        fs::write(path.join(PROFILES_FILE), "{").unwrap();
        assert_eq!(
            load_profiles(&storage, Layout::Qwerty),
            Err(Error::Profiles)
        );
        fs::remove_dir_all(path).unwrap();
    }
}
