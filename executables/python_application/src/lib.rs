//! `python_application PROGRAM [ARGUMENTS]` starts the Python program of an installed package.
//!
//! Each account can start it, and `python` stays a program for administrators. So this program
//! refuses each script that an administrator did not install.
#![no_std]

extern crate alloc;

use alloc::{borrow::ToOwned, boxed::Box, string::String, vec::Vec};
use core::num::NonZeroUsize;
use embedded_io_async::Write as _;
use executable::{ExecutableContext, ExecutableTrait, MainFuture, Standard};
use file_system::{Kind, Path, Permission};

const BUNDLES: &str = "/applications/bundles/";
const REFUSAL: &[u8] = b"python_application: not a Python program of an installed package\n";

pub struct PythonApplicationExecutable;

impl ExecutableTrait for PythonApplicationExecutable {
    fn main(mut standard: Standard<'static>, arguments: Vec<String>) -> MainFuture {
        Box::pin(async move {
            let program = arguments.first().map_or("", String::as_str);
            if is_installed_program(standard.context, program).await {
                // Resolve relative import paths in the directory of the package.
                let directory = Path::from_str(program).go_parent().map(ToOwned::to_owned);
                return python::run(standard, arguments, directory).await;
            }
            let _ = standard.error().write_all(REFUSAL).await;
            Err(NonZeroUsize::MIN)
        })
    }
}

/// Whether `path` is a Python program that the installer authorized.
///
/// The installer gives the execute permission only to the programs of a package with the rights
/// of native code. A `.py` file in a WebAssembly package does not have it. Only root can write to
/// the path and to its directories, so the imports of the program are also files that root wrote.
async fn is_installed_program(context: &'static ExecutableContext, path: &str) -> bool {
    let is_program = path
        .strip_prefix(BUNDLES)
        .and_then(|path| path.split_once('/'))
        .is_some_and(|(package, file)| {
            manifest::valid_identifier(package)
                && manifest::is_bundle_executable(file)
                && file.ends_with(".py")
        });
    if !is_program {
        return false;
    }
    let files = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    let path = Path::from_str(path);
    // This also refuses symbolic links.
    if files.is_controlled_by_root(task, path).await != Ok(true) {
        return false;
    }
    files
        .get_link_statistics_for_task(task, &path)
        .await
        .is_ok_and(|statistics| {
            statistics.kind == Kind::File
                && statistics
                    .permissions
                    .get_others()
                    .contains(Permission::Execute)
        })
}
