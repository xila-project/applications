//! Native packages on the virtual file system: installation, upgrade, removal,
//! refusal and launch. The fixtures are real archives that the package
//! manager's writer produces, with canonical manifests and Ed25519 signatures.

use crate::{
    install::{self, NATIVE_FROM_REPOSITORY, RUNNING_TARGET, WASM_TARGET},
    transaction::{self, LAYOUT},
};
use alloc::{
    boxed::Box,
    format,
    string::{String, ToString},
    vec::Vec,
};
use ed25519_dalek::{Signer, SigningKey};
use portable_atomic::{AtomicUsize, Ordering};
use xila::{
    executable::{
        self, ExecutableContext, ExecutableFormat, FormatHandler, FormatLaunch, FormatRequest,
        Standard,
    },
    file_system::{Path, Permission},
    task,
    task::TaskIdentifier,
    users::UserIdentifier,
    virtual_file_system::{Directory, File, VirtualFileSystem},
};
use xila_package_manager::installation::{self as installation, Mode};
use xila_package_manifest::{
    Archive, FORMAT_VERSION, Manifest, ManifestFile, PackageKey, RegistryEntry, SIGNED_DOMAIN,
    SuitePublicKey, XilaVersion,
};
use xila_package_verification::Sha256Verifier;
use xila_package_writer::{SourceFile, write_package};

const NAME: &str = "example.xila.native";
const PROGRAM: &[u8] = b"\x7fELF native program";
const SHORTCUT: &[u8] = br#"{"name":"Native","command":"@bundle/executables/hello","arguments":[],"terminal":true,"icon_string":"N","icon_color":[1,2,3]}"#;
const KEY_PATH: &str = "/temporary/developer.pub";
const OTHER_KEY_PATH: &str = "/temporary/other.pub";

/// A test archive and what it declares.
struct Fixture<'a> {
    version: &'a str,
    target: &'a str,
    xila_version: XilaVersion,
    program: &'a str,
    program_bytes: &'a [u8],
    signer: Option<&'a SigningKey>,
}

impl<'a> Fixture<'a> {
    fn native(version: &'a str, signer: &'a SigningKey) -> Self {
        Self {
            version,
            target: RUNNING_TARGET,
            xila_version: install::running_xila_version(),
            program: "executables/hello",
            program_bytes: PROGRAM,
            signer: Some(signer),
        }
    }

    fn manifest(&self) -> Manifest {
        let mut files = alloc::vec![
            describe(self.program, self.program_bytes),
            describe("shortcuts/main.json", SHORTCUT),
        ];
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Manifest {
            schema: Some(xila_package_manifest::SCHEMA_URL.into()),
            format_version: FORMAT_VERSION,
            name: NAME.into(),
            version: self.version.into(),
            target: self.target.into(),
            xila_version: self.xila_version,
            capabilities: Vec::new(),
            files,
            metadata: None,
        }
    }

    fn archive(&self) -> Vec<u8> {
        let manifest = self.manifest();
        let mut payloads = alloc::vec![
            (self.program, self.program_bytes),
            ("shortcuts/main.json", SHORTCUT),
        ];
        payloads.sort_by_key(|(path, _)| *path);
        let payloads: Vec<SourceFile<'_>> = payloads
            .into_iter()
            .map(|(path, bytes)| SourceFile { path, bytes })
            .collect();
        let signature = self.signer.map(|signer| {
            let key = public_key(signer);
            let json = xila_package_manifest::encode(&manifest).unwrap();
            let message =
                xila_package_manifest::signed_message(SIGNED_DOMAIN, &key, json.as_bytes())
                    .unwrap();
            [&[1][..], &signer.sign(&message).to_bytes()].concat()
        });
        let mut archive = Vec::new();
        write_package(&mut archive, &manifest, &payloads, signature.as_deref()).unwrap();
        archive
    }
}

fn describe(path: &str, bytes: &[u8]) -> ManifestFile {
    let mut hasher = Sha256Verifier::new();
    hasher.update(bytes).unwrap();
    let digest = hasher.finalize().unwrap();
    ManifestFile {
        path: path.into(),
        size: bytes.len() as u64,
        sha256: digest.iter().map(|byte| format!("{byte:02x}")).collect(),
    }
}

fn signer(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn public_key(signer: &SigningKey) -> SuitePublicKey {
    SuitePublicKey::from_ed25519(signer.verifying_key().as_bytes())
}

async fn write(vfs: &'static VirtualFileSystem, task: TaskIdentifier, path: &str, bytes: &[u8]) {
    File::write_to_path(vfs, task, Path::from_str(path), bytes)
        .await
        .unwrap();
}

/// Run `package` with `words` as root, as the shell does after `sudo`.
async fn package(standard: &mut Standard<'static>, words: &[&str]) -> Result<(), String> {
    let arguments: Vec<String> = words.iter().map(|word| word.to_string()).collect();
    crate::run(standard, &arguments).await
}

struct Device {
    standard: Standard<'static>,
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
}

impl Device {
    /// A device that trusts the key of `signer(1)` for the archives it installs.
    async fn new() -> Self {
        let standard = testing::initialize(false, false).await;
        let vfs = standard.context.virtual_file_system;
        let task = standard
            .context
            .task_manager
            .get_current_task_identifier()
            .await;
        standard
            .context
            .task_manager
            .set_user(task, UserIdentifier::ROOT)
            .unwrap();
        write(vfs, task, KEY_PATH, public_key(&signer(1)).as_bytes()).await;
        write(vfs, task, OTHER_KEY_PATH, public_key(&signer(2)).as_bytes()).await;
        Self {
            standard,
            vfs,
            task,
        }
    }

    async fn install(&mut self, command: &str, archive: &[u8], key: &str) -> Result<(), String> {
        let path = format!("/temporary/{NAME}.xpk");
        write(self.vfs, self.task, &path, archive).await;
        let result = package(&mut self.standard, &[command, &path, "--public-key", key]).await;
        self.vfs
            .remove(self.task, Path::from_str(&path))
            .await
            .unwrap();
        result
    }

    async fn installed_version(&self) -> Option<String> {
        install::installed_manifest(self.vfs, self.task, NAME)
            .await
            .unwrap()
            .map(|manifest| manifest.version().to_string())
    }

    /// Whether the bundles directory holds no entry, hidden staging included.
    async fn is_clean(&self) -> bool {
        let mut directory =
            Directory::open(self.vfs, self.task, Path::from_str(install::INSTALLED_ROOT))
                .await
                .unwrap();
        let mut clean = true;
        while let Some(entry) = directory.read().await.unwrap() {
            clean &= matches!(entry.name.as_str(), "." | "..");
        }
        directory.close(self.vfs).await.unwrap();
        clean
    }
}

#[task::test]
async fn installs_upgrades_and_removes_a_native_package() {
    let mut device = Device::new().await;
    let developer = signer(1);

    device
        .install(
            "install",
            &Fixture::native("1.0.0", &developer).archive(),
            KEY_PATH,
        )
        .await
        .unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
    let program = format!("{}/executables/hello", LAYOUT.bundle(NAME));
    let mut bytes = Vec::new();
    File::read_from_path(
        device.vfs,
        device.task,
        Path::from_str(&program),
        &mut bytes,
    )
    .await
    .unwrap();
    assert_eq!(bytes, PROGRAM);
    assert_eq!(
        install::list(device.vfs, device.task).await.unwrap(),
        [NAME]
    );

    // An installed package is not installed twice, but it upgrades.
    let mut newer = Fixture::native("1.1.0", &developer);
    let error = device
        .install("install", &newer.archive(), KEY_PATH)
        .await
        .unwrap_err();
    assert!(error.contains("already installed"), "{error}");
    newer.program_bytes = b"\x7fELF native program, second version";
    device
        .install("upgrade", &newer.archive(), KEY_PATH)
        .await
        .unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("1.1.0"));
    bytes.clear();
    File::read_from_path(
        device.vfs,
        device.task,
        Path::from_str(&program),
        &mut bytes,
    )
    .await
    .unwrap();
    assert_eq!(bytes, newer.program_bytes);

    package(&mut device.standard, &["remove", NAME])
        .await
        .unwrap();
    assert_eq!(device.installed_version().await, None);
    assert!(device.is_clean().await);
}

#[task::test]
async fn refuses_a_native_package_that_does_not_fit_the_device() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let running = install::running_xila_version();

    // The target check runs before the payload is read: this payload does not
    // match its hash, and the error still names the target.
    let mut wrong_target = Fixture::native("1.0.0", &developer);
    wrong_target.target = "thumbv7em-none-eabihf";
    let mut archive = wrong_target.archive();
    let offset = archive
        .windows(PROGRAM.len())
        .position(|window| window == PROGRAM)
        .unwrap();
    archive[offset + 8] ^= 1;
    let error = device
        .install("install", &archive, KEY_PATH)
        .await
        .unwrap_err();
    assert!(
        error.contains("package targets thumbv7em-none-eabihf"),
        "{error}"
    );
    assert!(error.contains(RUNNING_TARGET), "{error}");

    // A WebAssembly target other than the supported one is not native code.
    wrong_target.target = "wasm32-wasip2";
    let error = device
        .install("install", &wrong_target.archive(), KEY_PATH)
        .await
        .unwrap_err();
    assert!(error.contains("package targets wasm32-wasip2"), "{error}");

    // The native binary interface is the Xila version.
    for version in [
        XilaVersion::new(running.major, running.minor.wrapping_add(1)),
        XilaVersion::new(running.major.wrapping_add(1), running.minor),
    ] {
        let mut wrong_version = Fixture::native("1.0.0", &developer);
        wrong_version.xila_version = version;
        let error = device
            .install("install", &wrong_version.archive(), KEY_PATH)
            .await
            .unwrap_err();
        assert!(
            error.contains(&format!("package requires Xila {version}")),
            "{error}"
        );
    }

    // A package of the right target without a native executable.
    let mut no_program = Fixture::native("1.0.0", &developer);
    no_program.program = "executables/hello.wasm";
    let error = device
        .install("install", &no_program.archive(), KEY_PATH)
        .await
        .unwrap_err();
    assert!(error.contains("no bundled native executable"), "{error}");

    assert_eq!(device.installed_version().await, None);
    assert!(
        device.is_clean().await,
        "refusals leave no staging directory"
    );
}

#[task::test]
async fn refuses_a_native_package_without_a_publisher_key_the_administrator_chose() {
    let mut device = Device::new().await;
    let developer = signer(1);

    // A key that did not sign the package.
    let signed = Fixture::native("1.0.0", &developer).archive();
    let error = device
        .install("install", &signed, OTHER_KEY_PATH)
        .await
        .unwrap_err();
    assert!(error.contains("package rejected"), "{error}");

    // No signature at all, with and without the explicit override.
    let mut unsigned = Fixture::native("1.0.0", &developer);
    unsigned.signer = None;
    let archive = unsigned.archive();
    let error = device
        .install("install", &archive, KEY_PATH)
        .await
        .unwrap_err();
    assert!(error.contains("package rejected"), "{error}");
    let path = format!("/temporary/{NAME}.xpk");
    write(device.vfs, device.task, &path, &archive).await;
    let error = package(
        &mut device.standard,
        &["install", &path, "--allow-untrusted"],
    )
    .await
    .unwrap_err();
    assert!(
        error.contains("sign them and install with --public-key"),
        "{error}"
    );

    assert_eq!(device.installed_version().await, None);
    assert!(device.is_clean().await);
}

#[task::test]
async fn refuses_a_native_package_that_comes_from_a_repository() {
    let device = Device::new().await;
    let developer = signer(1);
    let fixture = Fixture::native("1.0.0", &developer);
    let manifest = fixture.manifest();
    let archive = fixture.archive();
    let path = format!("/temporary/{NAME}.xpk");
    write(device.vfs, device.task, &path, &archive).await;
    let digest = install::archive_sha256(device.vfs, device.task, &path)
        .await
        .unwrap();
    let key = public_key(&developer);
    let entry = RegistryEntry::from_manifest(
        &manifest,
        PackageKey {
            generation: 1,
            public_key: xila_package_manifest::encode_public_key(&key),
        },
        Archive {
            url: "https://example.com/native.xpk".into(),
            sha256: digest.clone(),
            size: archive.len() as u64,
        },
    )
    .unwrap();

    // The resolver refuses before the download.
    let error = crate::repository::refuse_native(&entry).unwrap_err();
    assert!(error.contains(NATIVE_FROM_REPOSITORY), "{error}");
    let mut wasm = entry.clone();
    wasm.target = WASM_TARGET.into();
    crate::repository::refuse_native(&wasm).unwrap();

    // The installer refuses too, even when the key and the entry are right.
    let mut session = transaction::begin(device.vfs, device.task).await.unwrap();
    let error = match install::install_verified(
        &mut session,
        device.vfs,
        device.task,
        &path,
        Some(&key),
        Some(&entry),
        Some("xila"),
        &digest,
        Mode::Install,
        &[],
    )
    .await
    {
        Ok(_) => panic!("a repository must not install native code"),
        Err(error) => error,
    };
    assert!(error.contains(NATIVE_FROM_REPOSITORY), "{error}");
    assert!(
        installation::origin(&mut session.storage, &LAYOUT, NAME)
            .await
            .unwrap()
            .is_none()
    );
    drop(session);
    assert!(device.is_clean().await);
}

#[task::test]
async fn webassembly_packages_keep_working_and_stay_non_executable() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut fixture = Fixture::native("1.0.0", &developer);
    fixture.target = WASM_TARGET;
    fixture.program = "executables/hello.wasm";
    fixture.program_bytes = b"\0asm";
    device
        .install("install", &fixture.archive(), KEY_PATH)
        .await
        .unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
    let statistics = device
        .vfs
        .get_statistics(&Path::from_str(&format!(
            "{}/executables/hello.wasm",
            LAYOUT.bundle(NAME)
        )))
        .await
        .unwrap();
    assert!(
        !statistics
            .permissions
            .get_others()
            .contains(Permission::Execute)
    );
}

static LAUNCHES: AtomicUsize = AtomicUsize::new(0);

/// Stands in for the native loader: it records that the launcher dispatched
/// the installed file by its ELF magic, then reports a failure so that no
/// program starts.
struct Recorder;

impl FormatHandler for Recorder {
    fn launch(&self, mut request: FormatRequest) -> FormatLaunch<'_> {
        Box::pin(async move {
            let mut magic = [0; 4];
            request.file.read(&mut magic).await.unwrap();
            assert_eq!(&magic, b"\x7fELF");
            assert_eq!(request.file_size, PROGRAM.len() as u64);
            assert_eq!(request.name, "hello");
            LAUNCHES.fetch_add(1, Ordering::SeqCst);
            Err(executable::Error::from(xila::io_error::Kind::Unsupported))
        })
    }
}

static FORMATS: [ExecutableFormat; 1] = [ExecutableFormat::new(*b"\x7fELF", &Recorder)];

#[task::test]
async fn the_launcher_runs_an_installed_native_program_for_any_user() {
    let mut device = Device::new().await;
    let developer = signer(1);
    device
        .install(
            "install",
            &Fixture::native("1.0.0", &developer).archive(),
            KEY_PATH,
        )
        .await
        .unwrap();

    let source = device.standard.context;
    let mut context = ExecutableContext::new(
        source.task_manager,
        source.users_manager,
        source.virtual_file_system,
        source.time_manager,
    );
    context.formats = &FORMATS;
    let context: &'static ExecutableContext = Box::leak(Box::new(context));

    let administrator = context
        .users_manager
        .get_user_identifier("administrator")
        .await
        .unwrap();
    context
        .task_manager
        .set_user(device.task, administrator)
        .unwrap();
    let program = format!("{}/executables/hello", LAYOUT.bundle(NAME));
    let launched = executable::execute(
        context,
        Path::from_str(&program),
        Vec::new(),
        device.standard,
        None,
    )
    .await;
    assert!(launched.is_err(), "the recording handler starts no program");
    assert_eq!(
        LAUNCHES.load(Ordering::SeqCst),
        1,
        "the file reached the loader"
    );
}
