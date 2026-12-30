use super::*;
use alloc::{boxed::Box, format, vec};
use core::num::NonZeroUsize;
use xila::executable::{ExecutableTrait, MainFuture, mount_executables};
#[cfg(feature = "factory-reset")]
use xila::internationalization::t;
use xila::task;

pub(crate) async fn shell() -> Shell {
    shell_with(testing::initialize(false, false).await).await
}

pub(crate) async fn shell_with(mut standard: Standard<'static>) -> Shell {
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    standard.standard_in = File::open(
        context.virtual_file_system,
        task,
        "/devices/standard_io/null",
        AccessFlags::Read.into(),
    )
    .await
    .unwrap();
    standard.standard_out = File::open(
        context.virtual_file_system,
        task,
        "/shell-output",
        Flags::new(
            AccessFlags::READ_WRITE,
            Some(CreateFlags::CREATE_TRUNCATE),
            None,
        ),
    )
    .await
    .unwrap();
    standard.standard_error = File::open(
        context.virtual_file_system,
        task,
        "/shell-errors",
        Flags::new(
            AccessFlags::READ_WRITE,
            Some(CreateFlags::CREATE_TRUNCATE),
            None,
        ),
    )
    .await
    .unwrap();
    Shell::new(standard).await
}

/// Run a built-in command and return its error. A command line only prints it.
/// The search path is empty: a test that finds a program uses `execute_line`.
pub(crate) async fn run(shell: &mut Shell, line: &str) -> Result<(), Error<'static>> {
    let arguments: Vec<String> = line.split(' ').map(String::from).collect();
    let arguments = arguments.leak();
    let Some(Run::Command {
        start,
        handles_stop_request,
    }) = Builtin::find(&arguments[0]).map(|builtin| builtin.run)
    else {
        panic!("{line}");
    };
    let mut options = Options::new(Arguments(arguments[1..].iter()));
    let mut context = CommandContext::new(shell);
    let result = dispatch(start, handles_stop_request, &mut context, &mut options, "").await;
    shell.standard.out().flush().await.unwrap();
    result
}

pub(crate) async fn contents(shell: &Shell, path: &str) -> String {
    let mut output = Vec::new();
    File::read_from_path(
        shell.context.virtual_file_system,
        shell.task,
        path,
        &mut output,
    )
    .await
    .unwrap();
    String::from_utf8(output).unwrap()
}

async fn write_file(shell: &Shell, path: &str, bytes: &[u8]) {
    let mut file = File::open(
        shell.context.virtual_file_system,
        shell.task,
        path,
        Flags::new(AccessFlags::Write, Some(CreateFlags::CREATE_TRUNCATE), None),
    )
    .await
    .unwrap();
    write_all(&mut file, bytes).await.unwrap();
    file.close(shell.context.virtual_file_system).await.unwrap();
}

#[task::test]
async fn shell_futures_reserve_no_space_for_rare_states() {
    use core::mem::{size_of, size_of_val};

    let mut shell = shell().await;
    let streams = size_of::<Standard<'static>>();
    let arguments = size_of_val(&shell.run_arguments(&[]));
    let pipeline = size_of_val(&shell.run_pipeline(&[]));
    // `sudo`, a built-in and the launch of a program have their own blocks.
    assert!(arguments < size_of_val(&shell.sudo(&[])));
    // A line holds the original streams one time during a redirection.
    assert!(pipeline < arguments + 2 * streams);
    // A line without a pipe reserves no space for the stages. With them, the future
    // holds the stages and the original streams.
    assert!(pipeline < size_of_val(&shell.run_stages(&[])) + streams);

    let session = size_of_val(&shell.main(Vec::new()));
    let entry = size_of_val(&crate::main(shell.standard, Vec::new()));
    // The shell already owns the streams when the entry future starts.
    assert!(entry < session + size_of::<Shell>() + streams);
}

#[task::test]
async fn launched_scripts_inherit_the_callers_directory() {
    let mut shell = shell().await;
    mount_executables!(
        shell.context,
        shell.context.virtual_file_system,
        shell.task,
        &[(&"/applications/executables/shell", crate::ShellExecutable)]
    )
    .await
    .unwrap();
    write_file(
        &shell,
        "/temporary/job",
        b"pwd\necho child > marker\ncd /\n",
    )
    .await;
    assert_eq!(shell.execute_line("cd /temporary").await.unwrap(), 0);

    for path in ["job", "/temporary/job"] {
        assert_eq!(
            shell
                .execute_line(&format!("/applications/executables/shell -s {path}"))
                .await
                .unwrap(),
            0
        );
        assert_eq!(contents(&shell, "/temporary/marker").await, "child\n");
        assert_eq!(shell.current_directory.as_str(), "/temporary");
    }
    assert_eq!(
        contents(&shell, "/shell-output").await,
        "/temporary\n/temporary\n"
    );
}

#[task::test]
async fn sequential_shell_invocations_do_not_accumulate_nesting_depth() {
    let mut shell = shell().await;
    for _ in 0..6 {
        assert_eq!(shell.main(vec!["true".into()]).await, Ok(()));
    }
    assert!(
        shell
            .context
            .task_manager
            .get_environment_variable(shell.task, crate::SCRIPT_DEPTH_VARIABLE)
            .is_err()
    );
}

#[task::test]
async fn shell_invocations_restore_inherited_depth_after_errors() {
    let mut shell = shell().await;
    shell
        .context
        .task_manager
        .set_environment_variable(shell.task, crate::SCRIPT_DEPTH_VARIABLE, "1")
        .unwrap();
    for arguments in [
        vec!["-s".into(), "/missing".into()],
        vec!["-c".into(), "echo '".into()],
    ] {
        assert!(shell.main(arguments).await.is_err());
        assert_eq!(
            shell
                .context
                .task_manager
                .get_environment_variable(shell.task, crate::SCRIPT_DEPTH_VARIABLE)
                .unwrap()
                .get_value(),
            "1"
        );
    }
}

#[task::test]
async fn script_mode_streams_commands_and_keeps_shell_state_without_consuming_stdin() {
    let mut shell = shell().await;
    write_file(
        &shell,
        "/script",
        b"\n# comment\nexport NAME='hello world'\ncd /temporary\necho \"$NAME\"\ncat\n",
    )
    .await;

    assert_eq!(
        shell.main(vec!["-s".into(), "/script".into()]).await,
        Ok(())
    );
    assert_eq!(contents(&shell, "/shell-output").await, "hello world\n");
    assert_eq!(shell.current_directory.as_str(), "/temporary");
    assert_eq!(
        shell
            .context
            .task_manager
            .get_environment_variable(shell.task, "NAME")
            .unwrap()
            .get_value(),
        "hello world"
    );
}

#[task::test]
async fn script_mode_handles_crlf_final_line_and_hash_quoting() {
    let mut shell = shell().await;
    write_file(
        &shell,
        "/script",
        b"echo \"a#b\" 'c#d' e\\#f # trailing comment\r\necho final",
    )
    .await;

    assert_eq!(
        shell.main(vec!["-s".into(), "/script".into()]).await,
        Ok(())
    );
    assert_eq!(
        contents(&shell, "/shell-output").await,
        "a#b c#d e#f\nfinal\n"
    );
}

#[task::test]
async fn script_mode_continues_after_command_failure_and_returns_last_status() {
    let mut shell = shell().await;
    write_file(&shell, "/script", b"false\necho continued\nfalse").await;

    assert_eq!(
        shell
            .main(vec!["-s".into(), "/script".into()])
            .await
            .unwrap_err()
            .get(),
        1
    );
    assert_eq!(contents(&shell, "/shell-output").await, "continued\n");
}

#[task::test]
async fn script_mode_reports_line_errors_stops_and_closes_the_file() {
    let mut shell = shell().await;
    write_file(
        &shell,
        "/script",
        b"echo first\necho 'unterminated\necho wrong\n",
    )
    .await;

    assert_eq!(
        shell
            .main(vec!["-s".into(), "/script".into()])
            .await
            .unwrap_err()
            .get(),
        2
    );
    assert_eq!(contents(&shell, "/shell-output").await, "first\n");
    assert!(
        contents(&shell, "/shell-errors")
            .await
            .contains("/script:2:")
    );
    assert_eq!(shell.execute_line("mv /script /renamed").await.unwrap(), 0);
}

#[task::test]
async fn script_mode_reports_missing_and_oversized_files_with_nonzero_status() {
    let mut shell = shell().await;
    assert_eq!(
        shell
            .main(vec!["-s".into(), "/missing-script".into()])
            .await
            .unwrap_err()
            .get(),
        1
    );
    assert!(
        contents(&shell, "/shell-errors")
            .await
            .contains("/missing-script")
    );

    let mut maximum_line = vec![b'#'; crate::tokenizer::MAX_INPUT_BYTES];
    maximum_line.extend_from_slice(b"\r\n");
    write_file(&shell, "/script", &maximum_line).await;
    assert_eq!(
        shell.main(vec!["-s".into(), "/script".into()]).await,
        Ok(())
    );

    write_file(
        &shell,
        "/script",
        &vec![b'a'; crate::tokenizer::MAX_INPUT_BYTES + 1],
    )
    .await;
    assert_eq!(
        shell
            .main(vec!["-s".into(), "/script".into()])
            .await
            .unwrap_err()
            .get(),
        2
    );
    assert!(
        contents(&shell, "/shell-errors")
            .await
            .contains("/script:1:")
    );

    let mut unreadable = File::open(
        shell.context.virtual_file_system,
        shell.task,
        "/unreadable-script",
        Flags::new(AccessFlags::Write, Some(CreateFlags::CREATE_TRUNCATE), None),
    )
    .await
    .unwrap();
    write_all(&mut unreadable, b"echo hidden\n").await.unwrap();
    unreadable
        .set_permissions(xila::file_system::Permissions::from_octal(0).unwrap())
        .await
        .unwrap();
    drop(unreadable);
    let administrator = shell
        .context
        .users_manager
        .get_user_identifier("administrator")
        .unwrap();
    shell
        .context
        .task_manager
        .set_user(shell.task, administrator)
        .unwrap();
    assert_eq!(
        shell
            .main(vec!["-s".into(), "/unreadable-script".into()])
            .await
            .unwrap_err()
            .get(),
        1
    );
    assert!(
        contents(&shell, "/shell-errors")
            .await
            .contains("/unreadable-script")
    );
}

#[task::test]
async fn quoting_expansion_and_short_circuit_keep_shell_state() {
    let mut shell = shell().await;
    assert_eq!(shell.execute_line("export NAME='hello world'; echo \"$NAME\" '$NAME' \\$NAME; false && echo wrong || echo fallback; true || echo wrong; echo $?").await.unwrap(), 0);
    assert_eq!(
        contents(&shell, "/shell-output").await,
        "hello world $NAME $NAME\nfallback\n0\n"
    );
    assert_eq!(
        shell
            .execute_line("cd /temporary && pwd; cd / | cat; pwd")
            .await
            .unwrap(),
        0
    );
    assert!(
        contents(&shell, "/shell-output")
            .await
            .ends_with("/temporary\n/temporary\n")
    );
    assert_eq!(shell.execute_line("false").await.unwrap(), 1);
    assert_eq!(shell.execute_line("missing-command").await.unwrap(), 127);
}

#[task::test]
async fn redirection_appends_truncates_and_reads_without_extra_newlines() {
    let mut shell = shell().await;
    assert_eq!(
        shell
            .execute_line("echo first>/one; echo second>>/one; cat</one>/copy")
            .await
            .unwrap(),
        0
    );
    assert_eq!(contents(&shell, "/copy").await, "first\nsecond\n");
    assert_eq!(
        shell.execute_line("echo x>/one; cat /one").await.unwrap(),
        0
    );
    assert_eq!(contents(&shell, "/one").await, "x\n");
    assert_eq!(contents(&shell, "/shell-output").await, "x\n");
    assert_eq!(
        shell
            .execute_line("cat /missing 2>/errors || echo recovered")
            .await
            .unwrap(),
        0
    );
    assert!(!contents(&shell, "/errors").await.is_empty());
    assert!(
        contents(&shell, "/shell-output")
            .await
            .ends_with("recovered\n")
    );
}

#[cfg(feature = "file-utilities")]
#[task::test]
async fn grep_streams_matching_lines_and_reports_status_and_line_errors() {
    let mut shell = shell().await;
    File::write_to_path(
        shell.context.virtual_file_system,
        shell.task,
        "/grep-input",
        b"miss\nhit one\nno match\nhit eof",
    )
    .await
    .unwrap();

    assert_eq!(
        shell
            .execute_line("grep hit /grep-input > /grep-output")
            .await
            .unwrap(),
        0
    );
    assert_eq!(contents(&shell, "/grep-output").await, "hit one\nhit eof");
    assert_eq!(
        shell.execute_line("grep absent /grep-input").await.unwrap(),
        1
    );

    assert_eq!(
        shell
            .execute_line("echo 'pipeline hit'|grep hit|cat>/grep-pipe")
            .await
            .unwrap(),
        0
    );
    assert_eq!(contents(&shell, "/grep-pipe").await, "pipeline hit\n");
    assert_eq!(
        shell
            .execute_line("echo 'dash hit'|grep hit -|cat>/grep-dash")
            .await
            .unwrap(),
        0
    );
    assert_eq!(contents(&shell, "/grep-dash").await, "dash hit\n");

    let long_line = vec![b'x'; 257];
    File::write_to_path(
        shell.context.virtual_file_system,
        shell.task,
        "/grep-long-line",
        &long_line,
    )
    .await
    .unwrap();
    assert_eq!(
        shell.execute_line("grep x /grep-long-line").await.unwrap(),
        1
    );
    assert!(
        contents(&shell, "/shell-errors")
            .await
            .contains(xila::internationalization::t!("errors.line_too_long"))
    );
}

struct ReadOne;
impl ExecutableTrait for ReadOne {
    fn main(mut standard: Standard<'static>, _: Vec<String>) -> MainFuture {
        alloc::boxed::Box::pin(async move {
            standard.input().read(&mut [0; 1]).await.unwrap();
            Ok(())
        })
    }
}
struct Fail;
impl ExecutableTrait for Fail {
    fn main(_: Standard<'static>, _: Vec<String>) -> MainFuture {
        alloc::boxed::Box::pin(async { Err(NonZeroUsize::new(7).unwrap()) })
    }
}

#[task::test]
async fn bounded_pipelines_stream_large_output_and_close_early_consumers() {
    let mut shell = shell().await;
    let context = shell.context;
    let task = shell.task;
    let virtual_file_system = context.virtual_file_system;
    mount_executables!(
        context,
        virtual_file_system,
        task,
        &[
            (&"/applications/executables/read-one", ReadOne),
            (&"/applications/executables/fail", Fail)
        ]
    )
    .await
    .unwrap();
    let payload = "x".repeat(3000);
    assert_eq!(
        shell
            .execute_line(&format!("echo '{payload}'|cat|cat>/copy"))
            .await
            .unwrap(),
        0
    );
    assert_eq!(contents(&shell, "/copy").await.len(), payload.len() + 1);
    assert_eq!(
        shell
            .execute_line(&format!(
                "echo '{payload}'|/applications/executables/read-one"
            ))
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        shell
            .execute_line("/applications/executables/fail && echo wrong || echo correct")
            .await
            .unwrap(),
        0
    );
    assert!(
        contents(&shell, "/shell-output")
            .await
            .ends_with("correct\n")
    );
    assert_eq!(
        shell
            .execute_line("true|/applications/executables/fail")
            .await
            .unwrap(),
        7
    );
    assert_eq!(
        shell
            .execute_line("/applications/executables/fail|true")
            .await
            .unwrap(),
        0
    );
}

/// A mounted executable that echoes each of its arguments on its own line.
struct Package;
impl ExecutableTrait for Package {
    fn main(mut standard: Standard<'static>, arguments: Vec<String>) -> MainFuture {
        Box::pin(async move {
            for argument in &arguments {
                write_all(standard.out(), format!("{argument}\n").as_bytes())
                    .await
                    .unwrap();
            }
            Ok(())
        })
    }
}

#[task::test]
async fn paths_resolution_runs_a_mounted_executable_and_which_finds_it() {
    let mut shell = shell().await;
    let context = shell.context;
    let task = shell.task;
    let virtual_file_system = context.virtual_file_system;

    // The first `PATH` entry (`/system/executables` exists in the default
    // hierarchy) holds a directory named like the command: it must not shadow
    // the executable mounted in the later entry.
    xila::virtual_file_system::Directory::create(
        virtual_file_system,
        task,
        "/system/executables/package",
    )
    .await
    .unwrap();
    mount_executables!(
        context,
        virtual_file_system,
        task,
        &[(&"/applications/executables/package", Package)]
    )
    .await
    .unwrap();
    context
        .task_manager
        .set_environment_variable(
            task,
            "PATH",
            "/system/executables:/applications/executables",
        )
        .unwrap();

    // A bare command name is resolved through `PATH` and runs with its arguments.
    assert_eq!(shell.execute_line("package alpha beta").await.unwrap(), 0);
    assert_eq!(contents(&shell, "/shell-output").await, "alpha\nbeta\n");

    // `which` resolves the same bare name through `PATH`.
    assert_eq!(shell.execute_line("which package").await.unwrap(), 0);
    assert_eq!(
        contents(&shell, "/shell-output").await,
        "alpha\nbeta\n/applications/executables/package\n"
    );

    // A directory given by path is not an executable.
    assert_ne!(shell.execute_line("which /applications").await.unwrap(), 0);
}

#[task::test]
async fn shell_startup_leaves_the_old_search_variable_untouched() {
    let standard = testing::initialize(false, false).await;
    let manager = standard.context.task_manager;
    let task = manager.get_current_task_identifier().await;
    manager
        .set_environment_variable(task, "Paths", "/system/executables")
        .unwrap();

    let _shell = Shell::new(standard).await;
    assert!(manager.get_environment_variable(task, "PATH").is_err());
    let old_variable = manager.get_environment_variable(task, "Paths").unwrap();
    assert_eq!(old_variable.get_value(), "/system/executables");
}

#[task::test]
async fn search_path_changes_apply_to_commands_scripts_and_child_tasks() {
    let mut shell = shell().await;
    mount_executables!(
        shell.context,
        shell.context.virtual_file_system,
        shell.task,
        &[
            (&"/applications/executables/package", Package),
            (&"/applications/executables/shell", crate::ShellExecutable),
        ]
    )
    .await
    .unwrap();
    write_file(&shell, "/temporary/path-script", b"package script\n").await;

    for (source, expected) in [
        ("export PATH=:/missing:applications/executables::", 0),
        ("package missing", 127),
        (
            "export PATH=/missing:/applications/executables:/applications/executables",
            0,
        ),
        ("which package", 0),
        ("which echo", 0),
        ("help package", 0),
        ("package 'one;two'|cat", 0),
        ("package background &", 0),
        ("shell -s /temporary/path-script", 0),
        ("export PATH=", 0),
        ("which package", 127),
        ("unset PATH", 0),
        ("package missing", 127),
        ("cd /applications/executables", 0),
        ("./package relative", 0),
    ] {
        assert_eq!(
            shell.execute_line(source).await.unwrap(),
            expected,
            "{source}"
        );
    }
    for job in shell.background_jobs.drain(..) {
        assert_eq!(job.join().await, 0);
    }
    let output = contents(&shell, "/shell-output").await;
    for expected in [
        "/applications/executables/package\n",
        "echo: shell built-in\n",
        "package: ",
        "one;two\n",
        "background\n",
        "script\n",
        "relative\n",
    ] {
        assert!(output.contains(expected), "{output:?}");
    }
}

#[task::test]
async fn lookup_and_start_failures_set_command_status() {
    let mut shell = shell().await;
    let path = "/temporary/plain";
    write_file(&shell, path, b"not an executable").await;
    assert_eq!(
        shell
            .execute_line("absent && echo wrong || echo $?")
            .await
            .unwrap(),
        0
    );
    assert_eq!(shell.execute_line(path).await.unwrap(), 126);
    assert_eq!(
        shell.execute_line("which /temporary/plain").await.unwrap(),
        126
    );
    shell
        .context
        .virtual_file_system
        .set_permissions(shell.task, path, xila::file_system::Permissions::EXECUTABLE)
        .await
        .unwrap();
    assert_eq!(
        shell
            .execute_line("/temporary/plain || echo $?")
            .await
            .unwrap(),
        0
    );
    assert_eq!(contents(&shell, "/shell-output").await, "127\n126\n");
}

#[task::test]
async fn malformed_source_does_not_execute_a_valid_prefix() {
    let mut shell = shell().await;
    assert!(
        shell
            .execute_line("echo changed>/must-not-exist; echo 'unfinished")
            .await
            .is_err()
    );
    assert!(
        File::open(
            shell.context.virtual_file_system,
            shell.task,
            "/must-not-exist",
            AccessFlags::Read.into()
        )
        .await
        .is_err()
    );
    assert_eq!(shell.execute_line("exit; echo wrong").await.unwrap(), 0);
    assert_eq!(contents(&shell, "/shell-output").await, "");
}

struct Delayed;
impl ExecutableTrait for Delayed {
    fn main(mut standard: Standard<'static>, _: Vec<String>) -> MainFuture {
        alloc::boxed::Box::pin(async move {
            assert_eq!(standard.input().read(&mut [0; 1]).await.unwrap(), 0);
            xila::task::sleep(core::time::Duration::from_millis(20)).await;
            write_all(standard.out(), b"background\n").await.unwrap();
            Ok(())
        })
    }
}
#[task::test]
async fn background_jobs_release_the_prompt_and_have_independent_input() {
    let mut shell = shell().await;
    let context = shell.context;
    let task = shell.task;
    let virtual_file_system = context.virtual_file_system;
    mount_executables!(
        context,
        virtual_file_system,
        task,
        &[(&"/applications/executables/delayed", Delayed)]
    )
    .await
    .unwrap();
    assert_eq!(
        shell
            .execute_line(
                "/applications/executables/delayed >/background & echo foreground>/foreground"
            )
            .await
            .unwrap(),
        0
    );
    assert!(!shell.background_jobs[0].is_finished());
    assert_eq!(contents(&shell, "/foreground").await, "foreground\n");
    for job in shell.background_jobs.drain(..) {
        assert_eq!(job.join().await, 0);
    }
    assert_eq!(contents(&shell, "/background").await, "background\n");
}

#[task::test]
async fn literal_arguments_are_not_reparsed_and_command_mode_returns_failure() {
    let mut shell = shell().await;
    assert_eq!(
        shell
            .run_arguments(&["echo".into(), "$literal; not syntax".into()])
            .await,
        0
    );
    shell.standard.out().flush().await.unwrap();
    assert_eq!(
        contents(&shell, "/shell-output").await,
        "$literal; not syntax\n"
    );
    assert_eq!(
        shell
            .main(vec!["-c".into(), "false".into()])
            .await
            .unwrap_err()
            .get(),
        1
    );
}

#[task::test]
async fn redirection_checks_existing_file_permissions_before_truncating() {
    let mut shell = shell().await;
    assert_eq!(
        shell
            .execute_line("echo original>/protected")
            .await
            .unwrap(),
        0
    );
    // Use the namespace API: read-only LittleFS opens cannot commit metadata.
    // Persist the fixture permissions instead of only changing an open cache.
    shell
        .context
        .virtual_file_system
        .set_permissions(
            shell.task,
            "/protected",
            xila::file_system::Permissions::from_octal(0o444).unwrap(),
        )
        .await
        .unwrap();
    let administrator = shell
        .context
        .users_manager
        .get_user_identifier("administrator")
        .unwrap();
    shell
        .context
        .task_manager
        .set_user(shell.task, administrator)
        .unwrap();
    assert_eq!(
        shell.execute_line("echo changed>/protected").await.unwrap(),
        1
    );
    assert_eq!(contents(&shell, "/protected").await, "original\n");
    assert_eq!(
        shell
            .execute_line("echo changed>/forbidden-new-file")
            .await
            .unwrap(),
        1
    );
    assert!(
        File::open(
            shell.context.virtual_file_system,
            shell.task,
            "/forbidden-new-file",
            AccessFlags::Read.into()
        )
        .await
        .is_err()
    );
}

#[task::test]
async fn duplicated_pipe_writers_must_all_close_before_eof() {
    let shell = shell().await;
    let (reader, writer) = File::create_unnamed_pipe(
        shell.context.virtual_file_system,
        8,
        StateFlags::from_bits_truncate(0),
    )
    .unwrap();
    let mut reader = reader;
    let duplicate = writer.duplicate().await.unwrap();
    writer
        .close(shell.context.virtual_file_system)
        .await
        .unwrap();
    duplicate
        .close(shell.context.virtual_file_system)
        .await
        .unwrap();
    assert_eq!(reader.read(&mut [0; 1]).await.unwrap(), 0);
    reader
        .close(shell.context.virtual_file_system)
        .await
        .unwrap();
}

#[task::test]
async fn duplicated_regular_streams_share_their_position() {
    let mut shell = shell().await;
    let mut duplicate = shell.standard.out().duplicate().await.unwrap();
    write_all(shell.standard.out(), b"a").await.unwrap();
    write_all(&mut duplicate, b"b").await.unwrap();
    write_all(shell.standard.out(), b"c").await.unwrap();
    duplicate.flush().await.unwrap();
    drop(duplicate);
    assert_eq!(contents(&shell, "/shell-output").await, "abc");
}

struct FailingFlush;
impl xila::file_system::DirectBaseOperations for FailingFlush {
    fn read(
        &self,
        _cx: &mut core::task::Context<'_>,
        _: &mut [u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        xila::file_system::ready(|| Ok(0))
    }
    fn write(
        &self,
        _cx: &mut core::task::Context<'_>,
        bytes: &[u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        xila::file_system::ready(|| Ok(bytes.len()))
    }
    fn flush(
        &self,
        _cx: &mut core::task::Context<'_>,
    ) -> core::task::Poll<xila::io_error::Result<()>> {
        xila::file_system::ready(|| Err(xila::io_error::Kind::InputOutput))
    }
}
impl xila::file_system::MountOperations for FailingFlush {}
impl xila::file_system::CharacterDevice for FailingFlush {}

struct FailingRead;
impl xila::file_system::DirectBaseOperations for FailingRead {
    fn read(
        &self,
        _cx: &mut core::task::Context<'_>,
        _: &mut [u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        xila::file_system::ready(|| Err(xila::io_error::Kind::InputOutput))
    }
    fn write(
        &self,
        _cx: &mut core::task::Context<'_>,
        bytes: &[u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        xila::file_system::ready(|| Ok(bytes.len()))
    }
    fn flush(
        &self,
        _cx: &mut core::task::Context<'_>,
    ) -> core::task::Poll<xila::io_error::Result<()>> {
        xila::file_system::ready(|| Ok(()))
    }
}
impl xila::file_system::MountOperations for FailingRead {
    fn unmount(&self) -> xila::io_error::Result<()> {
        Ok(())
    }
}
impl xila::file_system::CharacterDevice for FailingRead {}

#[task::test]
async fn script_mode_reports_read_errors_and_closes_the_script_file() {
    let mut shell = shell().await;
    shell
        .context
        .virtual_file_system
        .mount_character_device(shell.task, "/devices/failing-read", FailingRead)
        .await
        .unwrap();

    assert_eq!(
        shell
            .main(vec!["-s".into(), "/devices/failing-read".into()])
            .await
            .unwrap_err()
            .get(),
        2
    );
    assert!(
        contents(&shell, "/shell-errors")
            .await
            .contains("/devices/failing-read:1:")
    );
    shell
        .context
        .virtual_file_system
        .unmount(&"/devices/failing-read", false)
        .await
        .unwrap();
}

#[task::test]
async fn script_mode_rejects_shell_nesting_beyond_the_limit() {
    let mut shell = shell().await;
    shell
        .context
        .task_manager
        .set_environment_variable(
            shell.task,
            crate::SCRIPT_DEPTH_VARIABLE,
            &crate::MAX_SHELL_DEPTH.to_string(),
        )
        .unwrap();

    assert_eq!(
        shell
            .main(vec!["-s".into(), "/script".into()])
            .await
            .unwrap_err()
            .get(),
        2
    );
    assert!(
        contents(&shell, "/shell-errors")
            .await
            .contains("/script: Maximum nested shell depth exceeded")
    );
}

#[task::test]
async fn script_mode_exit_stops_execution_and_closes_the_file() {
    let mut shell = shell().await;
    write_file(&shell, "/script", b"exit\necho wrong\n").await;

    assert_eq!(
        shell.main(vec!["-s".into(), "/script".into()]).await,
        Ok(())
    );
    assert_eq!(contents(&shell, "/shell-output").await, "");
    shell
        .context
        .virtual_file_system
        .rename(shell.task, &"/script", &"/renamed-script")
        .await
        .unwrap();
}

#[task::test]
async fn pipeline_flush_failures_control_conditional_execution() {
    let mut shell = shell().await;
    shell
        .context
        .virtual_file_system
        .mount_character_device(shell.task, "/devices/failing-flush", FailingFlush)
        .await
        .unwrap();
    assert_eq!(
        shell
            .execute_line("echo value|cat>/devices/failing-flush && echo wrong")
            .await
            .unwrap(),
        1
    );
    assert_eq!(contents(&shell, "/shell-output").await, "");
}

#[task::test]
async fn expansion_is_bounded_and_does_not_reinterpret_variable_contents() {
    let mut shell = shell().await;
    shell
        .context
        .task_manager
        .set_environment_variable(shell.task, "VALUE", "one two; echo wrong")
        .unwrap();
    assert_eq!(
        shell
            .execute_line("echo ${VALUE} '$VALUE' \"$MISSING\"")
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        contents(&shell, "/shell-output").await,
        "one two; echo wrong $VALUE \n"
    );
    shell
        .context
        .task_manager
        .set_environment_variable(shell.task, "VALUE", &"x".repeat(MAX_EXPANDED_BYTES))
        .unwrap();
    assert_eq!(shell.execute_line("echo $VALUE").await.unwrap(), 1);
}

#[task::test]
async fn duplicated_device_keeps_its_mount_busy() {
    let shell = shell().await;
    let filesystem = shell.context.virtual_file_system;
    filesystem
        .mount_character_device(shell.task, "/devices/duplicate", drivers_core::NullDevice)
        .await
        .unwrap();
    let original = File::open(
        filesystem,
        shell.task,
        "/devices/duplicate",
        AccessFlags::Read.into(),
    )
    .await
    .unwrap();
    let duplicate = original.duplicate().await.unwrap();
    drop(original);
    assert_eq!(
        filesystem.unmount(&"/devices/duplicate", false).await,
        Err(xila::io_error::Kind::ResourceBusy)
    );
    drop(duplicate);
}

#[task::test]
async fn interactive_eof_executes_the_final_line_once() {
    let mut shell = shell().await;
    shell
        .context
        .task_manager
        .set_environment_variable(shell.task, "User", "root")
        .unwrap();
    // Create input directly so EOF, rather than a trailing newline, ends the command.
    let mut input = File::open(
        shell.context.virtual_file_system,
        shell.task,
        "/shell-input",
        Flags::new(
            AccessFlags::READ_WRITE,
            Some(CreateFlags::CREATE_TRUNCATE),
            None,
        ),
    )
    .await
    .unwrap();
    write_all(&mut input, b"echo final").await.unwrap();
    input
        .set_position(&xila::file_system::Position::Start(0))
        .await
        .unwrap();
    shell.standard.standard_in = input;
    shell.main(Vec::new()).await.unwrap();
    let output = contents(&shell, "/shell-output").await;
    assert_eq!(output.matches("final\n").count(), 1);
}

#[task::test]
async fn utility_commands_compose_with_streaming_and_redirection() {
    let mut shell = shell().await;
    assert_eq!(
        shell
            .execute_line("sleep 0 && help sleep | cat > /sleep-help")
            .await
            .unwrap(),
        0
    );
    assert!(
        contents(&shell, "/sleep-help")
            .await
            .contains("Usage: sleep")
    );
    assert_eq!(
        shell
            .execute_line(
                "mkdir /utility-tree; echo saved > /utility-tree/file; chmod 600 /utility-tree/file"
            )
            .await
            .unwrap(),
        0
    );
    #[cfg(feature = "file-utilities")]
    {
        assert_eq!(
            shell
                .execute_line("tree -L 1 /utility-tree | cat > /tree-output")
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            contents(&shell, "/tree-output").await,
            "/utility-tree\n|-- file\n"
        );
        assert_eq!(shell.execute_line("mkdir /utility-tree/sub; echo found > /utility-tree/sub/target.txt; find /utility-tree --name target.txt --type f > /find-output").await.unwrap(), 0);
        assert_eq!(
            contents(&shell, "/find-output").await,
            "/utility-tree/sub/target.txt\n"
        );
    }
    assert_eq!(
        shell
            .context
            .virtual_file_system
            .get_statistics(&"/utility-tree/file")
            .await
            .unwrap()
            .permissions
            .as_u16(),
        0o600
    );
    assert_eq!(
        shell
            .execute_line("false 2> /false-errors || true")
            .await
            .unwrap(),
        0
    );
    assert_eq!(contents(&shell, "/false-errors").await, "");
    let line = "mkdir '/a dir'; echo text > '/a dir/x: y?'; cd '/a dir'; cp 'x: y?' /copy";
    assert_eq!(shell.execute_line(line).await.unwrap(), 0);
    assert_eq!(contents(&shell, "/copy").await, "text\n");
}

#[task::test]
async fn realpath_resolves_relative_and_multiple_existing_operands() {
    let mut shell = shell().await;
    assert_eq!(
        shell
            .execute_line("mkdir /realpath; echo value > /realpath/file; cd /realpath; realpath . file /realpath/../realpath/file /../realpath")
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        contents(&shell, "/shell-output").await,
        "/realpath\n/realpath/file\n/realpath/file\n/realpath\n"
    );
    assert_eq!(shell.execute_line("help realpath").await.unwrap(), 0);
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains("Usage: realpath PATH...")
    );
}

#[task::test]
async fn realpath_rejects_missing_operands() {
    let mut shell = shell().await;
    assert_eq!(shell.execute_line("realpath /missing").await.unwrap(), 1);
    assert_eq!(contents(&shell, "/shell-output").await, "");
}

#[task::test]
async fn mv_renames_a_file_to_a_new_path() {
    let mut shell = shell().await;
    assert_eq!(
        shell
            .execute_line("echo moved > /mv-source; mv /mv-source /mv-destination")
            .await
            .unwrap(),
        0
    );
    assert_eq!(contents(&shell, "/mv-destination").await, "moved\n");
    assert!(
        shell
            .context
            .virtual_file_system
            .get_statistics(&"/mv-source")
            .await
            .is_err()
    );
}

#[task::test]
async fn mv_rejects_invalid_operands_and_reports_rename_errors() {
    let mut shell = shell().await;
    assert_eq!(shell.execute_line("mv").await.unwrap(), 1);
    assert_eq!(shell.execute_line("mv source").await.unwrap(), 1);
    assert_eq!(
        shell
            .execute_line("mv source destination extra")
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        shell
            .execute_line("mv -f source destination")
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        shell
            .execute_line("echo source > /mv-error-source; echo destination > /mv-error-destination; mv /missing /new")
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        shell
            .execute_line("mv /mv-error-source /mv-error-destination")
            .await
            .unwrap(),
        0
    );
    assert_eq!(contents(&shell, "/mv-error-destination").await, "source\n");
    assert!(
        shell
            .context
            .virtual_file_system
            .get_statistics(&"/mv-error-source")
            .await
            .is_err()
    );
}

#[task::test]
async fn mv_checks_write_permission_on_both_parent_directories() {
    use xila::users::{GroupIdentifier, UserIdentifier};

    let mut shell = shell().await;
    assert_eq!(
        shell
            .execute_line("mkdir /mv-protected; echo protected > /mv-protected/source")
            .await
            .unwrap(),
        0
    );

    let owner = UserIdentifier::new(265);
    let other = UserIdentifier::new(266);
    for (user, name) in [(owner, "mv_owner"), (other, "mv_other")] {
        shell
            .context
            .users_manager
            .add_user(
                user,
                name,
                GroupIdentifier::ROOT,
                &alloc::format!("/users/{name}"),
            )
            .unwrap();
    }

    let vfs = shell.context.virtual_file_system;
    vfs.set_ownership(shell.task, "/mv-protected", Some(owner), None)
        .await
        .unwrap();
    vfs.set_permissions(
        shell.task,
        "/mv-protected",
        xila::file_system::Permissions::from_octal(0o700).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        shell
            .execute_line("mkdir /mv-public; echo public > /mv-public/source")
            .await
            .unwrap(),
        0
    );
    vfs.set_ownership(shell.task, "/mv-public", Some(other), None)
        .await
        .unwrap();
    vfs.set_permissions(
        shell.task,
        "/mv-public",
        xila::file_system::Permissions::from_octal(0o700).unwrap(),
    )
    .await
    .unwrap();

    shell
        .context
        .task_manager
        .set_user(shell.task, other)
        .unwrap();
    assert_eq!(
        shell
            .execute_line("mv /mv-protected/source /mv-protected/denied")
            .await
            .unwrap(),
        1
    );
    // The rejected operation must leave the source in place. Check it as its
    // owner because the current user cannot traverse this directory.
    shell
        .context
        .task_manager
        .set_user(shell.task, owner)
        .unwrap();
    assert!(vfs.get_statistics(&"/mv-protected/source").await.is_ok());
    shell
        .context
        .task_manager
        .set_user(shell.task, other)
        .unwrap();
    assert_eq!(
        shell
            .execute_line("mv /mv-public/source /mv-protected/denied")
            .await
            .unwrap(),
        1
    );
    assert!(vfs.get_statistics(&"/mv-public/source").await.is_ok());

    shell
        .context
        .task_manager
        .set_user(shell.task, owner)
        .unwrap();
    assert_eq!(
        shell
            .execute_line("mv /mv-protected/source /mv-protected/allowed")
            .await
            .unwrap(),
        0
    );
    assert!(vfs.get_statistics(&"/mv-protected/source").await.is_err());
}

#[task::test]
async fn rename_checks_parent_paths_relative_to_the_mounted_filesystem() {
    let shell = shell().await;
    let device = xila::file_system::MemoryDevice::<512>::new_static(1024 * 512);
    little_fs::FileSystem::format(device, little_fs::Options::new(256)).unwrap();
    let file_system = little_fs::FileSystem::new(device, little_fs::Options::new(256)).unwrap();
    xila::file_system::FileSystemOperations::set_attributes(
        &file_system,
        xila::file_system::Path::ROOT,
        &xila::file_system::Attributes::new()
            .set_user(xila::users::UserIdentifier::ROOT)
            .set_group(xila::users::GroupIdentifier::ROOT)
            .set_permissions(xila::file_system::Permissions::ALL_FULL),
    )
    .unwrap();
    let source_path = xila::file_system::Path::from_str("/source");
    xila::file_system::FileSystemOperations::create_file(
        &file_system,
        source_path,
        &xila::file_system::Attributes::new(),
    )
    .unwrap();
    xila::file_system::FileSystemOperations::set_attributes(
        &file_system,
        source_path,
        &xila::file_system::Attributes::new()
            .set_user(xila::users::UserIdentifier::ROOT)
            .set_group(xila::users::GroupIdentifier::ROOT)
            .set_permissions(xila::file_system::Permissions::FILE_DEFAULT)
            .set_kind(xila::file_system::Kind::File),
    )
    .unwrap();

    let vfs = shell.context.virtual_file_system;
    vfs.mount_file_system(file_system, "/mv-nested-mount", shell.task)
        .await
        .unwrap();

    vfs.rename(
        shell.task,
        &"/mv-nested-mount/source",
        &"/mv-nested-mount/destination",
    )
    .await
    .unwrap();
}

/// Scripted standard input that keeps terminal attributes and records, for
/// every byte read, whether echo was on at that moment.
///
/// Getting the attributes fails with `get_error` when it is set, and each
/// attempt to set them fails with the next entry of `set_errors` (`None`
/// or no entry left: the attempt succeeds).
pub(crate) struct LoginTerminalState {
    #[cfg(feature = "terminal-interrupt")]
    foreground: std::sync::Mutex<Option<task::ForegroundTask>>,
    input: std::sync::Mutex<(Vec<u8>, Vec<bool>)>,
    attributes: std::sync::Mutex<xila::file_system::character_device::TerminalAttributes>,
    get_error: Option<xila::io_error::Kind>,
    set_errors: std::sync::Mutex<Vec<Option<xila::io_error::Kind>>>,
    set_attempts: std::sync::Mutex<usize>,
    /// While set, reads stay pending.
    blocked: std::sync::Mutex<bool>,
    /// Fail one read after this many bytes have been read.
    read_error_after: std::sync::Mutex<Option<usize>>,
    /// Keep reads pending once this many bytes have been read.
    pause_after: std::sync::Mutex<Option<usize>>,
    /// When set, setting attributes reports success but changes nothing.
    ignores_changes: bool,
    /// While set, the device is a graphical terminal and records its output.
    graphical_output: std::sync::Mutex<Option<Vec<u8>>>,
}

impl LoginTerminalState {
    pub(crate) fn new(input: &[u8]) -> &'static Self {
        Self::with_failures(input, None, &[])
    }

    fn with_failures(
        input: &[u8],
        get_error: Option<xila::io_error::Kind>,
        set_errors: &[Option<xila::io_error::Kind>],
    ) -> &'static Self {
        Self::build(input, get_error, set_errors, false)
    }

    /// A terminal that accepts attribute changes without applying them.
    fn ignoring_changes(input: &[u8]) -> &'static Self {
        Self::build(input, None, &[], true)
    }

    fn build(
        input: &[u8],
        get_error: Option<xila::io_error::Kind>,
        set_errors: &[Option<xila::io_error::Kind>],
        ignores_changes: bool,
    ) -> &'static Self {
        Box::leak(Box::new(Self {
            #[cfg(feature = "terminal-interrupt")]
            foreground: std::sync::Mutex::new(None),
            input: std::sync::Mutex::new((input.iter().rev().copied().collect(), Vec::new())),
            attributes: std::sync::Mutex::new(
                xila::file_system::character_device::TerminalAttributes::INTERACTIVE,
            ),
            get_error,
            set_errors: std::sync::Mutex::new(set_errors.iter().rev().copied().collect()),
            set_attempts: std::sync::Mutex::new(0),
            blocked: std::sync::Mutex::new(false),
            read_error_after: std::sync::Mutex::new(None),
            pause_after: std::sync::Mutex::new(None),
            ignores_changes,
            graphical_output: std::sync::Mutex::new(None),
        }))
    }

    /// A graphical terminal, which needs a full line redraw.
    #[cfg(feature = "line-editing")]
    fn graphical(input: &[u8]) -> &'static Self {
        let state = Self::new(input);
        *state.graphical_output.lock().unwrap() = Some(Vec::new());
        state
    }

    pub(crate) fn set_blocked(&self, blocked: bool) {
        *self.blocked.lock().unwrap() = blocked;
    }

    /// Keep reads pending once `count` bytes have been read, until
    /// [`Self::resume`].
    fn pause_after(&self, count: usize) {
        *self.pause_after.lock().unwrap() = Some(count);
    }

    fn resume(&self) {
        *self.pause_after.lock().unwrap() = None;
    }

    /// Wait until the Shell has read `expected` bytes, which it must not exceed.
    async fn wait_for_pause(&self, expected: usize) {
        let deadline = std::time::Instant::now() + core::time::Duration::from_secs(5);
        loop {
            let actual = self.read_count();
            assert!(
                actual <= expected,
                "Shell read {actual} bytes. Expected a pause at {expected} bytes."
            );
            if actual == expected {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Shell timed out waiting for the pause at {expected} bytes. Read {actual} bytes."
            );
            xila::task::sleep(core::time::Duration::from_millis(1)).await;
        }
    }

    /// Number of bytes read so far.
    fn read_count(&self) -> usize {
        self.input.lock().unwrap().1.len()
    }

    /// Input not read yet.
    fn unread(&self) -> Vec<u8> {
        self.input.lock().unwrap().0.iter().rev().copied().collect()
    }

    fn set_attempts(&self) -> usize {
        *self.set_attempts.lock().unwrap()
    }

    fn echo_per_byte(&self) -> Vec<bool> {
        self.input.lock().unwrap().1.clone()
    }

    pub(crate) fn attributes(&self) -> xila::file_system::character_device::TerminalAttributes {
        *self.attributes.lock().unwrap()
    }
}

pub(crate) struct LoginTerminal(pub(crate) &'static LoginTerminalState);

impl xila::file_system::DirectBaseOperations for LoginTerminal {
    fn read(
        &self,
        _: &mut core::task::Context<'_>,
        buffer: &mut [u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        if *self.0.blocked.lock().unwrap() {
            return core::task::Poll::Pending;
        }
        let echo = self.0.attributes().is_echo_enabled();
        let (remaining, echo_per_byte) = &mut *self.0.input.lock().unwrap();
        if *self.0.pause_after.lock().unwrap() == Some(echo_per_byte.len()) {
            return core::task::Poll::Pending;
        }
        let mut read_error_after = self.0.read_error_after.lock().unwrap();
        if *read_error_after == Some(echo_per_byte.len()) {
            *read_error_after = None;
            return core::task::Poll::Ready(Err(xila::io_error::Kind::InputOutput));
        }
        let Some(byte) = remaining.pop() else {
            return core::task::Poll::Ready(Ok(0));
        };
        buffer[0] = byte;
        echo_per_byte.push(echo);
        core::task::Poll::Ready(Ok(1))
    }

    fn write(
        &self,
        _: &mut core::task::Context<'_>,
        buffer: &[u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        if let Some(output) = &mut *self.0.graphical_output.lock().unwrap() {
            output.extend_from_slice(buffer);
        }
        core::task::Poll::Ready(Ok(buffer.len()))
    }

    fn control(
        &self,
        _context: &mut core::task::Context<'_>,
        command: xila::file_system::ControlCommandIdentifier,
        input: &xila::shared::AnyByLayout,
        output: &mut xila::shared::AnyByLayout,
    ) -> core::task::Poll<xila::io_error::Result<()>> {
        use xila::file_system::{
            ControlCommand,
            character_device::{GET_TERMINAL_ATTRIBUTES, IS_A_TERMINAL, SET_TERMINAL_ATTRIBUTES},
        };
        let graphical = self.0.graphical_output.lock().unwrap().is_some();
        xila::file_system::ready(|| match command {
            #[cfg(feature = "terminal-interrupt")]
            xila::file_system::character_device::SET_FOREGROUND_TASK::IDENTIFIER => {
                let generation =
                    *xila::file_system::character_device::SET_FOREGROUND_TASK::cast_input(input)?;
                let mut foreground = self.0.foreground.lock().unwrap();
                if generation == 0 {
                    *foreground = None;
                } else {
                    *foreground = Some(task::get_instance().foreground_task(_context, generation)?);
                }
                Ok(())
            }
            IS_A_TERMINAL::IDENTIFIER if graphical => {
                *IS_A_TERMINAL::cast_output(output)? = 1;
                Ok(())
            }
            #[cfg(feature = "line-editing")]
            crate::interactive::REQUIRES_FULL_LINE_REDRAW::IDENTIFIER if graphical => Ok(()),
            GET_TERMINAL_ATTRIBUTES::IDENTIFIER => {
                if let Some(error) = self.0.get_error {
                    return Err(error);
                }
                *GET_TERMINAL_ATTRIBUTES::cast_output(output)? = self.0.attributes();
                Ok(())
            }
            SET_TERMINAL_ATTRIBUTES::IDENTIFIER => {
                *self.0.set_attempts.lock().unwrap() += 1;
                if let Some(error) = self.0.set_errors.lock().unwrap().pop().flatten() {
                    return Err(error);
                }
                if self.0.ignores_changes {
                    return Ok(());
                }
                *self.0.attributes.lock().unwrap() = *SET_TERMINAL_ATTRIBUTES::cast_input(input)?;
                Ok(())
            }
            _ => Err(xila::io_error::Kind::Unsupported),
        })
    }
}

impl xila::file_system::MountOperations for LoginTerminal {}
impl xila::file_system::DirectCharacterDevice for LoginTerminal {}

async fn shell_with_login_terminal(
    path: &str,
    input: &[u8],
) -> (Shell, &'static LoginTerminalState) {
    shell_with_scripted_terminal(path, LoginTerminalState::new(input)).await
}

/// Replace the seeded account manager with an empty manager for first-login tests.
async fn shell_without_account(input: &[u8]) -> (Shell, &'static LoginTerminalState) {
    let (mut shell, state) = shell_with_login_terminal("/devices/first_login", input).await;
    let old_context = shell.context;
    shell
        .context
        .task_manager
        .set_user(shell.task, xila::users::UserIdentifier::ROOT)
        .unwrap();
    // Without its home too: a new account does not get the identifier of a home owner,
    // and the file system knows only the users of the first manager.
    for path in [
        "/system/accounts/users/administrator",
        "/users/administrator",
    ] {
        old_context
            .virtual_file_system
            .remove(shell.task, path)
            .await
            .unwrap();
    }
    let users = Box::leak(Box::new(xila::users::Manager::new()));
    let context = Box::leak(Box::new(xila::executable::ExecutableContext::new(
        old_context.task_manager,
        users,
        old_context.virtual_file_system,
        old_context.time_manager,
    )));
    users
        .add_group(
            xila::users::names::SUDO_GROUP_IDENTIFIER,
            xila::users::names::SUDO_GROUP_NAME,
            &[],
        )
        .unwrap();
    shell.context = context;
    (shell, state)
}

#[task::test]
async fn login_creates_the_first_account_and_starts_its_session() {
    let password = "first-password";
    let input = format!("alice\n{password}\n{password}\n");
    let (mut shell, _) = shell_without_account(input.as_bytes()).await;
    assert_eq!(
        shell.authenticate().await.unwrap().as_deref(),
        Some("alice")
    );
    let user = shell
        .context
        .users_manager
        .get_user_identifier("alice")
        .unwrap();
    assert_eq!(
        shell.context.task_manager.get_user(shell.task).unwrap(),
        user
    );
}

#[task::test]
async fn login_refuses_invalid_first_account_fields() {
    for input in [
        "\npassword\npassword\n",
        "alice\n\n\n",
        "alice\npassword\nother\n",
        "1alice\npassword\npassword\n",
    ] {
        let (mut shell, _) = shell_without_account(input.as_bytes()).await;
        assert!(shell.authenticate().await.is_err(), "input: {input:?}");
    }
}

#[task::test]
async fn login_goes_back_to_the_normal_login_when_another_login_creates_the_first_account() {
    use embassy_futures::join::join;

    let other_password = "other-password";
    // The first form reads three lines. Another login creates its account
    // while the Shell waits for the confirmation. The second call is the next
    // iteration of the login loop: a normal login of the other account.
    let first_form = "alice\nfirst-password\n";
    let input = format!("{first_form}first-password\nbob\n{other_password}\n");
    let (mut shell, state) = shell_without_account(input.as_bytes()).await;
    state.pause_after(first_form.len());
    let context = shell.context;
    let task = shell.task;

    let (first_result, other_user) = join(shell.authenticate(), async {
        // The Shell has read the first two lines and is at the confirmation
        // prompt.
        state.wait_for_pause(first_form.len()).await;
        let authentication_context = xila::authentication::Context {
            virtual_file_system: context.virtual_file_system,
            task_manager: context.task_manager,
            users_manager: context.users_manager,
            task,
        };
        let user = xila::authentication::user::create_first_user(
            &authentication_context,
            "bob",
            other_password,
        )
        .await
        .unwrap();
        state.resume();
        // Poll the Shell again.
        let mut yielded = false;
        core::future::poll_fn(|context| {
            if yielded {
                core::task::Poll::Ready(())
            } else {
                yielded = true;
                context.waker().wake_by_ref();
                core::task::Poll::Pending
            }
        })
        .await;
        user
    })
    .await;

    // The Shell reports the error and starts no session.
    assert!(matches!(
        first_result,
        Err(crate::Error::AuthenticationFailed(
            xila::authentication::Error::AccountAlreadyExists
        ))
    ));
    assert!(context.users_manager.get_user_identifier("alice").is_err());
    assert_eq!(
        context.task_manager.get_user(task).unwrap(),
        xila::users::UserIdentifier::ROOT
    );

    // The next iteration of the login loop asks for the normal login.
    assert_eq!(shell.authenticate().await.unwrap().as_deref(), Some("bob"));
    assert_eq!(context.task_manager.get_user(task).unwrap(), other_user);
    shell.standard.out().flush().await.unwrap();
    let output = contents(&shell, "/shell-output").await;
    let create_account = xila::internationalization::t!("authentication.prompts.create_account");
    assert_eq!(
        output.matches(create_account).count(),
        1,
        "the account creation form is shown once: {output:?}"
    );
}

async fn shell_with_scripted_terminal(
    path: &str,
    state: &'static LoginTerminalState,
) -> (Shell, &'static LoginTerminalState) {
    let mut shell = shell().await;
    let file_system = shell.context.virtual_file_system;
    file_system
        .mount_character_device(shell.task, path, LoginTerminal(state))
        .await
        .unwrap();
    // Like `Standard::open`, standard input is opened read-only.
    shell.standard.standard_in =
        File::open(file_system, shell.task, path, AccessFlags::Read.into())
            .await
            .unwrap();
    (shell, state)
}

/// The graphical Terminal commits the edited command to its scrollback when it
/// receives a line feed. A line feed before the end of the edit therefore
/// repeats the command for each new character (applications#540).
#[cfg(feature = "line-editing")]
#[task::test]
async fn graphical_terminal_receives_a_long_command_without_line_breaks() {
    let command = format!("true {}", "x".repeat(200));
    let path = "/devices/graphical_terminal";
    let state = LoginTerminalState::graphical(format!("{command}\n").as_bytes());
    let (mut shell, state) = shell_with_scripted_terminal(path, state).await;
    shell.standard.standard_out = File::open(
        shell.context.virtual_file_system,
        shell.task,
        path,
        AccessFlags::Write.into(),
    )
    .await
    .unwrap();

    shell.main_interactive().await.unwrap();

    let output = state.graphical_output.lock().unwrap().take().unwrap();
    let output = String::from_utf8(output).unwrap();
    let (_, edit) = output.split_once("\x1b7").unwrap();
    let (edit, _) = edit.split_once("\r\n").unwrap();
    assert!(!edit.contains('\n'));
    assert!(edit.ends_with(&command));
}

#[cfg(all(feature = "line-editing", feature = "file-utilities"))]
#[task::test]
async fn only_a_terminal_gets_question_marks_for_control_characters_in_names() {
    let path = "/devices/listing_terminal";
    let state = LoginTerminalState::graphical(b"");
    let (mut shell, state) = shell_with_scripted_terminal(path, state).await;
    run(&mut shell, "mkdir /listing").await.unwrap();
    let name = "\u{e9}\u{1b}[2J\n\u{85}z";
    write_file(&shell, &format!("/listing/{name}"), b"").await;
    let shown = "\u{e9}?[2J??z";

    let lines = [
        "ls /listing",
        "ls -l /listing",
        "find /listing",
        "tree /listing",
    ];
    for line in lines {
        run(&mut shell, line).await.unwrap();
    }
    let output = contents(&shell, "/shell-output").await;
    assert_eq!(output.matches(name).count(), lines.len(), "{output:?}");
    assert!(!output.contains(shown));

    shell.standard.standard_out = File::open(
        shell.context.virtual_file_system,
        shell.task,
        path,
        AccessFlags::Write.into(),
    )
    .await
    .unwrap();
    for line in lines {
        run(&mut shell, line).await.unwrap();
    }
    let output = state.graphical_output.lock().unwrap().take().unwrap();
    let output = String::from_utf8(output).unwrap();
    assert_eq!(output.matches(shown).count(), lines.len(), "{output:?}");
    assert!(
        output
            .chars()
            .all(|character| character == '\n' || !character.is_control())
    );
}

#[task::test]
async fn login_hides_the_password_and_restores_echo() {
    let (mut shell, state) =
        shell_with_login_terminal("/devices/login_terminal", &login_input()).await;

    assert_eq!(
        shell.authenticate().await.unwrap().as_deref(),
        Some("administrator")
    );

    // The user name and its line feed are read with echo on, the password
    // line with echo off.
    let mut expected = vec![true; "administrator\n".len()];
    expected.extend(vec![false; testing::administrator_password().len() + 1]);
    assert_eq!(state.echo_per_byte(), expected);
    assert_eq!(
        state.attributes(),
        xila::file_system::character_device::TerminalAttributes::INTERACTIVE
    );
}

#[task::test]
async fn login_restores_echo_when_reading_the_password_fails() {
    let mut input = b"administrator\n".to_vec();
    input.extend(core::iter::repeat_n(b'x', 300));
    let (mut shell, state) = shell_with_login_terminal("/devices/long_password", &input).await;

    assert!(matches!(
        shell.authenticate().await,
        Err(crate::Error::LineTooLong)
    ));
    assert!(state.echo_per_byte().ends_with(&[false]));
    assert_eq!(
        state.attributes(),
        xila::file_system::character_device::TerminalAttributes::INTERACTIVE
    );
}

#[task::test]
async fn login_reads_the_password_as_utf_8() {
    let password = "cl\u{e9}\u{20ac}\u{1f511}";
    let input = format!("alice\n{password}\n{password}\nalice\n{password}\n");
    let (mut shell, _) = shell_without_account(input.as_bytes()).await;
    // The first form creates the account, then the login uses the password.
    for _ in 0..2 {
        assert_eq!(
            shell.authenticate().await.unwrap().as_deref(),
            Some("alice")
        );
        shell
            .context
            .task_manager
            .set_user(shell.task, xila::users::UserIdentifier::ROOT)
            .unwrap();
    }
    // Other interfaces give the same text to Core.
    let context = xila::authentication::Context {
        virtual_file_system: shell.context.virtual_file_system,
        task_manager: shell.context.task_manager,
        users_manager: shell.context.users_manager,
        task: shell.task,
    };
    xila::authentication::user::authenticate_user(&context, "alice", password)
        .await
        .unwrap();
}

#[task::test]
async fn login_reads_a_refused_line_to_its_end() {
    let mut input =
        b"administrator\ncl\xe9 secret\nadministrator\ncl\xc3\nadministrator\n".to_vec();
    input.extend([b'x'; 300]);
    input.push(b'\n');
    input.extend(login_input());
    let (mut shell, _) = shell_with_login_terminal("/devices/refused_lines", &input).await;

    for _ in 0..2 {
        assert!(matches!(
            shell.authenticate().await,
            Err(crate::Error::InvalidUtf8Input)
        ));
    }
    assert!(matches!(
        shell.authenticate().await,
        Err(crate::Error::LineTooLong)
    ));
    assert_eq!(
        shell.authenticate().await.unwrap().as_deref(),
        Some("administrator")
    );
}

/// Standard error written so far, flushed first so that a new handle reads it.
async fn errors_written(shell: &mut Shell) -> String {
    shell.standard.error().flush().await.unwrap();
    contents(shell, "/shell-errors").await
}

#[task::test]
async fn login_without_terminal_attributes_reads_the_password_as_before() {
    let mut shell = shell().await;
    let mut input = File::open(
        shell.context.virtual_file_system,
        shell.task,
        "/login-input",
        Flags::new(
            AccessFlags::READ_WRITE,
            Some(CreateFlags::CREATE_TRUNCATE),
            None,
        ),
    )
    .await
    .unwrap();
    write_all(&mut input, &login_input()).await.unwrap();
    input
        .set_position(&xila::file_system::Position::Start(0))
        .await
        .unwrap();
    shell.standard.standard_in = input;

    assert_eq!(
        shell.authenticate().await.unwrap().as_deref(),
        Some("administrator")
    );
    // No diagnostic is written when the input has no terminal attributes.
    assert_eq!(errors_written(&mut shell).await, "");
}

/// User name and password lines of the test `administrator` account.
fn login_input() -> Vec<u8> {
    format!("administrator\n{}\n", testing::administrator_password()).into_bytes()
}

/// Echo state of every byte of [`login_input`] read with echo on throughout.
fn echo_on_for_the_whole_login() -> Vec<bool> {
    vec![true; login_input().len()]
}

#[task::test]
async fn login_reads_the_password_with_echo_when_getting_attributes_is_unsupported() {
    let state = LoginTerminalState::with_failures(
        &login_input(),
        Some(xila::io_error::Kind::Unsupported),
        &[],
    );
    let (mut shell, state) =
        shell_with_scripted_terminal("/devices/no_get_attributes", state).await;

    assert_eq!(
        shell.authenticate().await.unwrap().as_deref(),
        Some("administrator")
    );
    assert_eq!(state.echo_per_byte(), echo_on_for_the_whole_login());
    assert_eq!(state.set_attempts(), 0);
    assert_eq!(errors_written(&mut shell).await, "");
}

#[task::test]
async fn login_reads_the_password_with_echo_when_setting_attributes_is_unsupported() {
    let state = LoginTerminalState::with_failures(
        &login_input(),
        None,
        &[Some(xila::io_error::Kind::Unsupported)],
    );
    let (mut shell, state) =
        shell_with_scripted_terminal("/devices/no_set_attributes", state).await;

    assert_eq!(
        shell.authenticate().await.unwrap().as_deref(),
        Some("administrator")
    );
    assert_eq!(state.echo_per_byte(), echo_on_for_the_whole_login());
    // Nothing was changed, so nothing is restored.
    assert_eq!(state.set_attempts(), 1);
    assert_eq!(errors_written(&mut shell).await, "");
}

#[task::test]
async fn login_fails_without_reading_the_password_when_getting_attributes_fails() {
    let state = LoginTerminalState::with_failures(
        &login_input(),
        Some(xila::io_error::Kind::WouldBlock),
        &[],
    );
    let (mut shell, state) =
        shell_with_scripted_terminal("/devices/busy_get_attributes", state).await;

    let error = shell.authenticate().await.unwrap_err();
    assert!(matches!(
        error,
        crate::Error::FailedToHidePassword(xila::io_error::Kind::WouldBlock)
    ));
    assert!(!error.to_string().is_empty());
    // Only the user name line was read: the password stays unread.
    assert_eq!(state.echo_per_byte(), vec![true; "administrator\n".len()]);
    assert_eq!(state.set_attempts(), 0);
}

#[task::test]
async fn login_fails_without_reading_the_password_when_turning_echo_off_fails() {
    let state = LoginTerminalState::with_failures(
        &login_input(),
        None,
        &[Some(xila::io_error::Kind::InputOutput)],
    );
    let (mut shell, state) =
        shell_with_scripted_terminal("/devices/failing_set_attributes", state).await;

    assert!(matches!(
        shell.authenticate().await,
        Err(crate::Error::FailedToHidePassword(
            xila::io_error::Kind::InputOutput
        ))
    ));
    assert_eq!(state.echo_per_byte(), vec![true; "administrator\n".len()]);
    assert_eq!(state.set_attempts(), 1);
    assert_eq!(
        state.attributes(),
        xila::file_system::character_device::TerminalAttributes::INTERACTIVE
    );
}

#[task::test]
async fn login_ends_the_session_when_the_password_cannot_be_hidden() {
    let state = LoginTerminalState::with_failures(
        b"administrator\nsecret\n",
        Some(xila::io_error::Kind::WouldBlock),
        &[],
    );
    let (mut shell, state) =
        shell_with_scripted_terminal("/devices/busy_login_session", state).await;

    let error = crate::Error::FailedToHidePassword(xila::io_error::Kind::WouldBlock);
    let expected_diagnostic = format!("{error}\n");
    let expected_status = NonZeroUsize::from(error);
    assert_eq!(shell.main(vec![]).await, Err(expected_status));

    // The shell neither prompts again nor reads the password typed ahead:
    // only the user name line was read, with echo on.
    assert_eq!(state.echo_per_byte(), vec![true; "administrator\n".len()]);
    assert_eq!(errors_written(&mut shell).await, expected_diagnostic);
    shell.standard.out().flush().await.unwrap();
    let output = contents(&shell, "/shell-output").await;
    assert!(!output.contains("secret"));
    let user_name_prompt = format!(
        "{}",
        xila::internationalization::t!("authentication.prompts.username")
    );
    assert_eq!(output.matches(user_name_prompt.as_str()).count(), 1);
}

#[task::test]
async fn login_retries_a_failed_restore_once() {
    let state = LoginTerminalState::with_failures(
        &login_input(),
        None,
        &[None, Some(xila::io_error::Kind::WouldBlock)],
    );
    let (mut shell, state) = shell_with_scripted_terminal("/devices/restore_retry", state).await;

    assert_eq!(
        shell.authenticate().await.unwrap().as_deref(),
        Some("administrator")
    );
    // Echo off, a failed restore, then a successful one.
    assert_eq!(state.set_attempts(), 3);
    assert_eq!(
        state.attributes(),
        xila::file_system::character_device::TerminalAttributes::INTERACTIVE
    );
    assert_eq!(errors_written(&mut shell).await, "");
}

#[task::test]
async fn login_reports_a_restore_that_fails_twice() {
    let state = LoginTerminalState::with_failures(
        &login_input(),
        None,
        &[
            None,
            Some(xila::io_error::Kind::WouldBlock),
            Some(xila::io_error::Kind::WouldBlock),
        ],
    );
    let (mut shell, state) = shell_with_scripted_terminal("/devices/restore_failure", state).await;

    // The password was read, so the login itself goes on.
    assert_eq!(
        shell.authenticate().await.unwrap().as_deref(),
        Some("administrator")
    );
    assert_eq!(state.set_attempts(), 3);
    assert!(!state.attributes().is_echo_enabled());
    let expected = format!(
        "{}\n",
        crate::Error::FailedToRestoreTerminalEcho(xila::io_error::Kind::WouldBlock)
    );
    assert_eq!(errors_written(&mut shell).await, expected);
}

/// Remove the password of the test `administrator` account, as the seed
/// writes it: an empty hash and an empty salt.
async fn remove_administrator_password(shell: &Shell) {
    let users_manager = shell.context.users_manager;
    let user = users_manager.get_user_identifier("administrator").unwrap();
    let group = users_manager.get_user_primary_group(user).unwrap();
    let record = format!(
        r#"{{"version":1,"identifier":{},"name":"administrator","primary_group":{},"home":"/users/administrator","hash":"","salt":""}}"#,
        user.as_u16(),
        group.as_u16()
    );
    File::write_to_path(
        shell.context.virtual_file_system,
        shell.task,
        "/system/accounts/users/administrator",
        record.as_bytes(),
    )
    .await
    .unwrap();
}

#[task::test]
async fn login_of_an_account_without_a_password_sets_one_first() {
    // A generated password, set again as the first password.
    let chosen = testing::administrator_password();
    let (mut shell, state) = shell_with_login_terminal(
        "/devices/first_password",
        format!("administrator\n\n{chosen}\n{chosen}\n").as_bytes(),
    )
    .await;
    remove_administrator_password(&shell).await;

    assert_eq!(
        shell.authenticate().await.unwrap().as_deref(),
        Some("administrator")
    );
    // The password, the new password and its confirmation are read with
    // echo off.
    let mut expected = vec![true; "administrator\n".len()];
    expected.extend(vec![false; 3 + 2 * chosen.len()]);
    assert_eq!(state.echo_per_byte(), expected);
    let manager = shell.context.task_manager;
    let administrator = shell
        .context
        .users_manager
        .get_user_identifier("administrator")
        .unwrap();
    assert_eq!(manager.get_user(shell.task).unwrap(), administrator);
    shell.standard.out().flush().await.unwrap();
    let output = contents(&shell, "/shell-output").await;
    assert!(output.contains(&xila::authentication::Error::PasswordNotSet.to_string()));
    // Account records are readable by root only.
    become_root(&shell);
    let authentication_context = xila::authentication::Context {
        virtual_file_system: shell.context.virtual_file_system,
        task_manager: manager,
        users_manager: shell.context.users_manager,
        task: shell.task,
    };
    assert!(
        xila::authentication::user::authenticate_user(
            &authentication_context,
            "administrator",
            chosen
        )
        .await
        .is_ok()
    );
}

/// Log in to the `administrator` account without a password with `input`,
/// and check that the login fails with `expected`, starts no session and
/// leaves the account without a password.
async fn assert_first_password_refused(input: &[u8], expected: crate::Error<'static>) {
    let (mut shell, _) = shell_with_login_terminal("/devices/refused_first_password", input).await;
    remove_administrator_password(&shell).await;
    let manager = shell.context.task_manager;
    let user = manager.get_user(shell.task).unwrap();

    let error = shell.authenticate().await.unwrap_err();
    assert_eq!(error.to_string(), expected.to_string());
    assert_eq!(manager.get_user(shell.task).unwrap(), user);
    let authentication_context = xila::authentication::Context {
        virtual_file_system: shell.context.virtual_file_system,
        task_manager: manager,
        users_manager: shell.context.users_manager,
        task: shell.task,
    };
    for password in [String::new(), testing::administrator_password().to_string()] {
        assert!(matches!(
            xila::authentication::user::authenticate_user(
                &authentication_context,
                "administrator",
                &password
            )
            .await,
            Err(xila::authentication::Error::PasswordNotSet)
        ));
    }
}

#[task::test]
async fn login_refuses_an_empty_first_password() {
    assert_first_password_refused(
        b"administrator\n\n\n\n",
        crate::Error::AuthenticationFailed(xila::authentication::Error::EmptyPassword),
    )
    .await;
}

#[task::test]
async fn login_refuses_an_unconfirmed_first_password() {
    let chosen = testing::administrator_password();
    assert_first_password_refused(
        format!("administrator\nanything\n{chosen}\n{chosen}0\n").as_bytes(),
        crate::Error::PasswordsDoNotMatch,
    )
    .await;
}

/// Identity and environment of one run of [`Identify`].
#[derive(Debug)]
struct IdentifyRun {
    marker: String,
    user: xila::users::UserIdentifier,
    group: xila::users::GroupIdentifier,
    environment: Vec<(String, String)>,
}

impl IdentifyRun {
    fn variable(&self, name: &str) -> Option<&str> {
        self.environment
            .iter()
            .find(|(variable, _)| variable == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Every run of [`Identify`], shared by the tests of a process: each test
/// looks up its own runs by the marker it passes as the first argument.
static IDENTIFY_RUNS: std::sync::Mutex<Vec<IdentifyRun>> = std::sync::Mutex::new(Vec::new());

fn identify_runs(marker: &str) -> Vec<IdentifyRun> {
    let mut runs = IDENTIFY_RUNS.lock().unwrap();
    let (matching, others) = core::mem::take(&mut *runs)
        .into_iter()
        .partition(|run| run.marker == marker);
    *runs = others;
    matching
}

/// Records the identity and environment it runs with.
struct Identify;
impl ExecutableTrait for Identify {
    fn main(standard: Standard<'static>, arguments: Vec<String>) -> MainFuture {
        Box::pin(async move {
            let manager = standard.context.task_manager;
            let task = manager.get_current_task_identifier().await;
            let run = IdentifyRun {
                marker: arguments.first().cloned().unwrap_or_default(),
                user: manager.get_user(task).unwrap(),
                group: manager.get_group(task).unwrap(),
                environment: manager
                    .get_environment_variables(task)
                    .unwrap()
                    .iter()
                    .map(|variable| {
                        (
                            variable.get_name().to_string(),
                            variable.get_value().to_string(),
                        )
                    })
                    .collect(),
            };
            IDENTIFY_RUNS.lock().unwrap().push(run);
            #[cfg(feature = "terminal-interrupt")]
            if arguments.first().is_some_and(|argument| {
                matches!(
                    argument.as_str(),
                    "wait_interrupt" | "wait_nested" | "wait_file"
                )
            }) {
                core::future::poll_fn(|_| {
                    if manager.termination_requested(task) {
                        core::task::Poll::Ready(())
                    } else {
                        core::task::Poll::Pending
                    }
                })
                .await;
            }
            Ok(())
        })
    }
}

const SUDO_PASSWORD: &str = "secret";

/// A Shell whose standard input is a login terminal sending `input`; see
/// [`sudo_shell_with`].
async fn sudo_shell(
    name: &str,
    administrator: bool,
    input: &[u8],
) -> (
    Shell,
    &'static LoginTerminalState,
    xila::users::UserIdentifier,
    xila::users::GroupIdentifier,
) {
    sudo_shell_with(name, administrator, LoginTerminalState::new(input)).await
}

/// A Shell whose standard input is the login terminal `state`, running as
/// the new account `name` (password [`SUDO_PASSWORD`]). The account is an
/// administrator when `administrator` is set, otherwise the only member of a
/// group of its own.
///
/// As in seeded images, account records are readable by root only.
/// `identify` is installed in the secure path and `elsewhere` (the same
/// program) in `/sudo_paths`, which is also the Shell's working directory and
/// in its `PATH`. The caller's environment also holds a forged `Host` and a
/// `Sudo_test_secret`, which commands run by `sudo` must not see.
async fn sudo_shell_with(
    name: &str,
    administrator: bool,
    state: &'static LoginTerminalState,
) -> (
    Shell,
    &'static LoginTerminalState,
    xila::users::UserIdentifier,
    xila::users::GroupIdentifier,
) {
    use xila::{file_system::Permissions, users::names::SUDO_GROUP_NAME};

    shell_authentication::reset_for_tests();
    let (mut shell, state) = shell_with_scripted_terminal(&format!("/devices/{name}"), state).await;
    let context = shell.context;
    let task = shell.task;
    let virtual_file_system = context.virtual_file_system;
    let authentication_context = xila::authentication::Context {
        virtual_file_system,
        task_manager: context.task_manager,
        users_manager: context.users_manager,
        task,
    };
    let sudo_group = if administrator {
        Some(
            context
                .users_manager
                .get_group_identifier(SUDO_GROUP_NAME)
                .unwrap(),
        )
    } else {
        None
    };
    let user =
        xila::authentication::user::create_user(&authentication_context, name, SUDO_PASSWORD, None)
            .await
            .unwrap();
    if let Some(group) = sudo_group {
        context.users_manager.add_to_group(user, group).unwrap();
    }
    let group = context.users_manager.get_user_primary_group(user).unwrap();

    xila::virtual_file_system::Directory::create(virtual_file_system, task, "/sudo_paths")
        .await
        .unwrap();
    mount_executables!(
        context,
        virtual_file_system,
        task,
        &[
            (&"/applications/executables/identify", Identify),
            (&"/sudo_paths/elsewhere", Identify)
        ]
    )
    .await
    .unwrap();
    for (path, permissions) in [
        ("/", 0o755),
        ("/applications", 0o755),
        ("/applications/executables", 0o755),
        ("/sudo_paths", 0o755),
        ("/system/accounts", 0o700),
    ] {
        virtual_file_system
            .set_permissions(task, path, Permissions::from_octal(permissions).unwrap())
            .await
            .unwrap();
    }

    let manager = context.task_manager;
    for (variable, value) in [
        ("PATH", "/sudo_paths:/applications/executables"),
        ("Host", "forged"),
        ("Sudo_test_secret", "inherited"),
    ] {
        manager
            .set_environment_variable(task, variable, value)
            .unwrap();
    }
    shell.current_directory = xila::file_system::Path::from_str("/sudo_paths").to_owned();
    manager.set_user(task, user).unwrap();
    manager.set_group(task, group).unwrap();
    (shell, state, user, group)
}

/// The Shell task's identity.
fn shell_identity(shell: &Shell) -> (xila::users::UserIdentifier, xila::users::GroupIdentifier) {
    let manager = shell.context.task_manager;
    (
        manager.get_user(shell.task).unwrap(),
        manager.get_group(shell.task).unwrap(),
    )
}

/// Switch the Shell task to root, to set up files or read results back.
fn become_root(shell: &Shell) {
    let manager = shell.context.task_manager;
    manager
        .set_user(shell.task, xila::users::UserIdentifier::ROOT)
        .unwrap();
    manager
        .set_group(shell.task, xila::users::GroupIdentifier::ROOT)
        .unwrap();
}

/// Standard error written so far, read back as root.
async fn sudo_errors(shell: &mut Shell) -> String {
    become_root(shell);
    errors_written(shell).await
}

/// Standard output written so far, read back as root.
async fn sudo_output(shell: &mut Shell) -> String {
    become_root(shell);
    shell.standard.out().flush().await.unwrap();
    contents(shell, "/shell-output").await
}

#[task::test]
async fn package_recovery_requires_root() {
    let (mut shell, terminal, user, group) = sudo_shell("sudo_package", true, b"secret\n").await;
    become_root(&shell);
    let context = shell.context;
    mount_executables!(
        context,
        context.virtual_file_system,
        shell.task,
        &[(
            &"/applications/executables/package",
            package::PackageExecutable
        )]
    )
    .await
    .unwrap();
    assert_eq!(shell.execute_line("package recover").await.unwrap(), 0);

    let tasks = context.task_manager;
    tasks.set_user(shell.task, user).unwrap();
    tasks.set_group(shell.task, group).unwrap();
    assert_eq!(shell.execute_line("package recover").await.unwrap(), 1);
    assert!(terminal.echo_per_byte().is_empty());
    assert_eq!(shell.execute_line("sudo package recover").await.unwrap(), 0);
    assert_eq!(shell_identity(&shell), (user, group));
    assert_eq!(terminal.echo_per_byte(), vec![false; b"secret\n".len()]);
    assert!(sudo_errors(&mut shell).await.contains("sudo package"));
}

/// The help of `package` is longer than a pipe, and the stages of a pipeline
/// are tasks of one executor. The writer must wait for the reader without
/// stopping the executor.
#[task::test]
async fn package_help_passes_through_a_pipeline() {
    let mut shell = shell().await;
    mount_executables!(
        shell.context,
        shell.context.virtual_file_system,
        shell.task,
        &[(
            &"/applications/executables/package",
            package::PackageExecutable
        )]
    )
    .await
    .unwrap();

    shell
        .context
        .task_manager
        .set_environment_variable(shell.task, "PATH", "/applications/executables")
        .unwrap();

    for command in [
        "package --help > /help",
        "package --help | cat > /piped-help",
    ] {
        assert_eq!(shell.execute_line(command).await.unwrap(), 0, "{command}");
    }

    let help = contents(&shell, "/help").await;
    assert!(help.len() > PIPE_BYTES);
    assert_eq!(contents(&shell, "/piped-help").await, help);
    #[cfg(feature = "file-utilities")]
    {
        let command = "package --help | grep repository";
        assert_eq!(shell.execute_line(command).await.unwrap(), 0);
        let expected: Vec<&str> = help
            .lines()
            .filter(|line| line.contains("repository"))
            .collect();
        assert!(!expected.is_empty());
        assert_eq!(
            contents(&shell, "/shell-output")
                .await
                .lines()
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[cfg(feature = "time-zone-command")]
#[task::test]
async fn changing_the_system_time_zone_requires_root() {
    use xila::local_time;

    let (mut shell, terminal, user, group) = sudo_shell("sudo_time_zone", true, b"secret\n").await;
    assert_eq!(shell.execute_line("time_zone").await.unwrap(), 0);
    assert_eq!(shell.execute_line("time_zone JST-9").await.unwrap(), 1);
    assert!(terminal.echo_per_byte().is_empty());
    let errors = sudo_errors(&mut shell).await;
    assert!(errors.contains("sudo time_zone"));
    assert_eq!(shell.execute_line("time_zone UTC0").await.unwrap(), 0);
    assert_eq!(local_time::stored().time_zone_string(), "UTC0");

    // Core writes the setting with the root task. Keep that task as root
    // while a separate task runs the authenticated Shell.
    let context = shell.context;
    let tasks = context.task_manager;
    let (handle, _) = tasks
        .spawn(
            shell.task,
            "time zone test shell",
            None,
            move |task| async move {
                shell.task = task;
                tasks.set_user(task, user).unwrap();
                tasks.set_group(task, group).unwrap();
                assert_eq!(shell.execute_line("sudo time_zone JST-9").await.unwrap(), 0);
                assert_eq!(shell_identity(&shell), (user, group));
            },
        )
        .await
        .unwrap();
    handle.join().await;
    assert_eq!(terminal.echo_per_byte(), vec![false; b"secret\n".len()]);
    assert_eq!(local_time::stored().time_zone_string(), "JST-9");
    let stored = local_time::read(
        context.virtual_file_system,
        tasks.get_current_task_identifier().await,
    )
    .await
    .unwrap();
    assert_eq!(stored.time_zone_string(), "JST-9");
}

#[cfg(feature = "time-zone-command")]
#[task::test]
async fn sudo_refuses_time_zone_changes_from_a_nonmember_before_prompting() {
    let (mut shell, terminal, user, group) =
        sudo_shell("sudo_time_zone_outsider", false, b"secret\n").await;
    assert_eq!(shell.execute_line("sudo time_zone JST-9").await.unwrap(), 1);
    assert!(terminal.echo_per_byte().is_empty());
    assert_eq!(shell_identity(&shell), (user, group));
    assert_eq!(
        sudo_errors(&mut shell).await,
        format!("{}\n", crate::Error::SudoNotAllowed)
    );
}

#[cfg(feature = "time-zone-command")]
#[task::test]
async fn sudo_time_zone_checks_the_target_and_the_arguments_before_prompting() {
    let (mut shell, terminal, user, group) =
        sudo_shell("sudo_time_zone_target", true, b"secret\n").await;

    // The target user is not root: the setting would be refused after the
    // password, so it is refused before.
    assert_eq!(
        shell
            .execute_line("sudo -u sudo_time_zone_target time_zone JST-9")
            .await
            .unwrap(),
        1
    );
    assert!(terminal.echo_per_byte().is_empty());
    let errors = sudo_errors(&mut shell).await;
    assert_eq!(errors, format!("{}\n", crate::Error::TimeZoneTargetNotRoot));
    assert!(!errors.contains("sudo time_zone"));
    // Reading the errors made the Shell root.
    let tasks = shell.context.task_manager;
    tasks.set_user(shell.task, user).unwrap();
    tasks.set_group(shell.task, group).unwrap();

    // Arguments that cannot parse fail without a password prompt.
    assert_eq!(
        shell.execute_line("sudo time_zone --bogus").await.unwrap(),
        1
    );
    assert!(terminal.echo_per_byte().is_empty());
    let after_bogus = sudo_errors(&mut shell).await;
    let bogus = after_bogus.strip_prefix(errors.as_str()).unwrap();
    assert!(bogus.contains("bogus"), "{bogus}");
    tasks.set_user(shell.task, user).unwrap();
    tasks.set_group(shell.task, group).unwrap();

    // A time zone that does not exist fails without a password prompt.
    assert_eq!(
        shell
            .execute_line("sudo time_zone Not/AZone")
            .await
            .unwrap(),
        1
    );
    assert!(terminal.echo_per_byte().is_empty());
    let after_invalid = sudo_errors(&mut shell).await;
    assert_eq!(
        after_invalid.strip_prefix(after_bogus.as_str()).unwrap(),
        format!("{}\n", crate::Error::InvalidTimeZoneSetting)
    );
    tasks.set_user(shell.task, user).unwrap();
    tasks.set_group(shell.task, group).unwrap();

    // A target that is not root may still list and show the time zone.
    assert_eq!(
        shell
            .execute_line("sudo -u sudo_time_zone_target time_zone")
            .await
            .unwrap(),
        0
    );
    assert_eq!(terminal.echo_per_byte(), vec![false; b"secret\n".len()]);
    assert_eq!(shell_identity(&shell), (user, group));
}

/// Run each line as `user`, which must end with `status`, and return the text
/// that it wrote to standard output or, after a failure, to standard error.
#[cfg(feature = "account-commands")]
async fn run_account_line(
    shell: &mut Shell,
    (user, group): (xila::users::UserIdentifier, xila::users::GroupIdentifier),
    line: &str,
    status: usize,
) -> String {
    let before = (
        sudo_output(shell).await.len(),
        sudo_errors(shell).await.len(),
    );
    let tasks = shell.context.task_manager;
    tasks.set_user(shell.task, user).unwrap();
    tasks.set_group(shell.task, group).unwrap();
    let result = shell.execute_line(line).await.unwrap();
    assert_eq!(shell_identity(shell), (user, group), "{line}");
    let output = sudo_output(shell).await.split_off(before.0);
    let errors = sudo_errors(shell).await.split_off(before.1);
    assert_eq!(result, status, "{line}: {output}{errors}");
    if status == 0 { output } else { errors }
}

#[cfg(feature = "account-commands")]
#[task::test]
async fn passwd_checks_the_current_password_of_the_caller() {
    // The last two changes use a password with a character outside ASCII.
    let input = "wrong\nnew\nnew\nsecret\nnew\nother\nsecret\nn\u{e9}w\nn\u{e9}w\nn\u{e9}w\n\u{e9}\n\u{e9}\n";
    let (mut shell, terminal, user, group) =
        sudo_shell("account_self", false, input.as_bytes()).await;
    let shell = &mut shell;

    let error = xila::authentication::Error::InvalidPassword;
    assert_eq!(
        run_account_line(shell, (user, group), "passwd", 1).await,
        format!("{}\n", crate::Error::AuthenticationFailed(error))
    );
    assert_eq!(
        run_account_line(shell, (user, group), "passwd", 1).await,
        format!("{}\n", crate::Error::PasswordsDoNotMatch)
    );
    for _ in 0..2 {
        run_account_line(shell, (user, group), "passwd", 0).await;
    }
    assert_eq!(terminal.echo_per_byte(), vec![false; input.len()]);
}

#[cfg(feature = "account-commands")]
#[task::test]
async fn passwd_changes_only_the_account_of_the_caller() {
    use embassy_futures::join::join;
    use xila::authentication::{management, user as accounts};

    // The password of the two new accounts.
    let other_password = || "o".repeat(5);
    let input = "secret\nnew\nnew\nnew\nlast\nlast\n";
    let (mut shell, terminal, user, group) =
        sudo_shell("account_checked", false, input.as_bytes()).await;
    let shell = &mut shell;
    let (context, task) = (shell.context, shell.task);
    let error = xila::authentication::Error::InvalidPassword;
    let error = format!("{}\n", crate::Error::AuthenticationFailed(error));

    // During the first change, the account gets another name: the change follows
    // the account. During the second one, one new account gets its identifier
    // and one gets its name: the password of the caller is not theirs.
    for is_replaced in [false, true] {
        // Core checks the current password after the last prompt.
        let entered = if is_replaced {
            "new\nlast\n"
        } else {
            "secret\nnew\n"
        };
        let pause = terminal.read_count() + entered.len();
        terminal.pause_after(pause);
        let administrator = async {
            terminal.wait_for_pause(pause).await;
            // No prompt holds the reservation of a password check.
            let now = context.time_manager.monotonic_now();
            assert!(shell_authentication::Attempt::start(user, now).is_ok());
            let change = move |task| async move {
                let context = xila::authentication::Context {
                    virtual_file_system: context.virtual_file_system,
                    task_manager: context.task_manager,
                    users_manager: context.users_manager,
                    task,
                };
                if !is_replaced {
                    return management::rename_account(
                        &context,
                        "account_checked",
                        "account_renamed",
                    )
                    .await;
                }
                // The first change set this password.
                accounts::authenticate_user(&context, "account_renamed", "new").await?;
                management::delete_account(&context, "account_renamed", false).await?;
                accounts::create_user(&context, "account_second", &other_password(), Some(user))
                    .await?;
                accounts::create_user(&context, "account_renamed", &other_password(), None)
                    .await
                    .map(|_| ())
            };
            shell_authentication::run_as_root(context.task_manager, task, "Change", change)
                .await
                .unwrap()
                .unwrap();
            terminal.resume();
            // Poll the Shell again.
            xila::task::sleep(core::time::Duration::from_millis(1)).await;
        };
        let (output, ()) = join(
            run_account_line(shell, (user, group), "passwd", is_replaced.into()),
            administrator,
        )
        .await;
        if is_replaced {
            assert_eq!(output, error);
        }
    }

    assert_eq!(terminal.unread(), b"");
    become_root(shell);
    let context = xila::authentication::Context {
        virtual_file_system: context.virtual_file_system,
        task_manager: context.task_manager,
        users_manager: context.users_manager,
        task,
    };
    // Neither new account has the new password.
    for name in ["account_second", "account_renamed"] {
        accounts::authenticate_user(&context, name, &other_password())
            .await
            .unwrap();
    }
}

#[cfg(feature = "account-commands")]
#[task::test]
async fn passwd_refuses_a_new_password_that_is_not_text() {
    let input = b"secret\n\xff\n\xff\nsecret\nnew\nnew\n";
    let (mut shell, terminal, user, group) = sudo_shell("account_text", false, input).await;
    let shell = &mut shell;

    assert_eq!(
        run_account_line(shell, (user, group), "passwd", 1).await,
        format!("{}\n", crate::Error::InvalidUtf8Input)
    );
    // The current password did not change.
    run_account_line(shell, (user, group), "passwd", 0).await;
    assert_eq!(terminal.unread(), b"");
}

#[cfg(feature = "account-commands")]
#[task::test]
async fn an_administrator_changes_locks_and_reads_the_password_of_an_account() {
    let input = b"secret\nnew\nnew\n";
    let (mut shell, terminal, user, group) = sudo_shell("account_owner", true, input).await;
    let shell = &mut shell;
    let root = (
        xila::users::UserIdentifier::ROOT,
        xila::users::GroupIdentifier::ROOT,
    );
    let context = xila::authentication::Context {
        virtual_file_system: shell.context.virtual_file_system,
        task_manager: shell.context.task_manager,
        users_manager: shell.context.users_manager,
        task: shell.task,
    };
    become_root(shell);
    let identifier = Some(xila::users::UserIdentifier::new(1501));
    xila::authentication::user::create_user(&context, "account_other", "old", identifier)
        .await
        .unwrap();

    for line in [
        "passwd account_other",
        "sudo -u account_owner passwd",
        "sudo passwd",
        "sudo passwd -l",
        "id account_missing",
    ] {
        run_account_line(shell, (user, group), line, 1).await;
    }
    for line in ["passwd account_missing", "passwd root"] {
        run_account_line(shell, root, line, 1).await;
    }
    // Each refusal came before a prompt.
    assert_eq!(terminal.unread(), input);

    run_account_line(shell, root, "passwd -l account_other", 0).await;
    for (line, output) in [
        ("passwd -S account_other", "account_other L\n"),
        ("id -u account_other", "1501\n"),
        ("groups account_other", "account_other : account_other\n"),
        (
            "id account_other",
            "uid=1501(account_other) gid=1501(account_other) groups=1501(account_other)\n",
        ),
    ] {
        assert_eq!(
            run_account_line(shell, root, line, 0).await,
            output,
            "{line}"
        );
    }
    let groups = run_account_line(shell, (user, group), "id -Gn", 0).await;
    assert_eq!(groups, "account_owner sudo\n");

    // `sudo` asks for the password of the caller, then `passwd` asks two times.
    run_account_line(shell, (user, group), "sudo passwd account_other", 0).await;
    assert_eq!(terminal.echo_per_byte(), vec![false; input.len()]);
    let output = run_account_line(shell, root, "passwd -S account_other", 0).await;
    assert_eq!(output, "account_other P\n");
    xila::authentication::user::authenticate_user(&context, "account_other", "new")
        .await
        .unwrap();
}

#[task::test]
async fn sudo_runs_the_command_as_root_without_echo_and_keeps_the_shell_identity() {
    let (mut shell, state, user, group) = sudo_shell("sudo_success", true, b"secret\n").await;

    assert_eq!(
        shell
            .execute_line("sudo identify sudo_success")
            .await
            .unwrap(),
        0
    );

    let runs = identify_runs("sudo_success");
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    assert_eq!(run.user, xila::users::UserIdentifier::ROOT);
    assert_eq!(run.group, xila::users::GroupIdentifier::ROOT);
    // The password is read with echo off, and echo is restored afterwards.
    assert_eq!(state.echo_per_byte(), vec![false; b"secret\n".len()]);
    assert_eq!(
        state.attributes(),
        xila::file_system::character_device::TerminalAttributes::INTERACTIVE
    );
    // The Shell's task keeps the caller's identity.
    assert_eq!(shell_identity(&shell), (user, group));
    // Only the fixed, minimal environment reaches the command: nothing of
    // the caller's but the marker naming the caller.
    let mut names: Vec<&str> = run
        .environment
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "Current_directory",
            "HOME",
            "Host",
            "PATH",
            "Sudo_user",
            "User"
        ]
    );
    assert_eq!(run.variable("User"), Some("root"));
    assert_eq!(run.variable("HOME"), Some(xila::users::ROOT_HOME));
    assert_eq!(run.variable("Host"), Some(crate::sudo::SUDO_HOST));
    // The test file system creates the root home directory.
    assert_eq!(
        run.variable("Current_directory"),
        Some(xila::users::ROOT_HOME)
    );
    assert_eq!(run.variable("PATH"), Some(crate::sudo::SECURE_PATH));
    assert_eq!(
        run.variable(crate::SUDO_USER_VARIABLE),
        Some("sudo_success")
    );
    assert_eq!(sudo_errors(&mut shell).await, "");
}

#[task::test]
async fn sudo_runs_the_command_as_another_user_in_its_home() {
    let (mut shell, _, user, group) = sudo_shell("sudo_other", true, b"secret\n").await;
    let manager = shell.context.task_manager;
    // Accounts are created as root.
    become_root(&shell);
    let authentication_context = xila::authentication::Context {
        virtual_file_system: shell.context.virtual_file_system,
        task_manager: manager,
        users_manager: shell.context.users_manager,
        task: shell.task,
    };
    let target = xila::authentication::user::create_user(
        &authentication_context,
        "sudo_target",
        "other",
        None,
    )
    .await
    .unwrap();
    let target_group = shell
        .context
        .users_manager
        .get_user_primary_group(target)
        .unwrap();
    shell
        .context
        .virtual_file_system
        .ensure_user_home(shell.task, target)
        .await
        .unwrap();
    manager.set_user(shell.task, user).unwrap();
    manager.set_group(shell.task, group).unwrap();

    assert_eq!(
        shell
            .execute_line("sudo -u sudo_target identify sudo_other")
            .await
            .unwrap(),
        0
    );
    let runs = identify_runs("sudo_other");
    assert_eq!(runs.len(), 1);
    assert_eq!((runs[0].user, runs[0].group), (target, target_group));
    assert_eq!(runs[0].variable("User"), Some("sudo_target"));
    assert_eq!(runs[0].variable("HOME"), Some("/users/sudo_target"));
    assert_eq!(
        runs[0].variable("Current_directory"),
        Some("/users/sudo_target")
    );
    assert_eq!(shell_identity(&shell), (user, group));
}

#[task::test]
async fn sudo_refuses_a_login_disabled_target_even_for_root() {
    let (mut shell, terminal, user, group) = sudo_shell("sudo_disabled", true, b"secret\n").await;
    let manager = shell.context.task_manager;
    let users = shell.context.users_manager;
    let target = users.get_new_user_identifier().unwrap();
    users
        .add_user_with_login_state(target, "clock", group, "/users/clock", true)
        .unwrap();

    let command = "sudo -u clock identify sudo_disabled";
    let root = xila::users::UserIdentifier::ROOT;
    for caller in [user, root] {
        manager.set_user(shell.task, caller).unwrap();
        assert_eq!(shell.execute_line(command).await.unwrap(), 1);
        assert_eq!(manager.get_user(shell.task).unwrap(), caller);
    }

    assert!(terminal.echo_per_byte().is_empty());
    assert!(identify_runs("sudo_disabled").is_empty());
    assert!(
        sudo_errors(&mut shell)
            .await
            .contains(&xila::authentication::Error::LoginDisabled.to_string())
    );
}

#[task::test]
async fn sudo_refuses_a_wrong_password_and_keeps_the_shell_identity() {
    let (mut shell, state, user, group) = sudo_shell("sudo_wrong", true, b"wrong\n").await;

    assert_eq!(
        shell
            .execute_line("sudo identify sudo_wrong")
            .await
            .unwrap(),
        1
    );

    assert!(identify_runs("sudo_wrong").is_empty());
    assert_eq!(state.echo_per_byte(), vec![false; b"wrong\n".len()]);
    assert_eq!(shell_identity(&shell), (user, group));
    let expected = format!(
        "{}\n",
        crate::Error::AuthenticationFailed(xila::authentication::Error::InvalidPassword)
    );
    assert_eq!(sudo_errors(&mut shell).await, expected);
}

#[task::test]
async fn sudo_refuses_a_caller_outside_the_sudo_group_without_prompting() {
    let (mut shell, state, user, group) = sudo_shell("sudo_outsider", false, b"secret\n").await;

    assert_eq!(
        shell
            .execute_line("sudo identify sudo_outsider")
            .await
            .unwrap(),
        1
    );

    assert!(identify_runs("sudo_outsider").is_empty());
    // Nothing was read: the caller is refused before the prompt.
    assert!(state.echo_per_byte().is_empty());
    assert_eq!(shell_identity(&shell), (user, group));
    assert_eq!(
        sudo_errors(&mut shell).await,
        format!("{}\n", crate::Error::SudoNotAllowed)
    );
    assert_eq!(sudo_output(&mut shell).await, "");
}

#[task::test]
async fn sudo_aborts_when_input_ends_during_the_prompt() {
    let (mut shell, state, user, group) = sudo_shell("sudo_end", true, b"").await;

    assert_eq!(
        shell.execute_line("sudo identify sudo_end").await.unwrap(),
        1
    );

    assert!(identify_runs("sudo_end").is_empty());
    assert!(state.echo_per_byte().is_empty());
    assert_eq!(
        state.attributes(),
        xila::file_system::character_device::TerminalAttributes::INTERACTIVE
    );
    assert_eq!(shell_identity(&shell), (user, group));
    assert_eq!(
        sudo_errors(&mut shell).await,
        format!("{}\n", crate::Error::SudoAborted)
    );
}

#[cfg(feature = "account-commands")]
#[task::test]
async fn a_failed_sign_in_has_one_message_and_one_status() {
    let input = b"absent\nwrong\none_message\nwrong\none_message\nsecret\nsecret\n";
    let (mut shell, _, user, group) = sudo_shell("one_message", false, input).await;
    let context = shell.context;
    become_root(&shell);

    let mut failures = Vec::new();
    // An absent account, a wrong password, then an account that cannot log in.
    for is_disabled in [false, false, true] {
        if is_disabled {
            let authentication_context = xila::authentication::Context {
                virtual_file_system: context.virtual_file_system,
                task_manager: context.task_manager,
                users_manager: context.users_manager,
                task: shell.task,
            };
            xila::authentication::management::disable_login(&authentication_context, "one_message")
                .await
                .unwrap();
        }
        let Err(error) = shell.authenticate().await else {
            panic!("the login must fail");
        };
        failures.push((error.to_string(), error.get_discriminant()));
    }
    assert!(failures.iter().all(|failure| *failure == failures[0]));

    // `sudo` shows the same message to a caller that cannot log in.
    let users = context.users_manager;
    let sudo_group = users
        .get_group_identifier(xila::users::names::SUDO_GROUP_NAME)
        .unwrap();
    users.add_to_group(user, sudo_group).unwrap();
    context.task_manager.set_user(shell.task, user).unwrap();
    context.task_manager.set_group(shell.task, group).unwrap();
    let status = shell.execute_line("sudo identify one_message").await;
    assert_eq!(status.unwrap(), 1);
    assert_eq!(
        sudo_errors(&mut shell).await,
        format!("{}\n", failures[0].0)
    );
}

#[task::test]
async fn sudo_and_login_share_failed_password_attempts() {
    let (mut shell, state, _, _) = sudo_shell(
        "shared_backoff",
        true,
        b"wrong\nwrong\nshared_backoff\nwrong\nshared_backoff\nsecret\n",
    )
    .await;

    for _ in 0..2 {
        assert_eq!(
            shell
                .execute_line("sudo identify shared_backoff")
                .await
                .unwrap(),
            1
        );
    }
    become_root(&shell);
    assert!(matches!(
        shell.authenticate().await,
        Err(crate::Error::AuthenticationFailed(
            xila::authentication::Error::InvalidPassword
        ))
    ));
    assert!(matches!(
        shell.authenticate().await,
        Err(crate::Error::AuthenticationWait)
    ));
    assert_eq!(
        state.echo_per_byte().len(),
        b"wrong\nwrong\nshared_backoff\nwrong\nshared_backoff\nsecret\n".len()
    );
}

#[task::test]
async fn sudo_locks_the_caller_out_after_three_failures() {
    let (mut shell, state, _, _) =
        sudo_shell("sudo_lockout", true, b"one\ntwo\nthree\nsecret\n").await;

    for _ in 0..3 {
        assert_eq!(
            shell
                .execute_line("sudo identify sudo_lockout")
                .await
                .unwrap(),
            1
        );
    }
    let read = state.echo_per_byte().len();
    assert_eq!(read, b"one\ntwo\nthree\n".len());

    // The right password is not even read while the caller is locked out.
    assert_eq!(
        shell
            .execute_line("sudo identify sudo_lockout")
            .await
            .unwrap(),
        1
    );
    assert_eq!(state.echo_per_byte().len(), read);
    assert!(identify_runs("sudo_lockout").is_empty());
    let errors = sudo_errors(&mut shell).await;
    let last = errors.lines().last().unwrap();
    assert_eq!(
        format!("{last}\n"),
        format!("{}\n", crate::Error::SudoLockedOut(30))
    );
}

#[task::test]
async fn sudo_admits_one_attempt_per_user_across_shells() {
    use embassy_futures::join::join;

    let (mut first, first_state, _, _) = sudo_shell("sudo_concurrent", true, b"secret\n").await;
    // A second Shell of the same user, on a terminal of its own.
    let second_state = LoginTerminalState::new(b"secret\n");
    let virtual_file_system = first.context.virtual_file_system;
    become_root(&first);
    virtual_file_system
        .mount_character_device(
            first.task,
            "/devices/sudo_concurrent_second",
            LoginTerminal(second_state),
        )
        .await
        .unwrap();
    let mut standard = first.standard.duplicate().await.unwrap();
    standard.standard_in = File::open(
        virtual_file_system,
        first.task,
        "/devices/sudo_concurrent_second",
        AccessFlags::Read.into(),
    )
    .await
    .unwrap();
    let mut second = Shell::new(standard).await;
    let user = first
        .context
        .users_manager
        .get_user_identifier("sudo_concurrent")
        .unwrap();
    first
        .context
        .task_manager
        .set_user(first.task, user)
        .unwrap();

    // The first attempt waits at its prompt while the second one starts.
    first_state.set_blocked(true);
    let (first_status, second_status) =
        join(first.execute_line("sudo identify sudo_concurrent"), async {
            // The lookups before the prompt can yield. The first attempt
            // changes the terminal attributes only after it took the
            // per-user attempt, so wait for that before starting the second.
            // Bounded, so that a first attempt that fails before its
            // prompt makes the test fail instead of hang.
            for _ in 0..10_000 {
                if first_state.set_attempts() != 0 {
                    break;
                }
                let mut yielded = false;
                core::future::poll_fn(|context| {
                    if yielded {
                        core::task::Poll::Ready(())
                    } else {
                        yielded = true;
                        context.waker().wake_by_ref();
                        core::task::Poll::Pending
                    }
                })
                .await;
            }
            assert_ne!(
                first_state.set_attempts(),
                0,
                "the first attempt never reached its prompt"
            );
            let status = second
                .execute_line("sudo identify sudo_concurrent")
                .await
                .unwrap();
            first_state.set_blocked(false);
            status
        })
        .await;

    assert_eq!(first_status.unwrap(), 0);
    assert_eq!(second_status, 1);
    // The second Shell was refused without reading its input.
    assert!(second_state.echo_per_byte().is_empty());
    assert_eq!(identify_runs("sudo_concurrent").len(), 1);
    let errors = sudo_errors(&mut second).await;
    assert!(errors.contains(&format!("{}", crate::Error::SudoBusy)));
}

#[task::test]
async fn sudo_refuses_built_ins_and_commands_outside_the_secure_path() {
    let (mut shell, state, _, _) = sudo_shell("sudo_paths", true, b"secret\n").await;

    assert_eq!(shell.execute_line("sudo cd /").await.unwrap(), 1);
    // `elsewhere` is only in the caller's `PATH`, not in the secure path.
    assert_eq!(
        shell
            .execute_line("sudo elsewhere sudo_paths")
            .await
            .unwrap(),
        127
    );
    // Relative to the caller's working directory, outside the secure path,
    // or leaving it with `..`.
    for command in [
        "sudo ./elsewhere sudo_paths",
        "sudo /sudo_paths/elsewhere sudo_paths",
        "sudo /applications/executables/../../sudo_paths/elsewhere sudo_paths",
    ] {
        assert_eq!(shell.execute_line(command).await.unwrap(), 1, "{command}");
    }
    assert_eq!(shell.execute_line("sudo").await.unwrap(), 1);
    // None of them prompted.
    assert!(state.echo_per_byte().is_empty());
    assert!(identify_runs("sudo_paths").is_empty());
    assert_eq!(
        sudo_errors(&mut shell).await,
        format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n",
            crate::Error::SudoBuiltIn("cd".into()),
            crate::Error::CommandNotFound,
            crate::Error::SudoCommandNotAllowed("./elsewhere".into()),
            crate::Error::SudoCommandNotAllowed("/sudo_paths/elsewhere".into()),
            crate::Error::SudoCommandNotAllowed(
                "/applications/executables/../../sudo_paths/elsewhere".into()
            ),
            crate::Error::SudoUsage
        )
    );
}

#[task::test]
async fn sudo_requires_the_caller_to_read_the_secure_directory() {
    use xila::file_system::Permissions;

    let (mut shell, terminal, user, group) =
        sudo_shell("sudo_directory_read", true, b"secret\n").await;
    let manager = shell.context.task_manager;
    become_root(&shell);
    shell
        .context
        .virtual_file_system
        .set_permissions(
            shell.task,
            crate::sudo::SECURE_PATH,
            Permissions::from_octal(0o711).unwrap(),
        )
        .await
        .unwrap();
    manager.set_user(shell.task, user).unwrap();
    manager.set_group(shell.task, group).unwrap();

    assert_eq!(shell.execute_line("which identify").await.unwrap(), 0);
    for command in [
        "sudo identify sudo_directory_read",
        "sudo /applications/executables/identify sudo_directory_read",
    ] {
        assert_eq!(shell.execute_line(command).await.unwrap(), 127);
    }
    assert!(terminal.echo_per_byte().is_empty());
    assert!(identify_runs("sudo_directory_read").is_empty());
}

#[task::test]
async fn sudo_returns_126_when_the_loader_rejects_the_command() {
    use xila::file_system::Permissions;

    let mut shell = shell().await;
    let path = "/applications/executables/invalid_format";
    write_file(&shell, path, b"invalid executable").await;
    shell
        .context
        .virtual_file_system
        .set_permissions(shell.task, path, Permissions::EXECUTABLE)
        .await
        .unwrap();

    assert_eq!(
        shell.execute_line("sudo invalid_format").await.unwrap(),
        126
    );
}

#[task::test]
async fn sudo_accepts_an_absolute_path_in_the_secure_path() {
    let (mut shell, _, _, _) = sudo_shell("sudo_explicit", true, b"secret\n").await;

    assert_eq!(
        shell
            .execute_line("sudo /applications/executables/identify sudo_explicit")
            .await
            .unwrap(),
        0
    );
    let runs = identify_runs("sudo_explicit");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].user, xila::users::UserIdentifier::ROOT);
}

/// Run `sudo identify NAME` on the terminal `state` and check that it is
/// refused before the prompt because echo cannot be turned off.
async fn assert_sudo_refuses_without_hidden_echo(
    name: &str,
    state: &'static LoginTerminalState,
    expected: xila::io_error::Kind,
) {
    let (mut shell, state, _, _) = sudo_shell_with(name, true, state).await;

    assert_eq!(
        shell
            .execute_line(&format!("sudo identify {name}"))
            .await
            .unwrap(),
        1
    );

    assert!(identify_runs(name).is_empty());
    // Nothing was read and no prompt was written.
    assert!(state.echo_per_byte().is_empty());
    assert_eq!(sudo_output(&mut shell).await, "");
    assert_eq!(
        state.attributes(),
        xila::file_system::character_device::TerminalAttributes::INTERACTIVE
    );
    assert_eq!(
        sudo_errors(&mut shell).await,
        format!("{}\n", crate::Error::SudoEchoNotSuppressed(expected))
    );
}

#[task::test]
async fn sudo_refuses_input_without_terminal_attributes() {
    use xila::io_error::Kind;
    assert_sudo_refuses_without_hidden_echo(
        "sudo_no_attributes",
        LoginTerminalState::with_failures(b"secret\n", Some(Kind::Unsupported), &[]),
        Kind::Unsupported,
    )
    .await;
}

#[task::test]
async fn sudo_refuses_input_whose_echo_cannot_be_turned_off() {
    use xila::io_error::Kind;
    assert_sudo_refuses_without_hidden_echo(
        "sudo_no_set_attributes",
        LoginTerminalState::with_failures(b"secret\n", None, &[Some(Kind::Unsupported)]),
        Kind::Unsupported,
    )
    .await;
    assert_sudo_refuses_without_hidden_echo(
        "sudo_failing_set_attributes",
        LoginTerminalState::with_failures(b"secret\n", None, &[Some(Kind::InputOutput)]),
        Kind::InputOutput,
    )
    .await;
}

#[task::test]
async fn sudo_refuses_input_whose_echo_stays_on() {
    assert_sudo_refuses_without_hidden_echo(
        "sudo_echo_stays_on",
        LoginTerminalState::ignoring_changes(b"secret\n"),
        xila::io_error::Kind::Unsupported,
    )
    .await;
}

#[task::test]
async fn sudo_refuses_a_file_as_password_input() {
    let (mut shell, _, _, _) = sudo_shell("sudo_file_input", true, b"").await;
    become_root(&shell);
    write_file(&shell, "/sudo-password", b"secret\n").await;
    shell.standard.standard_in = File::open(
        shell.context.virtual_file_system,
        shell.task,
        "/sudo-password",
        AccessFlags::Read.into(),
    )
    .await
    .unwrap();
    let user = shell
        .context
        .users_manager
        .get_user_identifier("sudo_file_input")
        .unwrap();
    shell
        .context
        .task_manager
        .set_user(shell.task, user)
        .unwrap();

    assert_eq!(
        shell
            .execute_line("sudo identify sudo_file_input")
            .await
            .unwrap(),
        1
    );
    assert!(identify_runs("sudo_file_input").is_empty());
    let errors = sudo_errors(&mut shell).await;
    assert!(
        errors.starts_with(&format!(
            "{}",
            crate::Error::SudoEchoNotSuppressed(xila::io_error::Kind::Unsupported)
        )) || errors.starts_with(&format!(
            "{}",
            crate::Error::SudoEchoNotSuppressed(xila::io_error::Kind::InappropriateIoControl)
        )),
        "{errors}"
    );
}

#[task::test]
async fn sudo_reads_an_overlong_password_to_the_end_of_its_line_and_refuses_it() {
    let mut input = vec![b'x'; crate::sudo::MAXIMUM_PASSWORD_BYTES + 50];
    input.extend_from_slice(b"\necho next\n");
    let (mut shell, state, _, _) = sudo_shell("sudo_long", true, &input).await;

    assert_eq!(
        shell.execute_line("sudo identify sudo_long").await.unwrap(),
        1
    );

    assert!(identify_runs("sudo_long").is_empty());
    // The whole line was read with echo off, and nothing after it.
    let line = crate::sudo::MAXIMUM_PASSWORD_BYTES + 50 + 1;
    assert_eq!(state.echo_per_byte(), vec![false; line]);
    assert_eq!(state.unread(), b"echo next\n");
    assert_eq!(
        state.attributes(),
        xila::file_system::character_device::TerminalAttributes::INTERACTIVE
    );
    assert_eq!(
        sudo_errors(&mut shell).await,
        format!("{}\n", crate::Error::SudoPasswordTooLong)
    );
}

#[task::test]
async fn sudo_stops_the_shell_when_hidden_input_cannot_be_drained() {
    let mut input = b"sudo identify sudo_read_error\n".to_vec();
    input.extend(core::iter::repeat_n(b'x', 257));
    let error_after = input.len();
    input.extend_from_slice(b"unread password bytes\n");
    let (mut shell, state, _, _) = sudo_shell("sudo_read_error", true, &input).await;
    *state.read_error_after.lock().unwrap() = Some(error_after);

    shell.main_stream().await.unwrap();

    assert_eq!(state.unread(), b"unread password bytes\n");
    assert_eq!(
        state.attributes(),
        xila::file_system::character_device::TerminalAttributes::INTERACTIVE
    );
}

#[task::test]
async fn sudo_accepts_a_password_of_the_maximum_length() {
    let password = "p".repeat(crate::sudo::MAXIMUM_PASSWORD_BYTES);
    let mut input = password.clone().into_bytes();
    input.push(b'\n');
    let (mut shell, _, user, group) = sudo_shell("sudo_maximum", true, &input).await;
    become_root(&shell);
    xila::authentication::user::change_user_password(
        &xila::authentication::Context {
            virtual_file_system: shell.context.virtual_file_system,
            task_manager: shell.context.task_manager,
            users_manager: shell.context.users_manager,
            task: shell.task,
        },
        "sudo_maximum",
        &password,
    )
    .await
    .unwrap();
    let manager = shell.context.task_manager;
    manager.set_user(shell.task, user).unwrap();
    manager.set_group(shell.task, group).unwrap();

    assert_eq!(
        shell
            .execute_line("sudo identify sudo_maximum")
            .await
            .unwrap(),
        0
    );
    assert_eq!(identify_runs("sudo_maximum").len(), 1);
}

/// Command failures belong on the command's standard error, not in the log, so
/// they can be redirected and are seen whatever the console log level is.
#[task::test]
async fn command_failures_are_written_to_standard_error() {
    let mut shell = shell().await;

    for line in ["ls /missing-directory", "web_request a b"] {
        assert_ne!(shell.execute_line(line).await.unwrap(), 0, "{line}");
    }

    assert_eq!(contents(&shell, "/shell-output").await, "");
    let errors = contents(&shell, "/shell-errors").await;
    assert_eq!(errors.lines().count(), 2, "{errors}");
}

#[task::test]
async fn redirected_standard_error_receives_command_failures() {
    let mut shell = shell().await;

    assert_ne!(
        shell
            .execute_line("web_request --nonexistent 2> /temporary/errors")
            .await
            .unwrap(),
        0
    );

    assert_eq!(contents(&shell, "/shell-errors").await, "");
    assert!(!contents(&shell, "/temporary/errors").await.is_empty());
}

#[cfg(feature = "time-commands")]
#[task::test]
async fn date_shows_utc_and_the_synchronization_source() {
    let mut shell = shell().await;

    assert_eq!(shell.execute_line("date").await.unwrap(), 0);
    let output = contents(&shell, "/shell-output").await;
    assert!(output.contains(" UTC\n"), "{output}");
    // The test harness seeds UTC from the host clock.
    assert!(output.contains("UTC source: host\n"), "{output}");
}

#[cfg(feature = "time-commands")]
#[task::test]
async fn date_set_is_root_only_and_records_a_manual_source() {
    use xila::users::{GroupIdentifier, UserIdentifier};

    let mut shell = shell().await;
    let task = shell.task;

    let user = UserIdentifier::new(300);
    shell
        .context
        .users_manager
        .add_user(
            user,
            "date_tester",
            GroupIdentifier::ROOT,
            "/users/date_tester",
        )
        .unwrap();
    shell.context.task_manager.set_user(task, user).unwrap();
    assert_ne!(
        shell
            .execute_line("date --set 2027-01-15T08:00:00.123456789Z")
            .await
            .unwrap(),
        0
    );
    assert!(matches!(
        shell.context.time_manager.synchronization().unwrap().source,
        xila::time::ClockSource::Host
    ));

    shell
        .context
        .task_manager
        .set_user(task, UserIdentifier::ROOT)
        .unwrap();
    assert_eq!(
        shell
            .execute_line("date --set 2027-01-15T08:00:00.123456789Z")
            .await
            .unwrap(),
        0
    );
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains("UTC set to 2027-01-15 08:00:00.123456789 UTC"),
        "{}",
        contents(&shell, "/shell-output").await
    );
    let status = shell.context.time_manager.status();
    let synchronization = status.synchronization().unwrap();
    assert_eq!(synchronization.source, xila::time::ClockSource::Manual);
    assert_eq!(
        status.timestamp_at(synchronization.at_monotonic).unwrap(),
        xila::time::Timestamp::new(1_800_000_000, 123_456_789).unwrap()
    );

    assert_eq!(shell.execute_line("date").await.unwrap(), 0);
    let output = contents(&shell, "/shell-output").await;
    assert!(output.contains("2027-01-15 08:00"), "{output}");
    assert!(output.contains("UTC source: manual\n"), "{output}");

    assert_ne!(
        shell
            .execute_line("date --set 2027-13-15T08:00:00Z")
            .await
            .unwrap(),
        0
    );
    assert_ne!(
        shell
            .execute_line("date --set 2027-01-15T08:00:00+01:00")
            .await
            .unwrap(),
        0
    );
}

/// `sudo` does not run `date`, a built-in command, and Xila has no root login.
/// An administrator sets the time through the Shell executable.
#[cfg(feature = "time-commands")]
#[task::test]
async fn sudo_sets_the_time_through_the_shell_executable() {
    let (mut shell, _, user, group) = sudo_shell("sudo_date", true, b"secret\n").await;
    become_root(&shell);
    mount_executables!(
        shell.context,
        shell.context.virtual_file_system,
        shell.task,
        &[(
            &"/applications/executables/command_line_shell",
            crate::ShellExecutable
        )]
    )
    .await
    .unwrap();
    let manager = shell.context.task_manager;
    manager.set_user(shell.task, user).unwrap();
    manager.set_group(shell.task, group).unwrap();

    let status = shell
        .execute_line("sudo command_line_shell -c 'date --set 2027-01-15T08:00:00Z'")
        .await
        .unwrap();
    assert_eq!(shell_identity(&shell), (user, group));
    let errors = sudo_errors(&mut shell).await;
    assert_eq!((status, errors.as_str()), (0, ""));
    let output = sudo_output(&mut shell).await;
    assert!(
        output.contains("UTC set to 2027-01-15 08:00:00"),
        "{output}"
    );
    assert_eq!(
        shell.context.time_manager.synchronization().unwrap().source,
        xila::time::ClockSource::Manual
    );
}

#[cfg(feature = "time-commands")]
#[task::test]
async fn date_shows_local_time_when_tz_is_set() {
    use xila::users::UserIdentifier;

    let mut shell = shell().await;
    let task = shell.task;
    shell
        .context
        .task_manager
        .set_user(task, UserIdentifier::ROOT)
        .unwrap();
    assert_eq!(
        shell
            .execute_line("date --set 2027-01-15T08:00:00Z")
            .await
            .unwrap(),
        0
    );

    shell
        .context
        .task_manager
        .set_environment_variable(task, "TZ", "CET-1CEST,M3.5.0,M10.5.0/3")
        .unwrap();
    assert_eq!(shell.execute_line("date").await.unwrap(), 0);
    let output = contents(&shell, "/shell-output").await;
    assert!(output.contains("2027-01-15 08:00:00"), "{output}");
    assert!(output.contains(" UTC\n"), "{output}");
    assert!(
        output.contains("2027-01-15 09:00:00")
            && output.contains("+01:00 CET (local time, TZ=CET-1CEST"),
        "{output}"
    );

    // An unparseable TZ only downgrades the display to UTC: a warning goes to
    // standard error and the command still succeeds.
    shell
        .context
        .task_manager
        .set_environment_variable(task, "TZ", "not a zone")
        .unwrap();
    assert_eq!(shell.execute_line("date").await.unwrap(), 0);
    let output = contents(&shell, "/shell-output").await;
    // The second `date` printed UTC only: the single local-time line comes
    // from the first call above.
    assert!(output.contains(" UTC\n"), "{output}");
    assert_eq!(output.matches("(local time").count(), 1, "{output}");
    assert!(
        contents(&shell, "/shell-errors")
            .await
            .contains("warning: TZ is not a valid POSIX time zone rule string"),
        "{}",
        contents(&shell, "/shell-errors").await
    );
}

#[cfg(feature = "time-commands")]
#[task::test]
async fn date_set_rejects_times_before_the_build_date() {
    use xila::users::UserIdentifier;

    let mut shell = shell().await;
    shell
        .context
        .task_manager
        .set_user(shell.task, UserIdentifier::ROOT)
        .unwrap();
    // 2000 is earlier than any build date of this firmware.
    assert_ne!(
        shell
            .execute_line("date --set 2000-01-01T00:00:00Z")
            .await
            .unwrap(),
        0
    );
    assert!(matches!(
        shell.context.time_manager.synchronization().unwrap().source,
        xila::time::ClockSource::Host
    ));
    // A time after the build date is accepted.
    assert_eq!(
        shell
            .execute_line("date --set 2027-01-15T08:00:00Z")
            .await
            .unwrap(),
        0
    );
}

#[cfg(feature = "time-commands")]
#[task::test]
async fn uptime_shows_the_time_since_boot() {
    let mut shell = shell().await;

    assert_eq!(shell.execute_line("uptime").await.unwrap(), 0);
    let output = contents(&shell, "/shell-output").await;
    assert!(output.starts_with("up "), "{output}");
    assert!(
        output.trim_end().ends_with('0') || output.contains(':'),
        "{output}"
    );
}

#[cfg(feature = "time-commands")]
#[task::test]
async fn real_time_clock_command_shows_and_sets_the_clock() {
    use xila::users::{GroupIdentifier, UserIdentifier};

    let mut shell = shell().await;
    let task = shell.task;
    let clock = Box::leak(Box::new(
        peripherals::real_time_clock::MockRealTimeClock::new(Some(
            peripherals::real_time_clock::Time::new(1_800_000_000, 0),
        )),
    ));
    drivers_peripherals::real_time_clock::mount_real_time_clock(
        shell.context.virtual_file_system,
        task,
        clock,
    )
    .await
    .unwrap();

    // `show` is readable by every user.
    assert_eq!(shell.execute_line("real_time_clock show").await.unwrap(), 0);
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains("2027-01-15 08:00:00 UTC"),
        "{}",
        contents(&shell, "/shell-output").await
    );

    // The two set subcommands are root only.
    let user = UserIdentifier::new(301);
    shell
        .context
        .users_manager
        .add_user(
            user,
            "rtc_tester",
            GroupIdentifier::ROOT,
            "/users/rtc_tester",
        )
        .unwrap();
    shell.context.task_manager.set_user(task, user).unwrap();
    assert_ne!(
        shell
            .execute_line("real_time_clock clock_to_system")
            .await
            .unwrap(),
        0
    );
    assert_ne!(
        shell
            .execute_line("real_time_clock system_to_clock")
            .await
            .unwrap(),
        0
    );
    assert_eq!(clock.write_count(), 0);
    assert!(matches!(
        shell.context.time_manager.synchronization().unwrap().source,
        xila::time::ClockSource::Host
    ));

    shell
        .context
        .task_manager
        .set_user(task, UserIdentifier::ROOT)
        .unwrap();
    // system_to_clock stores the system UTC time in the clock.
    assert_eq!(
        shell
            .execute_line("date --set 2027-06-01T12:00:00Z")
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        shell
            .execute_line("real_time_clock system_to_clock")
            .await
            .unwrap(),
        0
    );
    assert_eq!(clock.write_count(), 1);
    let written = clock.time().unwrap();
    assert!(
        (1_811_851_200..=1_811_851_205).contains(&written.seconds),
        "{written:?}"
    );
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains("Real-time clock set to 2027-06-01 12:00:0"),
        "{}",
        contents(&shell, "/shell-output").await
    );

    // clock_to_system seeds UTC from the clock with ClockSource::Rtc.
    clock.set_time(Some(peripherals::real_time_clock::Time::new(
        1_900_000_000,
        123_456_789,
    )));
    assert_eq!(
        shell
            .execute_line("real_time_clock clock_to_system")
            .await
            .unwrap(),
        0
    );
    let status = shell.context.time_manager.status();
    let synchronization = status.synchronization().unwrap();
    assert_eq!(synchronization.source, xila::time::ClockSource::Rtc);
    assert_eq!(
        status.timestamp_at(synchronization.at_monotonic).unwrap(),
        xila::time::Timestamp::new(1_900_000_000, 123_456_789).unwrap()
    );
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains("UTC set from the real-time clock to 2030-03-17 17:46:40.123456789 UTC"),
        "{}",
        contents(&shell, "/shell-output").await
    );

    assert_ne!(
        shell
            .execute_line("real_time_clock frobnicate")
            .await
            .unwrap(),
        0
    );
}

#[cfg(feature = "time-commands")]
#[task::test]
async fn real_time_clock_without_a_valid_time_reports_it() {
    use xila::users::UserIdentifier;

    let mut shell = shell().await;
    let clock = Box::leak(Box::new(
        peripherals::real_time_clock::MockRealTimeClock::new(None),
    ));
    drivers_peripherals::real_time_clock::mount_real_time_clock(
        shell.context.virtual_file_system,
        shell.task,
        clock,
    )
    .await
    .unwrap();
    shell
        .context
        .task_manager
        .set_user(shell.task, UserIdentifier::ROOT)
        .unwrap();

    assert_eq!(shell.execute_line("real_time_clock show").await.unwrap(), 0);
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains("The real-time clock holds no valid time"),
        "{}",
        contents(&shell, "/shell-output").await
    );
    assert_ne!(
        shell
            .execute_line("real_time_clock clock_to_system")
            .await
            .unwrap(),
        0
    );
}

#[cfg(feature = "time-commands")]
#[task::test]
async fn the_new_commands_are_listed_in_help() {
    let mut shell = shell().await;

    assert_eq!(shell.execute_line("help").await.unwrap(), 0);
    let output = contents(&shell, "/shell-output").await;
    for command in ["date", "uptime", "real_time_clock"] {
        assert!(
            output.contains(command),
            "{command} missing from:\n{output}"
        );
    }
}

#[cfg(feature = "crash-command")]
#[task::test]
async fn crash_command_lists_shows_exports_and_clears_a_report() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use xila::crash::{Architecture, BuildIdentifier, Header, Limits, RecordKind, Writer};

    let mut shell = shell().await;
    let mut slot = [0; 512];
    let header = Header {
        program_counter: 0x1234,
        task_name: "Test",
        build_identifier: BuildIdentifier::ElfSha256([0xAB; 32]),
        ..Header::new(RecordKind::KernelPanic, Architecture::XtensaEsp32S3)
    };
    let original = Writer::new(&mut slot, &header, Limits::ESPRESSIF)
        .unwrap()
        .finish(format_args!("Test crash"), &[], |_| Some(0));
    xila::crash::persistence::import(shell.context.virtual_file_system, original, 128 * 1024)
        .await
        .unwrap();

    assert_eq!(shell.execute_line("crash").await.unwrap(), 0);
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains("1-kernel.xcr KernelPanic")
    );
    assert_eq!(shell.execute_line("crash show latest").await.unwrap(), 0);
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains("program_counter=0x1234")
    );

    assert_eq!(
        shell
            .execute_line("crash export > /temporary/export")
            .await
            .unwrap(),
        0
    );
    let encoded = contents(&shell, "/temporary/export").await;
    let encoded: String = encoded.lines().collect();
    let mut decoded = [0; 512];
    let length = STANDARD.decode_slice(encoded, &mut decoded).unwrap();
    assert_eq!(&decoded[..length], original);
    assert_eq!(
        shell
            .execute_line("crash export 1-kernel.xcr --raw > /temporary/raw")
            .await
            .unwrap(),
        0
    );
    let mut raw = Vec::new();
    File::read_from_path(
        shell.context.virtual_file_system,
        shell.task,
        "/temporary/raw",
        &mut raw,
    )
    .await
    .unwrap();
    assert_eq!(raw, original);

    assert_eq!(shell.execute_line("crash clear").await.unwrap(), 0);
    assert!(
        xila::crash::persistence::list(shell.context.virtual_file_system, shell.task)
            .await
            .unwrap()
            .is_empty()
    );
}

#[cfg(feature = "crash-command")]
#[task::test]
async fn crash_command_skips_an_unreadable_report() {
    use xila::crash::{Architecture, Header, Limits, RecordKind, Writer};

    let mut shell = shell().await;
    let mut slot = [0; 512];
    let header = Header {
        program_counter: 0x1234,
        task_name: "Test",
        ..Header::new(RecordKind::KernelPanic, Architecture::XtensaEsp32S3)
    };
    let original = Writer::new(&mut slot, &header, Limits::ESPRESSIF)
        .unwrap()
        .finish(format_args!("Test crash"), &[], |_| Some(0));
    xila::crash::persistence::import(shell.context.virtual_file_system, original, 128 * 1024)
        .await
        .unwrap();
    write_file(&shell, "/system/crashes/2-kernel.xcr", b"not a report").await;

    assert_eq!(shell.execute_line("crash").await.unwrap(), 0);
    let output = contents(&shell, "/shell-output").await;
    assert!(output.contains("1-kernel.xcr KernelPanic"));
    assert!(!output.contains("2-kernel.xcr"));
    let errors = contents(&shell, "/shell-errors").await;
    assert!(
        errors.contains("crash: warning: skipping unreadable report 2-kernel.xcr"),
        "unexpected standard error: {errors}"
    );
}

#[cfg(feature = "factory-reset")]
#[task::test]
async fn factory_reset_requires_root_and_complete_confirmation() {
    use xila::users::UserIdentifier;

    let (mut shell, terminal) =
        shell_with_login_terminal("/devices/reset_terminal", b"yes\n").await;
    let manager = shell.context.task_manager;
    manager
        .set_user(shell.task, UserIdentifier::new(380))
        .unwrap();
    assert_ne!(shell.execute_line("reset --factory").await.unwrap(), 0);
    assert!(terminal.echo_per_byte().is_empty());

    manager.set_user(shell.task, UserIdentifier::ROOT).unwrap();
    assert!(contents(&shell, "/shell-output").await.is_empty());

    let personal_file = "/data/shared/reset-test";
    write_file(&shell, personal_file, b"keep").await;
    for answer in [&b""[..], b"yes", b"no\n", b"yes please\n"] {
        terminal.input.lock().unwrap().0 = answer.iter().rev().copied().collect();
        assert_eq!(shell.execute_line("reset --factory").await.unwrap(), 0);
        assert_eq!(contents(&shell, personal_file).await, "keep");
        assert!(shell.running);
    }
    let output = contents(&shell, "/shell-output").await;
    assert_eq!(output.matches(t!("factory_reset.cancelled")).count(), 4);
}

#[cfg(feature = "factory-reset")]
#[task::test]
async fn a_stop_request_during_the_confirmation_cancels_the_factory_reset() {
    let (mut shell, terminal) = shell_with_login_terminal("/devices/reset_terminal", b"").await;
    terminal.set_blocked(true);
    let manager = shell.context.task_manager;
    let task = shell.task;
    let stop = async {
        for _ in 0..20 {
            task::yield_now().await;
        }
        manager
            .send_signal(task, task::signal::Signal::Termination)
            .unwrap();
    };
    let (status, ()) =
        embassy_futures::join::join(shell.execute_line("reset --factory"), stop).await;
    assert_eq!(status.unwrap(), 130);
    // The command itself sees the request: a dropped command has no message.
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains(t!("factory_reset.cancelled"))
    );
}

#[cfg(feature = "factory-reset")]
#[task::test]
async fn factory_reset_keeps_data_if_restart_is_unavailable() {
    let (mut shell, _) = shell_with_login_terminal("/devices/reset_terminal", b"yes\r\n").await;
    let personal_file = "/data/shared/reset-test";
    write_file(&shell, personal_file, b"keep").await;

    assert_ne!(shell.execute_line("reset --factory").await.unwrap(), 0);
    assert!(
        contents(&shell, "/shell-errors")
            .await
            .contains(t!("factory_reset.restart_unavailable"))
    );
    assert_eq!(contents(&shell, personal_file).await, "keep");
    assert!(shell.running);
}

#[cfg(feature = "process-control")]
#[task::test]
async fn processes_lists_tasks_and_stop_escalates_only_if_needed() {
    use task::signal::Signal;
    let mut shell = shell().await;
    let manager = shell.context.task_manager;
    let (cooperative, cooperative_id) = manager
        .spawn(
            shell.task,
            "Cooperative test program",
            None,
            async move |task| {
                while !manager.termination_requested(task) {
                    xila::task::wait_for_wake(None).await;
                }
                manager.pop_signal(task).unwrap()
            },
        )
        .await
        .unwrap();
    let (stubborn, stubborn_id) = manager
        .spawn(
            shell.task,
            "Stubborn test program",
            None,
            async move |task| {
                loop {
                    if manager.peek_signal(task) == Ok(Some(Signal::Kill)) {
                        return;
                    }
                    xila::task::wait_for_wake(None).await;
                }
            },
        )
        .await
        .unwrap();

    assert_eq!(shell.execute_line("processes").await.unwrap(), 0);
    let output = contents(&shell, "/shell-output").await;
    assert!(output.starts_with("ID\tUSER\tMEMORY\tNAME\n"));
    assert!(output.contains(&format!(
        "{cooperative_id}\troot\t-\t\"Cooperative test program\""
    )));

    assert_eq!(
        shell
            .execute_line(&format!("stop {cooperative_id}"))
            .await
            .unwrap(),
        0
    );
    assert_eq!(cooperative.join().await, Some(Signal::Termination));
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains(&format!("Task {cooperative_id} exited."))
    );

    assert_eq!(
        shell
            .execute_line(&format!("stop {stubborn_id}"))
            .await
            .unwrap(),
        0
    );
    stubborn.join().await;
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains(&format!("Kill sent to task {stubborn_id}."))
    );
    assert_ne!(
        shell
            .execute_line(&format!("stop {stubborn_id}"))
            .await
            .unwrap(),
        0
    );
    assert_ne!(shell.execute_line("stop 4294967296").await.unwrap(), 0);
}

#[cfg(not(feature = "process-control"))]
#[test]
fn process_commands_are_absent_when_disabled() {
    assert!(crate::commands::Builtin::find("processes").is_none());
    assert!(crate::commands::Builtin::find("stop").is_none());
}

#[cfg(feature = "terminal-interrupt")]
#[task::test]
async fn interrupt_stops_sudo_and_the_pipeline_and_returns_to_the_prompt() {
    use embassy_futures::{
        join::join,
        select::{Either, select},
    };
    let input = b"sudo identify wait_interrupt | identify wait_interrupt; echo unexpected\nsecret\necho $?\nexit\n";
    let (mut shell, terminal, user, group) = sudo_shell("interrupt_user", true, input).await;
    let interrupt = async {
        while IDENTIFY_RUNS
            .lock()
            .unwrap()
            .iter()
            .filter(|run| run.marker == "wait_interrupt")
            .count()
            != 2
        {
            task::yield_now().await;
        }
        let target = terminal.foreground.lock().unwrap().expect("no foreground");
        target.interrupt().unwrap();
    };
    let result = select(
        join(shell.main_stream(), interrupt),
        task::Manager::sleep(core::time::Duration::from_secs(5)),
    )
    .await;
    assert!(matches!(result, Either::First((Ok(()), ()))));
    assert!(terminal.foreground.lock().unwrap().is_none());
    assert_eq!(shell_identity(&shell), (user, group));
    let runs = identify_runs("wait_interrupt");
    assert!(
        runs.iter()
            .any(|run| run.user == xila::users::UserIdentifier::ROOT)
    );
    assert!(runs.iter().any(|run| run.user == user));
    let output = sudo_output(&mut shell).await;
    assert!(output.contains("\n@:/sudo_paths$ 130\n"), "{output:?}");
    assert!(!output.contains("unexpected"));
}

#[cfg(feature = "terminal-interrupt")]
#[task::test]
async fn foreground_selection_is_cleared_on_launch_failure() {
    let (mut shell, terminal) =
        shell_with_login_terminal("/devices/failed_launch", b"no_such_command\n").await;
    shell.main_stream().await.unwrap();
    assert!(terminal.foreground.lock().unwrap().is_none());
    assert_ne!(shell.last_status, 0);
}

#[cfg(feature = "terminal-interrupt")]
#[task::test]
async fn interrupt_wakes_sleep_before_its_deadline() {
    use embassy_futures::{
        join::join,
        select::{Either, select},
    };
    let (mut shell, terminal) = shell_with_login_terminal("/devices/interrupt_sleep", b"").await;
    let interrupt = async {
        task::yield_now().await;
        let target = terminal
            .foreground
            .lock()
            .unwrap()
            .expect("sleep has started");
        target.interrupt().unwrap();
    };
    let result = select(
        join(shell.execute_submitted("sleep 3"), interrupt),
        task::Manager::sleep(core::time::Duration::from_secs(1)),
    )
    .await;
    assert!(matches!(result, Either::First((Ok(130), ()))));
    assert!(terminal.foreground.lock().unwrap().is_none());
}

/// The program `last` ends with success after a stop request.
#[task::test]
async fn a_stop_request_before_a_command_gives_the_status_of_a_stop() {
    struct Last;
    impl xila::executable::ExecutableTrait for Last {
        fn main(standard: Standard<'static>, _: Vec<String>) -> xila::executable::MainFuture {
            Box::pin(async move {
                let manager = standard.context.task_manager;
                let task = manager.get_current_task_identifier().await;
                while !manager.termination_requested(task) {
                    task::Manager::sleep(core::time::Duration::from_millis(1)).await;
                }
                Ok(())
            })
        }
    }

    let mut shell = shell().await;
    let context = shell.context;
    let manager = context.task_manager;
    xila::executable::mount_executables!(
        context,
        context.virtual_file_system,
        shell.task,
        &[(&"/applications/executables/last", Last)]
    )
    .await
    .unwrap();
    let last = "/applications/executables/last";
    for (command, pending, expected) in [
        // The request comes while the program runs, and the shell skips `true`.
        (format!("{last}; true"), false, 130),
        (format!("{last} && true"), false, 130),
        // The shell skips no command.
        (last.to_string(), false, 0),
        (format!("{last} || true"), false, 0),
        // The request comes before the first command.
        ("true".to_string(), true, 130),
        ("true &".to_string(), true, 130),
    ] {
        let task = shell.task;
        let stop = async {
            if !pending {
                task::Manager::sleep(core::time::Duration::from_millis(20)).await;
                for program in manager.get_children(task).unwrap() {
                    manager
                        .send_signal(program, task::signal::Signal::Termination)
                        .unwrap();
                }
            }
            manager
                .send_signal(task, task::signal::Signal::Termination)
                .unwrap();
        };
        let result = if pending {
            stop.await;
            shell.main(vec!["-c".into(), command.clone()]).await
        } else {
            embassy_futures::join::join(shell.main(vec!["-c".into(), command.clone()]), stop)
                .await
                .0
        };
        let status = result.map_or_else(core::num::NonZeroUsize::get, |()| 0);
        assert_eq!(status, expected, "{command}");
        while manager.pop_signal(task).unwrap().is_some() {}
    }
}

/// These commands never wait for an event. They let the other tasks run after
/// some storage operations, and a stop request ends them there.
#[task::test]
async fn a_stop_request_ends_a_command_that_uses_the_storage() {
    let mut shell = shell().await;
    let manager = shell.context.task_manager;
    let long = vec![b'a'; 64 * 1024];
    write_file(&shell, "/long", &long).await;
    for directory in 0..20 {
        let line = format!("mkdir /temporary/{directory}");
        assert_eq!(shell.execute_line(&line).await.unwrap(), 0);
    }
    for (command, output) in [
        ("cp /long /copy", "/copy"),
        ("cat /long > /written", "/written"),
        #[cfg(feature = "file-utilities")]
        ("find / > /found", "/found"),
        #[cfg(feature = "file-utilities")]
        ("tree / > /drawn", "/drawn"),
    ] {
        assert_eq!(shell.execute_line(command).await.unwrap(), 0);
        let complete = contents(&shell, output).await.len();
        let task = shell.task;
        let stop = async {
            for _ in 0..3 {
                task::yield_now().await;
            }
            manager
                .send_signal(task, task::signal::Signal::Termination)
                .unwrap();
        };
        let (status, ()) = embassy_futures::join::join(shell.execute_line(command), stop).await;
        assert_eq!(status.unwrap(), 130, "{command}");
        while manager.pop_signal(task).unwrap().is_some() {}
        // The shell or the drop of the command closed the file.
        assert!(contents(&shell, output).await.len() < complete, "{command}");
    }
    assert_eq!(contents(&shell, "/shell-errors").await, "");
}

/// A file without an end. Each second read lets the other tasks run.
#[cfg(feature = "terminal-interrupt")]
#[derive(Default)]
struct EndlessText(std::sync::Mutex<bool>);

#[cfg(feature = "terminal-interrupt")]
impl xila::file_system::DirectBaseOperations for EndlessText {
    fn read(
        &self,
        context: &mut core::task::Context<'_>,
        buffer: &mut [u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        let mut pending = self.0.lock().unwrap();
        *pending = !*pending;
        if *pending {
            context.waker().wake_by_ref();
            return core::task::Poll::Pending;
        }
        let text = b"endless text\n";
        buffer[..text.len()].copy_from_slice(text);
        core::task::Poll::Ready(Ok(text.len()))
    }

    fn write(
        &self,
        _: &mut core::task::Context<'_>,
        _: &[u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        core::task::Poll::Ready(Err(xila::io_error::Kind::Unsupported))
    }
}

#[cfg(feature = "terminal-interrupt")]
impl xila::file_system::MountOperations for EndlessText {}
#[cfg(feature = "terminal-interrupt")]
impl xila::file_system::DirectCharacterDevice for EndlessText {}

#[cfg(feature = "terminal-interrupt")]
#[task::test]
async fn interrupt_ends_each_kind_of_command() {
    use embassy_futures::{
        join::join,
        select::{Either, select},
    };
    let (mut shell, terminal) = shell_with_login_terminal("/devices/interrupt_command", b"").await;
    terminal.set_blocked(true);
    let context = shell.context;
    context
        .virtual_file_system
        .mount_character_device(shell.task, "/devices/endless_text", EndlessText::default())
        .await
        .unwrap();
    for command in [
        // Reads the console.
        "cat",
        "cat > /typed",
        // Reads a file without an end.
        "cat /devices/endless_text",
        "cat /devices/endless_text > /devices/standard_io/null",
        #[cfg(feature = "file-utilities")]
        "grep absent /devices/endless_text",
        #[cfg(feature = "file-utilities")]
        "cat /devices/endless_text | grep absent",
        // Waits for space in the pipe.
        "cat /devices/endless_text | sleep 60",
        // Waits for a time.
        "sleep 60",
        // The shell does not start the next command.
        "cat; echo next > /unexpected",
        "cat || echo next > /unexpected",
    ] {
        let interrupt = async {
            for _ in 0..20 {
                task::yield_now().await;
            }
            let target = terminal.foreground.lock().unwrap().expect("no foreground");
            target.interrupt().unwrap();
        };
        let result = select(
            join(shell.execute_submitted(command), interrupt),
            task::Manager::sleep(core::time::Duration::from_secs(3)),
        )
        .await;
        assert!(matches!(result, Either::First((Ok(130), ()))), "{command}");
        assert!(terminal.foreground.lock().unwrap().is_none(), "{command}");
        // The shell accepts the next line.
        assert_eq!(shell.execute_submitted("true").await.unwrap(), 0);
    }
    assert!(
        context
            .virtual_file_system
            .get_statistics(&"/unexpected")
            .await
            .is_err()
    );
}

#[cfg(feature = "terminal-interrupt")]
#[task::test]
async fn interrupt_reaches_the_next_command_after_a_nested_shell() {
    interrupt_nested_shell("shell; identify wait_nested", "wait_nested").await;
}

#[cfg(feature = "terminal-interrupt")]
#[task::test]
async fn interrupt_stops_a_shell_reading_commands_from_a_file() {
    interrupt_nested_shell("shell < /commands", "wait_file").await;
    assert!(identify_runs("unexpected_line").is_empty());
}

#[cfg(feature = "terminal-interrupt")]
async fn interrupt_nested_shell(command: &str, marker: &str) {
    use embassy_futures::{
        join::join,
        select::{Either, select},
    };
    let (mut shell, terminal) = shell_with_login_terminal("/devices/nested_shell", b"exit\n").await;
    let context = shell.context;
    mount_executables!(
        context,
        context.virtual_file_system,
        shell.task,
        &[
            (&"/applications/executables/shell", crate::ShellExecutable),
            (&"/applications/executables/identify", Identify)
        ]
    )
    .await
    .unwrap();
    for (name, value) in [
        ("User", "root"),
        ("Host", "test"),
        ("PATH", "/applications/executables"),
    ] {
        context
            .task_manager
            .set_environment_variable(shell.task, name, value)
            .unwrap();
    }
    write_file(
        &shell,
        "/commands",
        b"identify wait_file\nidentify unexpected_line\n",
    )
    .await;
    let interrupt = async {
        while identify_runs(marker).is_empty() {
            task::yield_now().await;
        }
        let target = terminal
            .foreground
            .lock()
            .unwrap()
            .expect("outer selection");
        target.interrupt().unwrap();
    };
    let result = select(
        join(shell.execute_submitted(command), interrupt),
        task::Manager::sleep(core::time::Duration::from_secs(2)),
    )
    .await;
    assert!(matches!(result, Either::First((Ok(130), ()))));
    assert!(terminal.foreground.lock().unwrap().is_none());
}

/// The commands that have no option `--help`.
const COMMANDS_WITHOUT_HELP_OPTION: [&str; 8] = [
    "true",
    "false",
    "echo",
    "cat",
    "grep",
    "web_request",
    "pwd",
    "sudo",
];

#[task::test]
async fn each_built_in_command_has_a_help_and_a_completion() {
    use crate::commands::BUILTINS;

    async fn output(shell: &mut Shell, line: &str) -> String {
        let length = contents(shell, "/shell-output").await.len();
        assert_eq!(shell.execute_line(line).await.unwrap(), 0, "{line}");
        contents(shell, "/shell-output").await.split_off(length)
    }

    let mut shell = shell().await;
    let list = output(&mut shell, "help").await;
    let title = xila::internationalization::t!("help.built_in_commands_title");
    let names = list.strip_prefix(&format!("{title}\n")).unwrap();
    assert!(
        names
            .lines()
            .zip(BUILTINS)
            .all(|(name, builtin)| name == builtin.name)
    );
    assert!(names.lines().count() > BUILTINS.len());

    for builtin in BUILTINS {
        let name = builtin.name;
        let mut lines = vec![format!("help {name}")];
        if !COMMANDS_WITHOUT_HELP_OPTION.contains(&name) {
            lines.push(format!("{name} --help"));
        }
        for line in lines {
            let help = output(&mut shell, &line).await;
            assert!(help.contains(&format!("Usage: {name}")), "{line}");
            // `reset` has a translated help.
            assert!(
                name == "reset" || help == format!("{}\n", builtin.help),
                "{line}"
            );
        }
        #[cfg(feature = "completion")]
        {
            let completion = shell.complete(name, name.len()).await.unwrap();
            assert!(
                completion
                    .matches
                    .visible()
                    .iter()
                    .any(|found| found == name)
            );
        }
    }
}

#[task::test]
async fn true_and_false_ignore_their_arguments() {
    let mut shell = shell().await;
    for (line, status) in [
        ("true --ignored operand", 0),
        ("false --ignored operand", 1),
    ] {
        assert_eq!(shell.execute_line(line).await.unwrap(), status);
    }
    assert_eq!(contents(&shell, "/shell-output").await, "");
    assert_eq!(contents(&shell, "/shell-errors").await, "");
}

#[task::test]
async fn ls_starts_at_the_current_directory() {
    let mut shell = shell().await;
    for line in [
        "mkdir /outer",
        "mkdir /outer/inner",
        "mkdir /outer/inner/leaf",
    ] {
        assert_eq!(shell.execute_line(line).await.unwrap(), 0, "{line}");
    }
    let mut listed = 0;
    for (directory, line, entry) in [
        ("/outer", "ls", "inner"),
        ("/outer", "ls inner", "leaf"),
        ("/outer", "ls ./inner", "leaf"),
        ("/outer", "ls -l inner", "leaf"),
        ("/outer/inner", "ls ..", "inner"),
        ("/", "ls /outer/inner", "leaf"),
    ] {
        shell
            .execute_line(&format!("cd {directory}"))
            .await
            .unwrap();
        assert_eq!(shell.execute_line(line).await.unwrap(), 0, "{line}");
        let output = contents(&shell, "/shell-output").await;
        let found = output[listed..]
            .lines()
            .find(|found| found.split(' ').next_back() == Some(entry));
        assert!(found.is_some(), "{line}: {}", &output[listed..]);
        assert_eq!(found.unwrap().starts_with("d "), line.contains("-l"));
        listed = output.len();
    }
    assert_ne!(shell.execute_line("ls missing").await.unwrap(), 0);
}

#[cfg(feature = "console-management")]
#[path = "console_management_tests.rs"]
mod console_management;
