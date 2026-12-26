#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

extern crate alloc;

use xila::{
    file_system::{AccessFlags, CreateFlags, Flags, Path},
    task::{self, TaskIdentifier},
    virtual_file_system::{File, VirtualFileSystem, hierarchy::ignore_already_exists_error},
};
use xila_shell_shortcut::{SHORTCUT_PATH, find_openers};

testing_support::instantiate_global_allocator!();

async fn write(file_system: &VirtualFileSystem, task: TaskIdentifier, path: &str, content: &str) {
    for (index, _) in path.match_indices('/').skip(1) {
        ignore_already_exists_error(
            file_system
                .create_directory(task, &Path::from_str(&path[..index]))
                .await,
        )
        .unwrap();
    }
    let mut file = File::open(
        file_system,
        task,
        Path::from_str(path),
        Flags::new(AccessFlags::Write, Some(CreateFlags::Create), None),
    )
    .await
    .unwrap();
    assert_eq!(file.write(content.as_bytes()).await.unwrap(), content.len());
    file.close(file_system).await.unwrap();
}

fn shortcut(name: &str, command: &str, extensions: &str) -> alloc::string::String {
    alloc::format!(
        r#"{{"name":"{name}","command":"{command}","arguments":[],"terminal":false,"icon_string":"","icon_color":[0,0,0],"file_extensions":{extensions}}}"#
    )
}

#[task::test]
async fn finds_the_applications_that_accept_the_type() {
    let context = testing::initialize(false, false).await.context;
    let file_system = context.virtual_file_system;
    let identifier = context.task_manager.get_current_task_identifier().await;
    let global = SHORTCUT_PATH.as_str();
    let bundle = "/applications/bundles/a/shortcuts";
    let native = "@bundle/executables/native";

    for (path, content) in [
        (
            alloc::format!("{global}/second.json"),
            shortcut("Second", "/binaries/second", r#"["txt"]"#),
        ),
        (
            alloc::format!("{global}/other.json"),
            shortcut("Other", "/binaries/other", r#"["png"]"#),
        ),
        (alloc::format!("{global}/damaged.json"), "{\"name\":".into()),
        (
            alloc::format!("{global}/wrong.json"),
            shortcut("Wrong", "/binaries/wrong", "\"txt\""),
        ),
        (
            alloc::format!("{bundle}/main.json"),
            shortcut("First", native, r#"["txt"]"#),
        ),
        // A package must not start a program that it does not own.
        (
            alloc::format!("{bundle}/foreign.json"),
            shortcut("Foreign", "/binaries/foreign", r#"["txt"]"#),
        ),
    ] {
        write(file_system, identifier, &path, &content).await;
    }

    let openers = find_openers(context, "/notes.txt").await;
    let commands: alloc::vec::Vec<_> = openers
        .iter()
        .map(|opener| {
            (
                opener.shortcut.name.as_str(),
                opener.shortcut.command.as_str(),
                opener.package.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        commands,
        [
            (
                "First",
                "/applications/bundles/a/executables/native",
                Some("a")
            ),
            ("Second", "/binaries/second", None),
        ]
    );
    assert!(find_openers(context, "/notes.zip").await.is_empty());
}
