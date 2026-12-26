//! The file types of the shortcuts: the `file-types` feature.

use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use xila::executable::ExecutableContext;
use xila::file_system::{Kind, Path};
use xila::io_error;
use xila::log::warning;
use xila::virtual_file_system::Directory;

use crate::{SHORTCUT_PATH, Shortcut, WEBASSEMBLY_RUNNER, is_bundle_shortcut};

impl Shortcut {
    /// Whether the application opens the file at `path`.
    ///
    /// The path must be absolute, so that no program can read it as an option.
    /// The comparison of the extensions ignores the ASCII case.
    pub fn opens(&self, path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap_or_default();
        path.starts_with('/')
            && name.rsplit_once('.').is_some_and(|(stem, extension)| {
                !stem.is_empty()
                    && self
                        .file_extensions
                        .iter()
                        .flatten()
                        .any(|accepted| accepted.eq_ignore_ascii_case(extension))
            })
    }

    /// Add `path` as one argument after the arguments of the shortcut.
    ///
    /// The WebAssembly runner gives to the program only the arguments after
    /// `--`, and reads the others itself. Call this before
    /// [`take_launch`](Self::take_launch).
    pub fn add_file(&mut self, path: &str) {
        if self.command == WEBASSEMBLY_RUNNER && !self.arguments.iter().any(|value| value == "--") {
            self.arguments.push("--".to_string());
        }
        self.arguments.push(path.to_string());
    }
}

/// A shortcut that opens a file, and its origin.
pub struct Opener {
    /// The identifier of the package that owns the shortcut. A package chooses
    /// the name of its shortcut freely, so only this tells applications apart.
    pub package: Option<String>,
    pub shortcut: Shortcut,
}

/// The applications that open the file at `path`, in the order of the names of
/// their shortcuts. The shortcuts of packages come with resolved paths.
///
/// A damaged shortcut is ignored.
pub async fn find_openers(context: &'static ExecutableContext, path: &str) -> Vec<Opener> {
    let mut openers = Vec::new();
    let mut buffer = Vec::new();

    search(
        context,
        SHORTCUT_PATH,
        None,
        path,
        &mut buffer,
        &mut openers,
    )
    .await;

    let task = context.task_manager.get_current_task_identifier().await;
    let bundles = Path::APPLICATION_BUNDLES;
    match Directory::open(context.virtual_file_system, task, bundles).await {
        Ok(directory) => {
            for bundle in directory
                .filter(|entry| entry.kind == Kind::Directory && !entry.name.starts_with('.'))
            {
                let Some(root) = bundles.append(&bundle.name) else {
                    continue;
                };
                if let Some(shortcuts) = Path::append(&root, "shortcuts") {
                    search(
                        context,
                        &shortcuts,
                        Some((&*root, bundle.name.as_str())),
                        path,
                        &mut buffer,
                        &mut openers,
                    )
                    .await;
                }
            }
        }
        Err(error) => report(bundles, error),
    }

    openers
}

/// A directory that does not exist has no shortcut. Each other error hides
/// applications, so log it.
fn report(directory: &Path, error: io_error::Kind) {
    if error != io_error::Kind::NotFound {
        warning!("Failed to open {}: {error:?}", directory.as_str());
    }
}

/// Add the shortcuts of `directory` that open `path`. `bundle` is the root and
/// the identifier of the package that owns the directory.
async fn search(
    context: &'static ExecutableContext,
    directory: &Path,
    bundle: Option<(&Path, &str)>,
    path: &str,
    buffer: &mut Vec<u8>,
    openers: &mut Vec<Opener>,
) {
    let task = context.task_manager.get_current_task_identifier().await;
    let entries = match Directory::open(context.virtual_file_system, task, directory).await {
        Ok(entries) => entries,
        Err(error) => return report(directory, error),
    };
    for entry in entries.filter(|entry| {
        entry.kind == Kind::File
            && match bundle {
                Some(_) => is_bundle_shortcut(&entry.name),
                None => entry.name.ends_with(".json"),
            }
    }) {
        let Some(file) = Path::append(directory, &entry.name) else {
            continue;
        };
        let shortcut = Shortcut::read_from_path(context, &file, buffer)
            .await
            .and_then(|mut shortcut| {
                if let Some((root, _)) = bundle {
                    shortcut.resolve_bundle_paths(root)?;
                }
                Ok(shortcut)
            });
        match shortcut {
            Ok(shortcut) if shortcut.opens(path) => {
                // The list is short. An insertion needs less flash than a sort.
                let index =
                    openers.partition_point(|other: &Opener| other.shortcut.name <= shortcut.name);
                let package = bundle.map(|(_, identifier)| identifier.to_string());
                openers.insert(index, Opener { package, shortcut });
            }
            Ok(_) => {}
            Err(error) => warning!("Failed to read shortcut {}: {error:?}", file.as_str()),
        }
    }
}
