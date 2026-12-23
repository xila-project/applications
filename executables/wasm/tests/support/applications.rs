use std::path::PathBuf;

/// Return the module of the guest package `name`.
///
/// `XILA_APPLICATIONS_DIRECTORY` selects a directory of built modules, such as
/// the released guests of `build:applications`. Without it, build the guest.
///
/// Use an explicitly selected Applications workspace when testing the split.
/// Until the migration is complete, the existing workspace remains a fallback.
pub fn build(name: &str) -> Result<PathBuf, String> {
    if let Some(directory) = std::env::var_os("XILA_APPLICATIONS_DIRECTORY") {
        let module = name.strip_prefix("xila-").unwrap_or(name).replace('-', "_");
        let path = PathBuf::from(directory).join(module).with_extension("wasm");
        return if path.is_file() {
            Ok(path)
        } else {
            Err(format!("no guest module at {}", path.display()))
        };
    }
    let manifest = std::env::var_os("XILA_APPLICATIONS_MANIFEST").map(PathBuf::from);
    xila::executable::build_crate_with_manifest(name, manifest.as_deref())
}
