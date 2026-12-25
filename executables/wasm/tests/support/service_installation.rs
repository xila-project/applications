//! Installs a signed package with a service on a virtual device, and starts its
//! services as at a boot. The commands run in the Xila shell as root.

use crate::network_guest::GUEST;
use core::{
    task::{Context, Poll},
    time::Duration,
};
use ed25519_dalek::{Signer, SigningKey};
use embassy_futures::select::{Either, select};
use manifest::{Manifest, ManifestFile, SuitePublicKey, XilaVersion};
use std::sync::Mutex;
use verification::Sha256Verifier;
use xila::{
    executable::{self, ExecutableContext, Launch, Standard},
    file_system::{
        AccessFlags, DirectBaseOperations, DirectCharacterDevice, MemoryDevice, MountOperations,
        Size,
    },
    lifecycle, services,
    task::{self, EnvironmentVariable, JoinHandle, TaskIdentifier, signal::Signal},
    users::UserIdentifier,
    virtual_file_system::File,
};
use xila_package_writer::{SourceFile, write_package};

/// The standard error of each service, which is the console on a board.
const ERRORS: &str = "/devices/standard_io/error";
const SHELL: &str = "/applications/executables/command_line_shell";
const KEY: &str = "/temporary/package.pub";
/// The unit of the delays between two starts of a service, one second on a
/// board. A service that runs for 60 units gets all its starts again. A slow
/// computer needs seconds to load a program, so the unit is not shorter.
const UNIT: Duration = Duration::from_millis(200);

/// Collects the standard error of the services and of the shell.
pub async fn mount_messages(context: &'static ExecutableContext, task: TaskIdentifier) {
    let vfs = context.virtual_file_system;
    vfs.remove(task, ERRORS).await.unwrap();
    vfs.mount_character_device(task, ERRORS, Messages::default())
        .await
        .unwrap();
}

/// Gives the test the rights of root, an empty `/temporary`, the shell, the
/// installer and the public key of the packages.
pub async fn prepare(context: &'static ExecutableContext, task: TaskIdentifier) {
    let vfs = context.virtual_file_system;
    context
        .task_manager
        .set_user(task, UserIdentifier::ROOT)
        .unwrap();
    // The disk of the test has no room for the two versions and an archive.
    let archives = little_fs::FileSystem::new_format(
        MemoryDevice::<512>::new_static(512 * 1024),
        little_fs::Options::new(256),
    )
    .unwrap();
    vfs.mount_file_system(archives, "/temporary", task)
        .await
        .unwrap();
    File::write_to_path(vfs, task, KEY, developer().1.as_bytes())
        .await
        .unwrap();
    executable::mount_executables!(
        context,
        vfs,
        task,
        &[
            (SHELL, command_line_shell::ShellExecutable),
            (
                "/applications/executables/package",
                package_application::PackageExecutable
            )
        ]
    )
    .await
    .unwrap();
}

/// Removes the program of the test from the disk, which needs the room for the
/// package. Returns the program.
pub async fn take_program(context: &'static ExecutableContext, task: TaskIdentifier) -> Vec<u8> {
    let vfs = context.virtual_file_system;
    let mut program = Vec::new();
    File::read_from_path(vfs, task, GUEST, &mut program)
        .await
        .unwrap();
    vfs.remove(task, GUEST).await.unwrap();
    program
}

/// A signed package with one program and one service.
pub fn archive(
    name: &str,
    version: &str,
    program: (&str, &[u8]),
    service: &[u8],
    capabilities: &[&str],
) -> Vec<u8> {
    let payloads =
        [program, ("services/main.json", service)].map(|(path, bytes)| SourceFile { path, bytes });
    let files = payloads.iter().map(|file| {
        let mut hasher = Sha256Verifier::new();
        hasher.update(file.bytes).unwrap();
        let digest = hasher.finalize().unwrap();
        ManifestFile {
            path: file.path.into(),
            size: file.bytes.len() as u64,
            sha256: digest.iter().map(|byte| format!("{byte:02x}")).collect(),
        }
    });
    let manifest = Manifest {
        schema: Some(manifest::SCHEMA_URL.into()),
        format_version: manifest::FORMAT_VERSION,
        name: name.into(),
        version: version.into(),
        target: "wasm32-wasip1".into(),
        xila_version: XilaVersion::new(0, 1),
        capabilities: capabilities.iter().map(|&text| text.into()).collect(),
        files: files.collect(),
        metadata: None,
    };
    let (signer, key) = developer();
    let json = manifest::encode(&manifest).unwrap();
    let message = manifest::signed_message(manifest::SIGNED_DOMAIN, &key, json.as_bytes());
    let signature = [&[1][..], &signer.sign(&message.unwrap()).to_bytes()].concat();
    let mut archive = Vec::new();
    write_package(&mut archive, &manifest, &payloads, Some(&signature)).unwrap();
    archive
}

fn developer() -> (SigningKey, SuitePublicKey) {
    let signer = SigningKey::from_bytes(&[1; 32]);
    let key = SuitePublicKey::from_ed25519(signer.verifying_key().as_bytes());
    (signer, key)
}

/// Runs a command in the shell. Returns its errors.
pub async fn shell(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    command: &str,
) -> Result<(), String> {
    let launch = Launch::default().with_environment(vec![
        EnvironmentVariable::new("User", "root"),
        EnvironmentVariable::new("Host", "xila"),
        EnvironmentVariable::new("PATH", "/applications/executables"),
    ]);
    let words = vec!["-c".into(), command.into()];
    let standard = standard(context, task).await;
    let shell = executable::execute_with(context, SHELL, words, standard, None, launch);
    match shell.await.unwrap().join().await {
        0 => Ok(()),
        _ => Err(errors(context, task).await),
    }
}

/// Starts the services as at a boot.
pub async fn boot(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
) -> (JoinHandle<()>, TaskIdentifier) {
    let supervisor = async move |task| services::run(context, task, UNIT).await;
    context
        .task_manager
        .spawn(task, "Services", None, supervisor)
        .await
        .unwrap()
}

/// Panics with the messages of the service if `future` does not end in time.
pub async fn with_limit(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    future: impl Future<Output = ()>,
) {
    let limit = task::sleep(Duration::from_secs(60));
    if let Either::Second(()) = select(future, limit).await {
        panic!("no end after 60 seconds: {}", errors(context, task).await);
    }
}

/// Stops the services as before a restart.
pub async fn shut_down(
    context: &'static ExecutableContext,
    (handle, supervisor): (JoinHandle<()>, TaskIdentifier),
) {
    let manager = context.task_manager;
    manager
        .send_signal(supervisor, Signal::Termination)
        .unwrap();
    let now = || context.time_manager.monotonic_now();
    lifecycle::tasks::stop(manager, supervisor, &[], now, Duration::from_secs(5))
        .await
        .unwrap();
    handle.join().await;
}

/// Keeps the messages of the service until a read takes them. The test cannot
/// read them from a file, because the service keeps it open.
#[derive(Default)]
struct Messages(Mutex<Vec<u8>>);

impl DirectBaseOperations for Messages {
    fn read(
        &self,
        _: &mut Context<'_>,
        buffer: &mut [u8],
        _: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        let mut messages = self.0.lock().unwrap();
        let count = messages.len().min(buffer.len());
        for (target, byte) in buffer.iter_mut().zip(messages.drain(..count)) {
            *target = byte;
        }
        Poll::Ready(Ok(count))
    }

    fn write(
        &self,
        _: &mut Context<'_>,
        buffer: &[u8],
        _: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        self.0.lock().unwrap().extend_from_slice(buffer);
        Poll::Ready(Ok(buffer.len()))
    }
}

impl MountOperations for Messages {}
impl DirectCharacterDevice for Messages {}

/// Standard streams with the errors in [`Messages`].
pub async fn standard(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
) -> Standard<'static> {
    let vfs = context.virtual_file_system;
    let mut files = Vec::new();
    for path in [
        "/devices/standard_io/null",
        "/devices/standard_io/null",
        ERRORS,
    ] {
        let access = AccessFlags::READ_WRITE.into();
        files.push(File::open(vfs, task, path, access).await.unwrap());
    }
    let [input, output, errors] = files.try_into().ok().unwrap();
    Standard::new(context, input, output, errors)
}

/// The messages since the last call.
pub async fn errors(context: &'static ExecutableContext, task: TaskIdentifier) -> String {
    let vfs = context.virtual_file_system;
    let access = AccessFlags::Read.into();
    let mut file = File::open(vfs, task, ERRORS, access).await.unwrap();
    let mut messages = Vec::new();
    let mut buffer = [0; 256];
    loop {
        let count = file.read(&mut buffer).await.unwrap();
        messages.extend_from_slice(&buffer[..count]);
        if count == 0 {
            file.close(vfs).await.unwrap();
            return String::from_utf8(messages).unwrap();
        }
    }
}
