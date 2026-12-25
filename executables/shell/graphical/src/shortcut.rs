use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use miniserde::{Deserialize, Serialize};
use xila::file_system::{AccessFlags, Path};
use xila::graphics::color::Color;
use xila::virtual_file_system::File;

use crate::error::{Error, Result};

const WEBASSEMBLY_RUNNER: &str = "/applications/executables/wasm";
const MAXIMUM_SHORTCUT_BYTES: usize = 2048;

pub const SHORTCUT_PATH: &Path = Path::from_str("/configuration/shared/applications/shortcuts");

pub fn is_bundle_shortcut(filename: &str) -> bool {
    filename.strip_suffix(".json").is_some_and(|stem| {
        filename.len() <= 89
            && stem
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && stem
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    })
}

pub fn bundle_root(path: &Path) -> Result<&Path> {
    path.go_parent()
        .filter(|parent| parent.get_file_name() == Some("shortcuts"))
        .and_then(Path::go_parent)
        .ok_or(Error::FailedToGetShortcutFilePath)
}

/// The application that shows the output of a shortcut with `"terminal": true`.
const TERMINAL_PATH: &str = "/applications/executables/terminal";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Shortcut {
    pub name: String,
    pub command: String,
    pub terminal: bool,
    pub arguments: Vec<String>,
    pub icon_string: String,
    icon_color: [u8; 3],
}

impl Shortcut {
    pub async fn read_from_path(
        context: &'static xila::executable::ExecutableContext,
        path: &Path,
        buffer: &mut Vec<u8>,
    ) -> Result<Shortcut> {
        let virtual_file_system = &context.virtual_file_system;
        let task = context.task_manager.get_current_task_identifier().await;

        let mut shortcut_file =
            File::open(virtual_file_system, task, path, AccessFlags::Read.into())
                .await
                .map_err(Error::FailedToReadShortcutFile)?;

        buffer.resize(MAXIMUM_SHORTCUT_BYTES, 0);
        let read = async {
            let mut length = 0;
            while length < buffer.len() {
                let count = shortcut_file.read(&mut buffer[length..]).await?;
                if count == 0 {
                    return Ok(length);
                }
                length += count;
            }
            if shortcut_file.read(&mut [0]).await? != 0 {
                return Err(xila::io_error::Kind::FileTooLarge);
            }
            Ok(length)
        }
        .await;
        let closed = shortcut_file.close(virtual_file_system).await;
        buffer.truncate(read.map_err(Error::FailedToReadShortcutFile)?);
        closed.map_err(Error::FailedToReadShortcutFile)?;

        let string = core::str::from_utf8(buffer).map_err(Error::InvalidUtf8)?;

        let shortcut = Shortcut::from_str(string)?;

        Ok(shortcut)
    }

    pub async fn read(
        context: &'static xila::executable::ExecutableContext,
        entry_name: &str,
        buffer: &mut Vec<u8>,
    ) -> Result<Shortcut> {
        let shortcut_file_path = SHORTCUT_PATH
            .append(entry_name)
            .ok_or(Error::FailedToGetShortcutFilePath)?;

        let shortcut = Shortcut::read_from_path(context, &shortcut_file_path, buffer).await?;

        Ok(shortcut)
    }

    pub fn from_str(string: &str) -> Result<Self> {
        miniserde::json::from_str(string).map_err(Error::FailedToDeserializeShortcut)
    }

    /// Resolve bundle-relative executable/asset arguments against the
    /// bundle root.
    ///
    /// A package starts its own programs only, directly or as the first argument
    /// of the WebAssembly runner. Another program, or an option of the runner,
    /// could do more than the manifest of the package permits.
    pub fn resolve_bundle_paths(&mut self, bundle: &Path) -> Result<()> {
        let owns = |value: &String| value.starts_with("@bundle/");
        if !owns(&self.command)
            && !(self.command == WEBASSEMBLY_RUNNER && self.arguments.first().is_some_and(owns))
        {
            return Err(Error::FailedToGetShortcutFilePath);
        }
        fn resolve(value: &str, bundle: &Path) -> Result<String> {
            let Some(relative) = value.strip_prefix("@bundle/") else {
                return Ok(value.to_string());
            };
            if relative.is_empty()
                || relative.contains('\\')
                || relative
                    .split('/')
                    .any(|segment| segment.is_empty() || segment == "." || segment == "..")
            {
                return Err(Error::FailedToGetShortcutFilePath);
            }
            bundle
                .append(relative)
                .map(|path| path.as_str().to_string())
                .ok_or(Error::FailedToGetShortcutFilePath)
        }
        self.command = resolve(&self.command, bundle)?;
        for arg in &mut self.arguments {
            *arg = resolve(arg, bundle)?;
        }
        Ok(())
    }

    /// Take the program and the arguments that the desk starts.
    ///
    /// A shortcut with `"terminal": true` starts Terminal with the command and
    /// its arguments, so that the user sees the output.
    pub fn take_launch(&mut self) -> (String, Vec<String>) {
        let command = core::mem::take(&mut self.command);
        let mut arguments = core::mem::take(&mut self.arguments);
        if !self.terminal {
            return (command, arguments);
        }
        arguments.insert(0, command);
        (TERMINAL_PATH.to_string(), arguments)
    }

    pub fn get_icon_color(&self) -> Color {
        Color::new(self.icon_color[0], self.icon_color[1], self.icon_color[2])
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::*;

    #[test]
    fn a_terminal_shortcut_starts_terminal_with_the_command() {
        let shortcut = |terminal: bool| {
            Shortcut::from_str(&alloc::format!(
                r#"{{"name":"List","command":"/binaries/list","arguments":["-l","a b"],"terminal":{terminal},"icon_string":"L","icon_color":[0,0,0]}}"#
            ))
            .unwrap()
        };

        let (command, arguments) = shortcut(false).take_launch();
        assert_eq!(command, "/binaries/list");
        assert_eq!(arguments, ["-l", "a b"]);

        let (command, arguments) = shortcut(true).take_launch();
        assert_eq!(command, "/applications/executables/terminal");
        assert_eq!(arguments, ["/binaries/list", "-l", "a b"]);
    }

    const SHORTCUT: &str = r#"{
        "$schema": "https://raw.githubusercontent.com/xila-project/applications/main/schemas/shell-shortcut.schema.json",
        "name": "Calculator",
        "command": "/applications/executables/wasm",
        "arguments": ["@bundle/executables/calculator.wasm", "--", "hello"],
        "terminal": false,
        "icon_string": "Ca",
        "icon_color": [158, 158, 158]
    }"#;

    #[test]
    fn named_bundle_shortcuts_share_a_root() {
        for filename in ["main.json", "alternate.json"] {
            assert!(is_bundle_shortcut(filename));
            let path =
                alloc::format!("/applications/bundles/dev.xila.calculator/shortcuts/{filename}");
            let root = bundle_root(Path::from_str(&path)).unwrap();
            assert_eq!(root.as_str(), "/applications/bundles/dev.xila.calculator");
        }
        for invalid in [
            ".hidden.json",
            "../escape.json",
            "nested/main.json",
            "main.txt",
        ] {
            assert!(!is_bundle_shortcut(invalid));
        }
    }

    #[test]
    fn resolves_bundle_relative_executable_without_manifest() {
        let mut shortcut = Shortcut::from_str(SHORTCUT).unwrap();
        shortcut
            .resolve_bundle_paths(Path::from_str("/applications/bundles/dev.xila.calculator"))
            .unwrap();
        assert_eq!(shortcut.command, "/applications/executables/wasm");
        assert_eq!(
            shortcut.arguments[0],
            "/applications/bundles/dev.xila.calculator/executables/calculator.wasm"
        );
        assert_eq!(shortcut.arguments[1], "--");
        assert_eq!(shortcut.arguments[2], "hello");
    }

    #[test]
    fn packaged_application_shortcuts_are_readable_and_bundle_relative() {
        for (identifier, executable, source) in [
            (
                "dev.xila.calculator",
                "calculator",
                include_str!("../../../calculator/shortcuts/main.json"),
            ),
            (
                "dev.xila.clock",
                "clock",
                include_str!("../../../clock/shortcuts/main.json"),
            ),
            (
                "dev.xila.weather",
                "weather",
                include_str!("../../../weather/shortcuts/main.json"),
            ),
            (
                "dev.xila.pixel-painter",
                "pixel_painter",
                include_str!("../../../pixel_painter/shortcuts/main.json"),
            ),
            (
                "dev.xila.tile-merge",
                "tile_merge",
                include_str!("../../../tile_merge/shortcuts/main.json"),
            ),
            (
                "dev.xila.serpent",
                "serpent",
                include_str!("../../../serpent/shortcuts/main.json"),
            ),
            (
                "dev.xila.text-editor",
                "text_editor",
                include_str!("../../../text_editor/shortcuts/main.json"),
            ),
            (
                "dev.xila.synth",
                "synth",
                include_str!("../../../synth/shortcuts/main.json"),
            ),
            (
                "dev.xila.digits",
                "digits",
                include_str!("../../../digits/shortcuts/main.json"),
            ),
            (
                "dev.xila.dashboard",
                "dashboard",
                include_str!("../../../dashboard/shortcuts/main.json"),
            ),
            (
                "dev.xila.home-assistant",
                "home_assistant",
                include_str!("../../../home_assistant/shortcuts/main.json"),
            ),
            (
                "dev.xila.shortcuts",
                "shortcuts",
                include_str!("../../../shortcuts/shortcuts/main.json"),
            ),
            (
                "dev.xila.hardware-lab",
                "hardware_lab",
                include_str!("../../../hardware_lab/shortcuts/main.json"),
            ),
        ] {
            let mut shortcut = Shortcut::from_str(source).unwrap();
            let path = alloc::format!("/applications/bundles/{identifier}");
            shortcut
                .resolve_bundle_paths(Path::from_str(&path))
                .unwrap();
            assert_eq!(shortcut.command, "/applications/executables/wasm");
            assert_eq!(
                shortcut.arguments,
                alloc::vec![alloc::format!("{path}/executables/{executable}.wasm")]
            );
        }
    }

    #[test]
    fn a_bundle_shortcut_starts_only_a_program_of_its_bundle() {
        let program = "@bundle/executables/a.wasm";
        for (accepted, command, arguments) in [
            (true, WEBASSEMBLY_RUNNER, &[program, "--", "/any"][..]),
            (true, "@bundle/executables/native", &[]),
            (false, WEBASSEMBLY_RUNNER, &[]),
            (false, WEBASSEMBLY_RUNNER, &["--developer-mode", program]),
            (false, WEBASSEMBLY_RUNNER, &["/temporary/a.wasm", program]),
            (
                false,
                "/applications/executables/command_line_shell",
                &[program],
            ),
        ] {
            let mut shortcut = Shortcut::from_str(SHORTCUT).unwrap();
            shortcut.command = command.into();
            shortcut.arguments = arguments.iter().map(ToString::to_string).collect();
            let resolved = shortcut.resolve_bundle_paths(Path::from_str("/applications/bundles/a"));
            assert_eq!(resolved.is_ok(), accepted, "{command} {arguments:?}");
        }
    }

    #[test]
    fn bundle_reference_cannot_escape_its_directory() {
        for path in [
            "@bundle/../escape",
            "@bundle/foo/../../escape",
            "@bundle/",
            "@bundle//x",
        ] {
            let mut shortcut = Shortcut::from_str(SHORTCUT).unwrap();
            shortcut.arguments[0] = path.into();
            assert!(
                shortcut
                    .resolve_bundle_paths(Path::from_str("/applications/bundles/test"))
                    .is_err()
            );
        }
    }
}
