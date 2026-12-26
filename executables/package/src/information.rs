//! `package info` output, shared by installed manifests and registry entries
//! so both describe a package the same way.

use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use xila_package_manifest::{IndexedManifest, Metadata, Origin, RegistryEntry, XilaVersion};

use crate::repository::Offer;

/// The fields an installed manifest and a registry entry have in common.
pub struct Details<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub target: &'a str,
    pub xila_version: XilaVersion,
    pub capabilities: &'a [String],
    pub metadata: Option<&'a Metadata>,
}

impl<'a> From<&'a IndexedManifest> for Details<'a> {
    fn from(manifest: &'a IndexedManifest) -> Self {
        Self {
            name: manifest.name(),
            version: manifest.version(),
            target: manifest.target(),
            xila_version: manifest.xila_version(),
            capabilities: manifest.capabilities(),
            metadata: manifest.metadata(),
        }
    }
}

impl<'a> From<&'a RegistryEntry> for Details<'a> {
    fn from(entry: &'a RegistryEntry) -> Self {
        Self {
            name: &entry.name,
            version: &entry.version,
            target: &entry.target,
            xila_version: entry.xila_version,
            capabilities: &entry.capabilities,
            metadata: entry.metadata.as_ref(),
        }
    }
}

/// `label: value` lines describing `details`, followed by `extra` lines.
pub fn render(details: &Details<'_>, extra: &[(&str, String)]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut push = |label: &str, value: &str| lines.push(format!("{label:<16}{value}"));
    push("name:", details.name);
    push("version:", details.version);
    if let Some(metadata) = details.metadata {
        push("summary:", &metadata.summary);
        if let Some(author) = &metadata.author {
            push("author:", author);
        }
        push("license:", &metadata.license);
        push("source:", &metadata.source);
        if let Some(homepage) = &metadata.homepage {
            push("homepage:", homepage);
        }
    }
    push("target:", details.target);
    push("xila version:", &details.xila_version.to_string());
    let capabilities = if details.capabilities.is_empty() {
        "none".to_string()
    } else {
        details.capabilities.join(", ")
    };
    push("capabilities:", &capabilities);
    for (label, value) in extra {
        push(label, value);
    }
    lines
}

/// Lines describing an installed package from its verified manifest and
/// recorded origin; no network access.
///
/// The inventory is read one entry at a time, so no copy of it is built.
pub fn installed(
    manifest: &IndexedManifest,
    origin: Option<&Origin>,
) -> Result<Vec<String>, String> {
    let mut bytes = 0_u64;
    for file in manifest.files() {
        bytes += file
            .map_err(|problem| format!("invalid package manifest: {problem:?}"))?
            .size;
    }
    let source = match origin {
        Some(Origin {
            repository: Some(repository),
            ..
        }) => repository.clone(),
        Some(_) => "local archive".to_string(),
        None => "unknown (no origin record)".to_string(),
    };
    let mut extra = alloc::vec![
        ("status:", "installed".to_string()),
        ("installed from:", source),
        (
            "files:",
            format!("{} ({bytes} bytes)", manifest.file_count())
        ),
    ];
    if let Some(origin) = origin {
        extra.push(("archive sha256:", origin.archive_sha256.clone()));
        #[cfg(feature = "package-rollback")]
        if let Some((version, sha256)) = origin.previous() {
            extra.push(("previous:", format!("{version} ({sha256})")));
        }
    }
    Ok(render(&Details::from(manifest), &extra))
}

/// Lines describing a registry entry offered by `repository`.
pub fn available(entry: &RegistryEntry, repository: &str, installed: Option<&str>) -> Vec<String> {
    let status = match installed {
        Some(version) => format!("available ({version} installed)"),
        None => "available".to_string(),
    };
    render(
        &Details::from(entry),
        &[
            ("status:", status),
            ("repository:", repository.to_string()),
            ("archive:", format!("{} bytes", entry.archive.size)),
            ("archive sha256:", entry.archive.sha256.clone()),
        ],
    )
}

/// The warnings and blocks `package info` prints for the repositories'
/// offers of `wanted`: one block per repository that has the package and
/// one warning per repository that could not be checked, which is skipped
/// like in `package search`. An error only when no repository has it.
pub fn offered(
    offers: &[Offer],
    wanted: &str,
    installed: Option<&str>,
) -> (Vec<String>, Result<Vec<Vec<String>>, String>) {
    let mut blocks = Vec::new();
    let mut warnings = Vec::new();
    for offer in offers {
        match &offer.entry {
            Ok(Some(entry)) => blocks.push(available(entry, &offer.repository, installed)),
            Ok(None) => {}
            Err(problem) => warnings.push(format!(
                "package: skipping repository {}: {problem}",
                offer.repository
            )),
        }
    }
    let result = if !blocks.is_empty() {
        Ok(blocks)
    } else if !offers.is_empty() && warnings.len() == offers.len() {
        Err(format!(
            "cannot look up {wanted}: no configured repository could be checked"
        ))
    } else if !warnings.is_empty() {
        Err(format!(
            "{wanted} not found for this device in the repositories that could be checked"
        ))
    } else {
        Err(format!(
            "{wanted} not found for this device in the configured repositories"
        ))
    };
    (warnings, result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use xila_package_manifest::{
        Archive, FORMAT_VERSION, Manifest, ManifestFile, ORIGIN_FORMAT_VERSION, PackageKey,
        REGISTRY_FORMAT_VERSION,
    };

    fn metadata() -> Metadata {
        Metadata {
            summary: "A clock".into(),
            license: "Apache-2.0".into(),
            source: "https://github.com/xila-project/applications".into(),
            homepage: None,
            author: Some("Xila".into()),
        }
    }

    fn manifest() -> IndexedManifest {
        let manifest = Manifest {
            schema: None,
            format_version: FORMAT_VERSION,
            name: "dev.xila.clock".into(),
            version: "0.1.0".into(),
            target: "wasm32-wasip1".into(),
            xila_version: XilaVersion::new(0, 1),
            capabilities: alloc::vec![],
            files: alloc::vec![
                ManifestFile {
                    path: "executables/clock.wasm".into(),
                    size: 1000,
                    sha256: "a".repeat(64),
                },
                ManifestFile {
                    path: "icon.png".into(),
                    size: 24,
                    sha256: "b".repeat(64),
                },
            ],
            metadata: Some(metadata()),
        };
        let bytes = xila_package_manifest::encode(&manifest)
            .unwrap()
            .into_bytes();
        IndexedManifest::decode(bytes).unwrap()
    }

    fn entry() -> RegistryEntry {
        RegistryEntry {
            schema: None,
            format_version: REGISTRY_FORMAT_VERSION,
            name: "dev.xila.clock".into(),
            version: "0.2.0".into(),
            target: "wasm32-wasip1".into(),
            xila_version: XilaVersion::new(0, 1),
            capabilities: alloc::vec!["network".into(), "time".into()],
            metadata: None,
            package_key: PackageKey::new(
                1,
                &xila_package_manifest::SuitePublicKey::from_ed25519(&[7; 32]),
            )
            .unwrap(),
            archive: Archive {
                url: "https://xila.example/clock.xpk".into(),
                sha256: "c".repeat(64),
                size: 4096,
            },
        }
    }

    fn value<'a>(lines: &'a [String], label: &str) -> Option<&'a str> {
        lines
            .iter()
            .find_map(|line| line.strip_prefix(label))
            .map(str::trim_start)
    }

    #[test]
    fn describes_an_installed_package_offline() {
        let origin = Origin {
            schema: None,
            format_version: ORIGIN_FORMAT_VERSION,
            repository: Some("xila".into()),
            name: "dev.xila.clock".into(),
            version: "0.1.0".into(),
            archive_sha256: "d".repeat(64),
            package_key: Some(
                PackageKey::new(
                    1,
                    &xila_package_manifest::SuitePublicKey::from_ed25519(&[7; 32]),
                )
                .unwrap(),
            ),
            previous_version: None,
            previous_archive_sha256: None,
        };
        let lines = installed(&manifest(), Some(&origin)).unwrap();
        assert_eq!(lines[0], "name:           dev.xila.clock");
        assert_eq!(value(&lines, "version:"), Some("0.1.0"));
        assert_eq!(value(&lines, "summary:"), Some("A clock"));
        assert_eq!(value(&lines, "author:"), Some("Xila"));
        assert_eq!(value(&lines, "homepage:"), None);
        assert_eq!(value(&lines, "xila version:"), Some("0.1"));
        assert_eq!(value(&lines, "capabilities:"), Some("none"));
        assert_eq!(value(&lines, "installed from:"), Some("xila"));
        assert_eq!(value(&lines, "files:"), Some("2 (1024 bytes)"));
        assert_eq!(
            value(&lines, "archive sha256:"),
            Some("d".repeat(64).as_str())
        );

        let mut local = origin.clone();
        local.repository = None;
        let lines = installed(&manifest(), Some(&local)).unwrap();
        assert_eq!(value(&lines, "installed from:"), Some("local archive"));
        let lines = installed(&manifest(), None).unwrap();
        assert_eq!(
            value(&lines, "installed from:"),
            Some("unknown (no origin record)")
        );
        assert_eq!(value(&lines, "archive sha256:"), None);

        #[cfg(feature = "package-rollback")]
        {
            let mut upgraded = origin;
            upgraded.version = "0.2.0".into();
            upgraded.previous_version = Some("0.1.0".into());
            upgraded.previous_archive_sha256 = Some("e".repeat(64));
            let lines = installed(&manifest(), Some(&upgraded)).unwrap();
            assert_eq!(
                value(&lines, "previous:"),
                Some(format!("0.1.0 ({})", "e".repeat(64)).as_str())
            );
        }
    }

    #[test]
    fn describes_a_registry_entry() {
        let lines = available(&entry(), "xila", Some("0.1.0"));
        assert_eq!(value(&lines, "version:"), Some("0.2.0"));
        assert_eq!(value(&lines, "summary:"), None);
        assert_eq!(value(&lines, "capabilities:"), Some("network, time"));
        assert_eq!(
            value(&lines, "status:"),
            Some("available (0.1.0 installed)")
        );
        assert_eq!(value(&lines, "repository:"), Some("xila"));
        assert_eq!(value(&lines, "archive:"), Some("4096 bytes"));
        let lines = available(&entry(), "community", None);
        assert_eq!(value(&lines, "status:"), Some("available"));
    }

    #[test]
    fn describes_a_match_when_another_repository_fails() {
        let offer = |repository: &str, entry: Result<Option<RegistryEntry>, String>| Offer {
            repository: repository.into(),
            entry,
        };
        let (warnings, blocks) = offered(
            &[
                offer("offline", Err("cannot reach offline".into())),
                offer("empty", Ok(None)),
                offer("xila", Ok(Some(entry()))),
            ],
            "dev.xila.clock",
            None,
        );
        assert_eq!(
            warnings,
            ["package: skipping repository offline: cannot reach offline"]
        );
        let blocks = blocks.unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(value(&blocks[0], "repository:"), Some("xila"));

        let (warnings, result) = offered(
            &[
                offer("offline", Err("down".into())),
                offer("empty", Ok(None)),
            ],
            "dev.xila.clock",
            None,
        );
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            result.unwrap_err(),
            "dev.xila.clock not found for this device in the repositories that could be checked"
        );
        let (_, result) = offered(
            &[offer("offline", Err("down".into()))],
            "dev.xila.clock",
            None,
        );
        assert_eq!(
            result.unwrap_err(),
            "cannot look up dev.xila.clock: no configured repository could be checked"
        );
        let (warnings, result) = offered(&[offer("empty", Ok(None))], "dev.xila.clock", None);
        assert!(warnings.is_empty());
        assert_eq!(
            result.unwrap_err(),
            "dev.xila.clock not found for this device in the configured repositories"
        );
    }
}
