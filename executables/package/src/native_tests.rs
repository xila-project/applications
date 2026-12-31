//! Native packages on the virtual file system: installation, upgrade, removal,
//! refusal and launch. The fixtures are real archives that the package
//! manager's writer produces, with canonical manifests and Ed25519 signatures.

use crate::{
    heap_probe,
    install::{self, RUNNING_TARGET, WASM_TARGET},
    repository,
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
use std::{collections::BTreeMap, sync::Mutex, task::Context, task::Poll};
use xila::{
    executable::{
        self, ExecutableContext, ExecutableFormat, FormatHandler, FormatLaunch, FormatRequest,
        Standard,
    },
    file_system::{
        AccessFlags, DirectBaseOperations, DirectCharacterDevice, MountOperations, Path,
        Permissions, Size,
    },
    task,
    task::TaskIdentifier,
    users::UserIdentifier,
    virtual_file_system::{Directory, File, VirtualFileSystem},
};
use xila_package_manager::installation::{Mode, Storage};
use xila_package_manifest::{
    Archive, ENTRY_DOMAIN, FORMAT_VERSION, INDEX_DOMAIN, INDEX_FORMAT_VERSION, INDEX_PATH,
    INDEX_SCHEMA_URL, Index, IndexFile, Manifest, ManifestFile, NamedKey, ORIGIN_FORMAT_VERSION,
    PackageKey, ROOT_DOMAIN, ROOT_PATH, ROOT_SCHEMA_URL, ROTATION_DOMAIN, ROTATION_FORMAT_VERSION,
    ROTATION_SCHEMA_URL, RegistryEntry, Repository, Root, Rotation, SIGNATURE_SUFFIX,
    SIGNED_DOMAIN, SuitePolicy, SuitePublicKey, TRUST_FORMAT_VERSION, XilaVersion,
    root_version_path,
};
use xila_package_verification::Sha256Verifier;
#[cfg(not(feature = "slh-dsa-sha2-128s"))]
use xila_package_verification::Suite;
use xila_package_writer::{SourceFile, write_package};

const NAME: &str = "example.xila.native";
const PROGRAM: &[u8] = b"\x7fELF native program";
const SECOND_PROGRAM: &str = "executables/world";
pub(crate) const SHORTCUT: &[u8] = br#"{"name":"Native","command":"@bundle/executables/hello","arguments":[],"terminal":true,"icon_string":"N","icon_color":[1,2,3]}"#;
const PROGRAM_MODE: Permissions = Permissions::from_octal(0o555).unwrap();
const DATA_MODE: Permissions = Permissions::from_octal(0o444).unwrap();
const KEY_PATH: &str = "/temporary/developer.pub";
const OTHER_KEY_PATH: &str = "/temporary/other.pub";

/// A test archive and what it declares.
pub(crate) struct Fixture<'a> {
    name: &'a str,
    previous: Option<&'a SigningKey>,
    version: &'a str,
    target: &'a str,
    xila_version: XilaVersion,
    program: &'a str,
    pub(crate) program_bytes: &'a [u8],
    second_program: Option<&'a [u8]>,
    signer: Option<&'a SigningKey>,
    /// Extra data files, to make a large inventory.
    resources: usize,
    /// Service files, or other text files: the path in the archive and the contents.
    services: &'a [(&'a str, &'a str)],
    capabilities: &'a [&'a str],
    /// Add a member that this version does not know to the manifest.
    added_member: bool,
    /// Use the next format version in the manifest.
    later_format: bool,
    /// The suite byte of the signature.
    suite: u8,
}

impl<'a> Fixture<'a> {
    pub(crate) fn native(version: &'a str, signer: &'a SigningKey) -> Self {
        Self {
            name: NAME,
            previous: None,
            version,
            target: RUNNING_TARGET,
            xila_version: install::running_xila_version(),
            program: "executables/hello",
            program_bytes: PROGRAM,
            second_program: None,
            signer: Some(signer),
            resources: 0,
            services: &[],
            capabilities: &[],
            added_member: false,
            later_format: false,
            suite: Suite::Ed25519 as u8,
        }
    }

    fn webassembly(version: &'a str, signer: &'a SigningKey) -> Self {
        Self {
            target: WASM_TARGET,
            program: "executables/hello.wasm",
            program_bytes: b"\0asm",
            ..Self::native(version, signer)
        }
    }

    /// The files of the archive, in archive order.
    fn payloads(&self) -> Vec<(String, &'a [u8])> {
        let mut payloads = alloc::vec![
            (self.program.to_string(), self.program_bytes),
            ("shortcuts/main.json".to_string(), SHORTCUT),
        ];
        payloads.extend(
            self.second_program
                .map(|bytes| (SECOND_PROGRAM.to_string(), bytes)),
        );
        payloads.extend(
            (0..self.resources)
                .map(|index| (format!("resources/{index:03}"), b"resource".as_slice())),
        );
        payloads.extend(
            self.services
                .iter()
                .map(|(path, contents)| (path.to_string(), contents.as_bytes())),
        );
        payloads.sort();
        payloads
    }

    pub(crate) fn manifest(&self) -> Manifest {
        let files = self
            .payloads()
            .iter()
            .map(|(path, bytes)| describe(path, bytes))
            .collect();
        Manifest {
            schema: Some(xila_package_manifest::SCHEMA_URL.into()),
            format_version: FORMAT_VERSION,
            name: self.name.into(),
            version: self.version.into(),
            target: self.target.into(),
            xila_version: self.xila_version,
            capabilities: self
                .capabilities
                .iter()
                .map(|capability| capability.to_string())
                .collect(),
            files,
            metadata: None,
        }
    }

    pub(crate) fn archive(&self) -> Vec<u8> {
        let manifest = self.manifest();
        let payloads = self.payloads();
        let payloads: Vec<SourceFile<'_>> = payloads
            .iter()
            .map(|(path, bytes)| SourceFile { path, bytes })
            .collect();
        let json = xila_package_manifest::encode(&manifest).unwrap();
        // The text has the same length, because the archive header holds it.
        let start = "https://example.com\",\"added\":\"";
        let schema = xila_package_manifest::SCHEMA_URL;
        let added = format!("{start:a<width$}", width = schema.len());
        let text = if self.added_member {
            json.replacen(schema, &added, 1)
        } else {
            json.clone()
        };
        let text = if self.later_format {
            later_format(&text)
        } else {
            text
        };
        assert_eq!(text.len(), json.len());
        let signature = self
            .signer
            .map(|signer| sign(signer, SIGNED_DOMAIN, text.as_bytes()));
        let mut archive = Vec::new();
        write_package(&mut archive, &manifest, &payloads, signature.as_deref()).unwrap();
        let position = archive
            .windows(json.len())
            .position(|window| window == json.as_bytes())
            .unwrap();
        archive[position..position + text.len()].copy_from_slice(text.as_bytes());
        if let Some(signature) = signature {
            let mut windows = archive.windows(signature.len());
            let position = windows.position(|window| window == signature).unwrap();
            archive[position] = self.suite;
        }
        archive
    }
}

/// `document` with the next format version, which has the same length.
fn later_format(document: &str) -> String {
    const MEMBER: &str = "\"format_version\":";
    let position = document.find(MEMBER).unwrap() + MEMBER.len();
    let digit = document.as_bytes()[position] - b'0';
    assert!(digit < 9);
    let (start, end) = (&document[..position], &document[position + 1..]);
    format!("{start}{}{end}", digit + 1)
}

/// An Ed25519 signature record: the suite byte, then the signature.
fn sign(signer: &SigningKey, domain: &[u8], bytes: &[u8]) -> Vec<u8> {
    let message =
        xila_package_manifest::signed_message(domain, &public_key(signer), bytes).unwrap();
    [&[1][..], &signer.sign(&message).to_bytes()].concat()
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

pub(crate) fn signer(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

pub(crate) fn public_key(signer: &SigningKey) -> SuitePublicKey {
    SuitePublicKey::from_ed25519(signer.verifying_key().as_bytes())
}

pub(crate) async fn write(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    path: &str,
    bytes: &[u8],
) {
    File::write_to_path(vfs, task, Path::from_str(path), bytes)
        .await
        .unwrap();
}

/// Run `package` with `words` as root, as the shell does after `sudo`.
async fn package(standard: &mut Standard<'static>, words: &[&str]) -> Result<(), String> {
    let arguments: Vec<String> = words.iter().map(|word| word.to_string()).collect();
    run(standard, &arguments).await
}

pub(crate) async fn run(
    standard: &mut Standard<'static>,
    arguments: &[String],
) -> Result<(), String> {
    crate::run(
        standard,
        arguments,
        #[cfg(feature = "code-store")]
        code_store::Index::blank(),
    )
    .await
}

/// Run a command with its standard output and error in files. Return whether
/// it succeeded and both texts.
async fn output(device: &Device, words: &[&str]) -> (bool, String, String) {
    let (status, output, errors) = status(device, words).await;
    (status == 0, output, errors)
}

/// Like [`output`], with the exit status.
async fn status(device: &Device, words: &[&str]) -> (usize, String, String) {
    const PATHS: [&str; 3] = ["/temporary/input", "/temporary/output", "/temporary/errors"];
    let mut files = Vec::new();
    for path in PATHS {
        write(device.vfs, device.task, path, b"").await;
        let path = Path::from_str(path);
        let access = AccessFlags::READ_WRITE.into();
        files.push(
            File::open(device.vfs, device.task, path, access)
                .await
                .unwrap(),
        );
    }
    let [input, output, errors] = files.try_into().ok().unwrap();
    let standard = Standard::new(device.standard.context, input, output, errors);
    let arguments = words.iter().map(|word| word.to_string()).collect();
    let result = crate::main(
        standard,
        arguments,
        #[cfg(feature = "code-store")]
        code_store::Index::blank(),
    )
    .await;
    let mut texts = Vec::new();
    for path in &PATHS[1..] {
        let mut bytes = Vec::new();
        File::read_from_path(device.vfs, device.task, Path::from_str(path), &mut bytes)
            .await
            .unwrap();
        texts.push(String::from_utf8(bytes).unwrap());
    }
    let errors = texts.pop().unwrap();
    let status = result.map_or_else(|status| status.get(), |()| 0);
    (status, texts.pop().unwrap(), errors)
}

pub(crate) struct Device {
    standard: Standard<'static>,
    pub(crate) vfs: &'static VirtualFileSystem,
    pub(crate) task: TaskIdentifier,
}

impl Device {
    /// A device that trusts the key of `signer(1)` for the archives it installs.
    pub(crate) async fn new() -> Self {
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

    /// The permissions of a file of the installed package.
    async fn mode(&self, relative: &str) -> Permissions {
        self.vfs
            .get_statistics(&Path::from_str(&format!(
                "{}/{relative}",
                LAYOUT.bundle(NAME)
            )))
            .await
            .unwrap()
            .permissions
    }

    async fn exists(&self, relative: &str) -> bool {
        transaction::VirtualStorage::new(self.vfs, self.task)
            .exists(&format!("{}/{relative}", LAYOUT.bundle(NAME)))
            .await
            .unwrap()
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
    // Only the file of `executables/` is a program.
    assert_eq!(device.mode("executables/hello").await, PROGRAM_MODE);
    assert_eq!(device.mode("shortcuts/main.json").await, DATA_MODE);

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
        error.contains("it targets thumbv7em-none-eabihf"),
        "{error}"
    );
    assert!(error.contains(RUNNING_TARGET), "{error}");

    // A WebAssembly target other than the supported one is not native code.
    for target in ["wasm32-wasip2", "wasm32-unknown-unknown"] {
        wrong_target.target = target;
        let error = device
            .install("install", &wrong_target.archive(), KEY_PATH)
            .await
            .unwrap_err();
        assert!(
            error.contains("not a WASI Preview 1 application"),
            "{error}"
        );
    }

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
            error.contains(&format!("it requires Xila {version}")),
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
async fn a_native_package_needs_the_signature_of_its_developer() {
    let mut device = Device::new().await;
    let developer = signer(1);

    // A key that did not sign the package.
    let signed = Fixture::native("1.0.0", &developer).archive();
    let error = device
        .install("install", &signed, OTHER_KEY_PATH)
        .await
        .unwrap_err();
    assert!(error.contains("package rejected"), "{error}");

    // A valid signed manifest cannot authorize different file contents.
    let mut damaged = signed;
    let payload = damaged
        .windows(PROGRAM.len())
        .position(|bytes| bytes == PROGRAM)
        .unwrap();
    damaged[payload] ^= 1;
    let error = device
        .install("install", &damaged, KEY_PATH)
        .await
        .unwrap_err();
    assert!(error.contains("InvalidDigest"), "{error}");
    assert_eq!(device.installed_version().await, None);
    assert!(device.is_clean().await);

    // No signature: rejected, also with the option for an unknown publisher.
    let mut unsigned = Fixture::native("1.0.0", &developer);
    unsigned.signer = None;
    let archive = unsigned.archive();
    let error = device
        .install("install", &archive, KEY_PATH)
        .await
        .unwrap_err();
    assert!(error.contains("package rejected"), "{error}");
    assert_eq!(device.installed_version().await, None);
    assert!(device.is_clean().await);

    let path = format!("/temporary/{NAME}.xpk");
    let untrusted = ["install", &path, "--allow-untrusted"];
    write(device.vfs, device.task, &path, &archive).await;
    let error = package(&mut device.standard, &untrusted).await.unwrap_err();
    assert!(error.contains("--public-key"), "{error}");
    assert_eq!(device.installed_version().await, None);
    assert!(device.is_clean().await);

    // A WebAssembly package installs with this option.
    let mut unsigned = Fixture::webassembly("1.0.0", &developer);
    unsigned.signer = None;
    let archive = unsigned.archive();
    write(device.vfs, device.task, &path, &archive).await;
    package(&mut device.standard, &untrusted).await.unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
    let origin = repository::origin(device.vfs, device.task, NAME)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin.archive_sha256, describe("archive", &archive).sha256);
    assert_eq!(origin.package_key, None);
}

/// The files of the test registry, keyed by URL, and the response in progress.
#[derive(Default)]
struct Pages {
    files: BTreeMap<String, Vec<u8>>,
    head: Option<&'static [u8]>,
    body: Vec<u8>,
    offset: usize,
    /// The error of each read, as the device reports a failed connection.
    failure: Option<xila::io_error::Kind>,
    /// The number of requests of any kind.
    requests: usize,
    archive_requests: usize,
    index_requests: usize,
    disconnect: Option<String>,
    /// The task to stop at the next request of an archive.
    terminate: Option<(&'static task::Manager, TaskIdentifier)>,
    interrupt: bool,
    /// The URL of each request with an `Authorization` header, and its value.
    #[cfg(feature = "fleet")]
    authorized: Vec<(String, String)>,
    /// The path that answers with a redirect, and the head of its response.
    redirected: Option<(&'static str, &'static [u8])>,
    /// The URL and the document of each `POST`.
    #[cfg(feature = "fleet-report")]
    documents: Vec<(String, String)>,
    /// The receiver of the reports sends nothing, or repeats `100 Continue`. The
    /// device removes each interim answer, so the installer reads nothing.
    #[cfg(feature = "fleet-report")]
    receiver: Option<Unfinished>,
    #[cfg(feature = "fleet-report")]
    waits: Option<Unfinished>,
}

#[cfg(feature = "fleet-report")]
#[derive(Clone, Copy)]
enum Unfinished {
    Silent,
    Continue,
}

/// The HTTPS client device, backed by `Pages`: every request written starts
/// the response for its URL, published as its head and then its body.
struct Client(&'static Mutex<Pages>);

impl MountOperations for Client {}
impl DirectCharacterDevice for Client {}

impl DirectBaseOperations for Client {
    fn read(
        &self,
        #[cfg_attr(not(feature = "fleet-report"), expect(unused_variables))] context: &mut Context<
            '_,
        >,
        buffer: &mut [u8],
        _: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        let mut pages = self.0.lock().unwrap();
        if let Some(failure) = pages.failure {
            return Poll::Ready(Err(failure));
        }
        #[cfg(feature = "fleet-report")]
        if let Some(waits) = pages.waits {
            if matches!(waits, Unfinished::Continue) {
                context.waker().wake_by_ref();
            }
            return Poll::Pending;
        }
        if let Some(head) = pages.head.take() {
            buffer[..head.len()].copy_from_slice(head);
            return Poll::Ready(Ok(head.len()));
        }
        if pages.offset > 0 && pages.interrupt {
            pages.disconnect = None;
            return Poll::Ready(Err(xila::io_error::Kind::ConnectionReset));
        }
        let start = pages.offset;
        let count = buffer.len().min(pages.body.len() - start);
        buffer[..count].copy_from_slice(&pages.body[start..start + count]);
        pages.offset += count;
        Poll::Ready(Ok(count))
    }

    fn write(
        &self,
        _: &mut Context<'_>,
        buffer: &[u8],
        _: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        let request = core::str::from_utf8(buffer).unwrap();
        let path = request.split(' ').nth(1).unwrap();
        let host = request
            .lines()
            .find_map(|line| line.strip_prefix("Host: "))
            .unwrap();
        let pages = &mut *self.0.lock().unwrap();
        pages.body.clear();
        pages.requests += 1;
        pages.interrupt = pages.disconnect.as_deref() == Some(path);
        #[cfg(feature = "fleet")]
        if let Some(value) = request
            .lines()
            .find_map(|line| line.strip_prefix("Authorization: "))
        {
            let url = format!("https://{host}{path}");
            pages.authorized.push((url, value.into()));
        }
        #[cfg(feature = "fleet-report")]
        {
            pages.waits = None;
        }
        #[cfg(feature = "fleet-report")]
        if request.starts_with("POST ") {
            pages.waits = pages.receiver;
            if let Some((manager, task)) = pages.terminate.take() {
                let signal = task::signal::Signal::Termination;
                manager.send_signal(task, signal).unwrap();
            }
            let (head, document) = request.split_once("\r\n\r\n").unwrap();
            let length = format!("\r\nContent-Length: {}", document.len());
            assert!(head.ends_with(&length), "{head}");
            let url = format!("https://{host}{path}");
            pages.documents.push((url, document.into()));
        }
        if path.strip_prefix('/') == Some(INDEX_PATH) {
            pages.index_requests += 1;
        }
        if path.ends_with(".xpk") {
            pages.archive_requests += 1;
            if let Some((manager, task)) = pages.terminate.take() {
                manager
                    .send_signal(task, task::signal::Signal::Termination)
                    .unwrap();
            }
        }
        pages.head = Some(match pages.files.get(&format!("https://{host}{path}")) {
            Some(body) => {
                pages.body.extend_from_slice(body);
                b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n"
            }
            None => b"HTTP/1.1 404 Not Found\r\n\r\n",
        });
        if let Some((redirected, head)) = pages.redirected
            && redirected == path
        {
            pages.body.clear();
            pages.head = Some(head);
        }
        pages.offset = 0;
        Poll::Ready(Ok(buffer.len()))
    }
}

const REGISTRY: &str = "https://registry.example";
const WITHDRAWAL_REASON: &str = "unsafe parser";

/// The entry that pins the archive and the developer key.
fn registry_entry(fixture: &Fixture<'_>, archive: &[u8]) -> RegistryEntry {
    RegistryEntry::from_manifest(
        &fixture.manifest(),
        PackageKey {
            generation: 1,
            public_key: xila_package_manifest::encode_public_key(&public_key(
                fixture.signer.unwrap_or(&signer(1)),
            )),
        },
        Archive {
            url: format!(
                "{REGISTRY}/archives/{}/{}.xpk",
                fixture.name, fixture.version
            ),
            sha256: describe("archive", archive).sha256,
            size: archive.len() as u64,
        },
    )
    .unwrap()
}

/// A signed registry that the installer reaches through `Client`.
struct Registry {
    pages: &'static Mutex<Pages>,
    url: &'static str,
    index_version: u64,
    index_expires: u64,
    root_version: u64,
    /// Seeds of the listed root keys. The device pins `signer(7)`.
    root_keys: Vec<u8>,
    /// Seed of the key that signs the root.
    root_signer: u8,
    repository_signer: u8,
    firmware_keys: Vec<NamedKey>,
    /// The name and version of each withdrawn entry.
    withdrawn: Vec<(&'static str, &'static str)>,
    withdrawal_reason: &'static str,
    /// The generation of each published developer key without a rotation.
    key_generation: u32,
    /// Each published root with its signature. `publish` serves them all.
    roots: BTreeMap<u64, (Vec<u8>, Vec<u8>)>,
}

impl Registry {
    /// Mount the client device and configure the repository `xila`.
    async fn mount(device: &Device) -> Self {
        let pages: &'static Mutex<Pages> = Box::leak(Box::default());
        Self::mount_client(device, pages).await;
        repository::ensure_directory(device.vfs, device.task, repository::REPOSITORIES)
            .await
            .unwrap();
        Self::configure(device, pages, "xila", REGISTRY).await
    }

    /// Mount only the client device.
    async fn mount_client(device: &Device, pages: &'static Mutex<Pages>) {
        let (vfs, task) = (device.vfs, device.task);
        vfs.create_directory(task, &"/devices/network").await.ok();
        // The node stays on a persistent disk after a restart.
        vfs.mount_character_device_over_node(
            task,
            Path::from_str("/devices/network/https_client"),
            Box::leak(Box::new(Client(pages))),
            Permissions::DEVICE_DEFAULT,
        )
        .await
        .unwrap();
    }

    /// Configure the repository `name`, served from `pages`.
    async fn configure(
        device: &Device,
        pages: &'static Mutex<Pages>,
        name: &str,
        url: &'static str,
    ) -> Self {
        let (vfs, task) = (device.vfs, device.task);
        let root = xila_package_manifest::encode_public_key(&public_key(&signer(7)));
        let seed = Repository::new(name, url, &root).unwrap();
        write(
            vfs,
            task,
            &format!("{}/{name}.json", repository::REPOSITORIES),
            xila_package_manifest::encode_repository(&seed)
                .unwrap()
                .as_bytes(),
        )
        .await;
        Self {
            pages,
            url,
            index_version: 0,
            index_expires: 4_000_000_000,
            root_version: 1,
            root_keys: alloc::vec![7],
            root_signer: 7,
            repository_signer: 9,
            firmware_keys: Vec::new(),
            withdrawn: Vec::new(),
            withdrawal_reason: WITHDRAWAL_REASON,
            key_generation: 1,
            roots: BTreeMap::new(),
        }
    }

    /// Replace `root.json` with a root of format 2, as the registry published
    /// it: no firmware keys, and the signature domain of that format.
    fn publish_format_2_root(&mut self) {
        let key = |seed| xila_package_manifest::encode_public_key(&public_key(&signer(seed)));
        let root = format!(
            r#"{{"$schema":"{ROOT_SCHEMA_URL}","format_version":2,"version":{},"root_keys":[{{"id":"root","public_key":"{}"}}],"root_policy":"ed25519","repository_keys":[{{"id":"repository","public_key":"{}"}}],"repository_policy":"ed25519","package_policy":"ed25519"}}"#,
            self.root_version,
            key(7),
            key(9),
        );
        let mut pages = self.pages.lock().unwrap();
        pages.files.insert(
            format!("{REGISTRY}/{ROOT_PATH}{SIGNATURE_SUFFIX}"),
            sign(&signer(7), b"XILA-REGISTRY-ROOT-V2\0", root.as_bytes()),
        );
        pages
            .files
            .insert(format!("{REGISTRY}/{ROOT_PATH}"), root.into_bytes());
    }

    /// Replace the registry content with a new index that lists `fixtures`
    /// and serves their entries and archives.
    fn publish(&mut self, fixtures: &[&Fixture<'_>]) {
        self.index_version += 1;
        let key =
            |signer: &SigningKey| xila_package_manifest::encode_public_key(&public_key(signer));
        let named = |id: &str, signer: &SigningKey| NamedKey {
            id: id.into(),
            public_key: key(signer),
        };
        let registry = self.url;
        let mut pages = self.pages.lock().unwrap();
        pages.files.retain(|url, _| !url.starts_with(registry));
        let mut put = |path: &str, bytes: &[u8], domain: &[u8], by: &SigningKey| {
            pages
                .files
                .insert(format!("{registry}/{path}"), bytes.to_vec());
            pages.files.insert(
                format!("{registry}/{path}{SIGNATURE_SUFFIX}"),
                sign(by, domain, bytes),
            );
        };
        let root = xila_package_manifest::encode_root(&Root {
            schema: Some(ROOT_SCHEMA_URL.into()),
            format_version: TRUST_FORMAT_VERSION,
            version: self.root_version,
            root_keys: self
                .root_keys
                .iter()
                .map(|seed| named(&format!("root-{seed}"), &signer(*seed)))
                .collect(),
            root_policy: SuitePolicy::Ed25519,
            repository_keys: alloc::vec![named("repository", &signer(self.repository_signer))],
            repository_policy: SuitePolicy::Ed25519,
            package_policy: SuitePolicy::Ed25519,
            firmware_keys: self.firmware_keys.clone(),
        })
        .unwrap();
        let root_signer = signer(self.root_signer);
        put(ROOT_PATH, root.as_bytes(), ROOT_DOMAIN, &root_signer);
        let signature = sign(&root_signer, ROOT_DOMAIN, root.as_bytes());
        self.roots
            .insert(self.root_version, (root.into_bytes(), signature));

        let mut files = Vec::new();
        let mut archives = Vec::new();
        for fixture in fixtures {
            let archive = fixture.archive();
            let mut entry = registry_entry(fixture, &archive);
            entry.package_key.generation = self.key_generation;
            if let Some(previous) = fixture.previous {
                entry.package_key.generation = 2;
                let path = xila_package_manager::trust::rotation_path(fixture.name, 2);
                let record = xila_package_manifest::encode_rotation(&Rotation {
                    schema: Some(ROTATION_SCHEMA_URL.into()),
                    format_version: ROTATION_FORMAT_VERSION,
                    name: fixture.name.into(),
                    generation: 2,
                    previous_key: key(previous),
                    new_key: entry.package_key.public_key.clone(),
                })
                .unwrap();
                put(&path, record.as_bytes(), ROTATION_DOMAIN, previous);
                let listed = describe(&path, record.as_bytes());
                files.push(IndexFile {
                    path,
                    sha256: listed.sha256,
                    size: listed.size,
                    withdrawn: None,
                });
            }
            let url = entry.archive.url.clone();
            let bytes = xila_package_manifest::encode_registry_entry(&entry).unwrap();
            let path = xila_package_manager::trust::entry_path(fixture.name, fixture.version);
            put(
                &path,
                bytes.as_bytes(),
                ENTRY_DOMAIN,
                &signer(self.repository_signer),
            );
            let listed = describe(&path, bytes.as_bytes());
            files.push(IndexFile {
                path,
                sha256: listed.sha256,
                size: listed.size,
                withdrawn: self
                    .withdrawn
                    .contains(&(fixture.name, fixture.version))
                    .then(|| self.withdrawal_reason.into()),
            });
            archives.push((url, archive));
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let index = xila_package_manifest::encode_index(&Index {
            schema: Some(INDEX_SCHEMA_URL.into()),
            format_version: INDEX_FORMAT_VERSION,
            version: self.index_version,
            expires: self.index_expires,
            files,
        })
        .unwrap();
        put(
            INDEX_PATH,
            index.as_bytes(),
            INDEX_DOMAIN,
            &signer(self.repository_signer),
        );
        for (version, (root, signature)) in &self.roots {
            let url = format!("{registry}/{}", root_version_path(*version));
            pages
                .files
                .insert(format!("{url}{SIGNATURE_SUFFIX}"), signature.clone());
            pages.files.insert(url, root.clone());
        }
        pages.files.extend(archives);
    }
}

/// The package would install and not work, with or without a network right.
#[cfg(not(feature = "package-services"))]
#[task::test]
async fn a_package_with_services_is_refused() {
    let device = Device::new().await;
    for capabilities in [&[][..], &["network.connect"]] {
        let archive = Fixture {
            services: &[("services/sensor.json", r#"{"executable":"/a"}"#)],
            capabilities,
            ..Fixture::native("1.0.0", &signer(1))
        }
        .archive();
        write(device.vfs, device.task, "/temporary/a.xpk", &archive).await;
        let words = ["install", "/temporary/a.xpk", "--public-key", KEY_PATH];
        let (succeeded, _, errors) = output(&device, &words).await;
        assert!(!succeeded);
        assert!(errors.contains("it has services"), "{errors}");
        assert!(device.is_clean().await);
    }
}

#[cfg(feature = "code-store")]
mod code_store;
mod downgrade;
mod exit_statuses;
#[cfg(feature = "fleet")]
mod fleet;
mod network_time;
mod python;
mod recovery;
mod registry_files;
#[cfg(feature = "package-rollback")]
mod rollback;
#[cfg(feature = "package-services")]
mod services;
mod unreadable_records;
#[cfg(feature = "package-updates")]
mod updates;
mod withdrawn;

/// The activation fails once, then the recovery of the installer completes it.
#[task::test]
async fn an_upgrade_that_a_recovery_completes_succeeds() {
    let mut device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    registry.publish(&[&Fixture::native("1.0.0", &developer)]);
    package(&mut device.standard, &["install", NAME])
        .await
        .unwrap();
    registry.publish(&[&Fixture::native("1.1.0", &developer)]);
    transaction::FAILED_ORIGIN_WRITES.store(1, Ordering::Release);
    package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap();
    let origin = repository::origin(device.vfs, device.task, NAME).await;
    assert_eq!(origin.unwrap().unwrap().version, "1.1.0");
    assert_eq!(device.installed_version().await.as_deref(), Some("1.1.0"));
}

/// The registry trust chain treats native and WebAssembly entries alike: the
/// installer selects the newest entry that fits the device.
#[task::test]
async fn installing_from_a_repository_selects_the_newest_entry_that_fits_the_device() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    let mut foreign = Fixture::native("3.0.0", &developer);
    foreign.target = "xtensa-esp32-none-elf";
    registry.publish(&[
        &Fixture::webassembly("1.1.0", &developer),
        &Fixture::native("2.0.0", &developer),
        &foreign,
    ]);

    // The entry for another target is skipped, the native one is installed.
    package(&mut device.standard, &["install", NAME])
        .await
        .unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
    assert_eq!(device.mode("executables/hello").await, PROGRAM_MODE);
    let origin = repository::origin(device.vfs, device.task, NAME)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin.repository.as_deref(), Some("xila"));
    assert!(origin.package_key.is_some());

    // A version that does not fit is not installable.
    package(&mut device.standard, &["remove", NAME])
        .await
        .unwrap();
    let error = package(&mut device.standard, &["install", &format!("{NAME}@3.0.0")])
        .await
        .unwrap_err();
    assert!(error.contains("not found for wasm32-wasip1"), "{error}");
    assert_eq!(device.installed_version().await, None);

    let error = package(&mut device.standard, &["install", &format!("{NAME}@4.0.0")])
        .await
        .unwrap_err();
    assert!(error.contains("not found for wasm32-wasip1"), "{error}");
    assert!(device.is_clean().await);
}

#[task::test]
async fn a_repository_with_a_format_2_root_is_refused_with_its_format() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&Fixture::native("1.0.0", &developer)]);
    // A root of format 3 is accepted on first use.
    let add = ["repository", "add", "other", REGISTRY, "--yes"];
    package(&mut device.standard, &add).await.unwrap();
    package(&mut device.standard, &["repository", "remove", "other"])
        .await
        .unwrap();
    registry.publish_format_2_root();
    let refused = "root.json not supported: it has format 2, but this system reads only format 3; \
                   the repository or the system needs an update";

    // The configured root key.
    let error = package(&mut device.standard, &["install", NAME])
        .await
        .unwrap_err();
    assert_eq!(error, format!("xila: {refused}"));
    assert_eq!(device.installed_version().await, None);
    assert!(device.is_clean().await);

    // A new repository, whose root key is not known yet.
    let error = package(&mut device.standard, &add).await.unwrap_err();
    assert_eq!(error, format!("other: {refused}"));
    let repositories = repository::list(device.vfs, device.task).await.unwrap();
    assert_eq!(repositories.len(), 1);
    assert_eq!(repositories[0].root_version, 0);
}

/// The format change of `root.json` also raises its version. A device that
/// accepted version 2 takes version 3 from the same root key, and no longer
/// takes an older one.
#[task::test]
async fn a_device_that_accepted_root_version_2_accepts_version_3() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    registry.root_version = 2;
    registry.publish(&[&Fixture::native("1.0.0", &developer)]);
    package(&mut device.standard, &["install", NAME])
        .await
        .unwrap();

    registry.root_version = 3;
    registry.firmware_keys = alloc::vec![NamedKey {
        id: "firmware".into(),
        public_key: xila_package_manifest::encode_public_key(&public_key(&signer(11))),
    }];
    registry.publish(&[&Fixture::native("2.0.0", &developer)]);
    package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
    let repositories = repository::list(device.vfs, device.task).await.unwrap();
    assert_eq!(repositories[0].root_version, 3);

    registry.root_version = 2;
    registry.publish(&[&Fixture::native("3.0.0", &developer)]);
    let error = package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap_err();
    assert_eq!(
        error,
        "xila: root.json rejected: metadata version is older than an accepted one"
    );
    assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
}

/// Give the registry the root key `signer(12)` with two versions: `signer(7)`
/// signs the first one, and the second one no longer lists it.
fn replace_the_root_key(registry: &mut Registry, fixture: &Fixture<'_>) {
    registry.root_version += 1;
    registry.root_keys = alloc::vec![7, 12];
    registry.publish(&[fixture]);
    registry.root_version += 1;
    registry.root_keys = alloc::vec![12];
    registry.root_signer = 12;
    registry.publish(&[fixture]);
}

#[task::test]
async fn a_device_follows_a_new_root_key_and_drops_the_old_one() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&Fixture::native("1.0.0", &developer)]);
    package(&mut device.standard, &["install", NAME])
        .await
        .unwrap();

    // The device did not see version 2, and cannot go on without it.
    let release = Fixture::native("2.0.0", &developer);
    replace_the_root_key(&mut registry, &release);
    let missing = format!("{REGISTRY}/roots/2.json");
    let page = registry.pages.lock().unwrap().files.remove(&missing);
    package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap_err();
    let repositories = repository::list(device.vfs, device.task).await.unwrap();
    assert_eq!(repositories[0].root_version, 1);
    registry
        .pages
        .lock()
        .unwrap()
        .files
        .insert(missing, page.unwrap());
    package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
    let repositories = repository::list(device.vfs, device.task).await.unwrap();
    assert_eq!(repositories[0].root_version, 3);
    assert_eq!(
        repositories[0].root_key_bytes().unwrap(),
        public_key(&signer(12))
    );

    // The next synchronization accepts the same root with the saved key.
    let release = Fixture::native("3.0.0", &developer);
    registry.publish(&[&release]);
    package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap();

    // The removed key signs nothing more.
    registry.root_version = 4;
    registry.root_keys = alloc::vec![7];
    registry.root_signer = 7;
    registry.publish(&[&Fixture::native("4.0.0", &developer)]);
    let error = package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap_err();
    assert!(error.starts_with("xila: root.json rejected"), "{error}");
    assert_eq!(device.installed_version().await.as_deref(), Some("3.0.0"));
}

/// A new device has the pin of its firmware, which can be older than the
/// registry. Its seed names the root version of the pin.
#[task::test]
async fn a_seeded_device_follows_the_root_versions_from_its_pin() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    let release = Fixture::native("1.0.0", &developer);
    registry.publish(&[&release]);
    replace_the_root_key(&mut registry, &release);
    let install = ["install", NAME];
    let error = package(&mut device.standard, &install).await.unwrap_err();
    assert!(error.starts_with("xila: root.json rejected"), "{error}");

    let mut seed = repository::list(device.vfs, device.task)
        .await
        .unwrap()
        .remove(0);
    seed.root_version = 1;
    write(
        device.vfs,
        device.task,
        &format!("{}/xila.json", repository::REPOSITORIES),
        xila_package_manifest::encode_repository(&seed)
            .unwrap()
            .as_bytes(),
    )
    .await;
    package(&mut device.standard, &install).await.unwrap();
    let repositories = repository::list(device.vfs, device.task).await.unwrap();
    assert_eq!(repositories[0].root_version, 3);
}

/// The holder of a stolen repository key can sign an index with the highest
/// version. The index of the new key must not look older.
#[task::test]
async fn a_new_repository_key_starts_a_new_index_sequence() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    // An index must expire after its version, so this is the highest version.
    registry.index_expires = u64::MAX;
    registry.index_version = u64::MAX - 2;
    registry.publish(&[&Fixture::native("1.0.0", &developer)]);
    package(&mut device.standard, &["install", NAME])
        .await
        .unwrap();

    registry.root_version = 2;
    registry.repository_signer = 10;
    registry.index_version = 4;
    registry.publish(&[&Fixture::native("2.0.0", &developer)]);
    package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap();
    let repositories = repository::list(device.vfs, device.task).await.unwrap();
    assert_eq!(repositories[0].index_version, 5);

    // The same key does not start again.
    registry.root_version = 3;
    registry.index_version = 3;
    registry.publish(&[&Fixture::native("3.0.0", &developer)]);
    let error = package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap_err();
    assert_eq!(
        error,
        "xila: index.json rejected: metadata version is older than an accepted one"
    );
}

#[task::test]
async fn a_state_of_an_older_system_is_refused_and_can_be_removed() {
    let mut device = Device::new().await;
    let registry = Registry::mount(&device).await;
    let mut accepted = Repository::new(
        "xila",
        registry.url,
        &xila_package_manifest::encode_public_key(&public_key(&signer(7))),
    )
    .unwrap();
    accepted.root_version = 2;
    accepted.index_version = 1;
    let state = format!(
        r#"{{"repository":{},"minimum_root_policy":"ed25519","minimum_repository_policy":"ed25519","minimum_package_policy":"ed25519"}}"#,
        xila_package_manifest::encode_repository(&accepted).unwrap()
    );
    let path = format!("{}/xila.json", repository::REPOSITORIES);
    write(device.vfs, device.task, &path, state.as_bytes()).await;

    let error = package(&mut device.standard, &["install", NAME])
        .await
        .unwrap_err();
    assert!(
        error.contains("run `package repository remove xila`"),
        "{error}"
    );
    let error = package(
        &mut device.standard,
        &["repository", "remove", "../repositories/xila"],
    )
    .await
    .unwrap_err();
    assert!(error.contains("unknown repository"), "{error}");
    package(&mut device.standard, &["repository", "remove", "xila"])
        .await
        .unwrap();
    let repositories = repository::list(device.vfs, device.task).await.unwrap();
    assert!(repositories.is_empty());
}

/// The signature is read within the limit of the trusted keys, so a server
/// cannot use the memory of the device with a long one.
#[task::test]
async fn an_oversized_signature_is_refused() {
    let mut device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&Fixture::native("1.0.0", &signer(1))]);
    let url = format!("{REGISTRY}/{INDEX_PATH}{SIGNATURE_SUFFIX}");
    registry
        .pages
        .lock()
        .unwrap()
        .files
        .get_mut(&url)
        .unwrap()
        .push(0);
    let error = package(&mut device.standard, &["install", NAME])
        .await
        .unwrap_err();
    assert!(
        error.contains("index.json not supported: response larger than 65 bytes"),
        "{error}"
    );
    assert_eq!(device.installed_version().await, None);
}

/// Without the feature `slh-dsa-sha2-128s`, a hybrid pin can verify nothing.
#[cfg(not(feature = "slh-dsa-sha2-128s"))]
#[task::test]
async fn a_hybrid_root_key_is_refused_before_the_download() {
    let mut device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&Fixture::native("1.0.0", &signer(1))]);
    // The suite byte, then the Ed25519 key and the SLH-DSA key.
    let mut bytes = [1; 65];
    bytes[0] = Suite::Ed25519SlhDsaSha2_128s as u8;
    bytes[1..33].copy_from_slice(signer(7).verifying_key().as_bytes());
    let key =
        xila_package_manifest::encode_public_key(&SuitePublicKey::from_bytes(&bytes).unwrap());
    let refusal = "root key not supported: this system cannot verify its signature suite";

    let command = ["repository", "add", "other", REGISTRY, "--root-key", &key];
    let error = package(&mut device.standard, &command).await.unwrap_err();
    assert_eq!(error, format!("other: {refusal}"));

    // The same for the pin of a system image.
    let seed = Repository::new("xila", REGISTRY, &key).unwrap();
    write(
        device.vfs,
        device.task,
        &format!("{}/xila.json", repository::REPOSITORIES),
        xila_package_manifest::encode_repository(&seed)
            .unwrap()
            .as_bytes(),
    )
    .await;
    let error = package(&mut device.standard, &["install", NAME])
        .await
        .unwrap_err();
    assert_eq!(error, format!("xila: {refusal}"));
    assert_eq!(registry.pages.lock().unwrap().requests, 0);
}

/// An old signed index has a valid signature and can have the version that the
/// device already accepted. Only its expiry shows that it is out of date.
#[task::test]
async fn an_expired_index_is_refused() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    let release = Fixture::native("1.0.0", &developer);
    // 14 November 2023, before the date of the test host.
    registry.index_expires = 1_700_000_000;
    registry.publish(&[&release]);

    let error = package(&mut device.standard, &["install", NAME])
        .await
        .unwrap_err();
    assert_eq!(
        error,
        "xila: index.json rejected: registry index has expired; \
         compare the clock of this device with `date`"
    );
    assert_eq!(device.installed_version().await, None);
    let repositories = repository::list(device.vfs, device.task).await.unwrap();
    assert_eq!(repositories[0].index_version, 0);

    registry.index_expires = 4_000_000_000;
    registry.publish(&[&release]);
    // Without a time, the installer cannot know that the index is current.
    device.standard.context.time_manager.invalidate();
    let error = package(&mut device.standard, &["install", NAME])
        .await
        .unwrap_err();
    assert!(error.contains("cannot check the expiry"), "{error}");
    assert_eq!(device.installed_version().await, None);
}

/// The root comes before the index, and it is saved when the index is refused.
/// So a server with an old index cannot keep a removed root key in use.
#[task::test]
async fn an_expired_index_does_not_stop_a_new_root_key() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&Fixture::native("1.0.0", &developer)]);
    package(&mut device.standard, &["install", NAME])
        .await
        .unwrap();
    let upgrade = ["upgrade", NAME];

    let release = Fixture::native("2.0.0", &developer);
    registry.index_expires = 1_700_000_000;
    replace_the_root_key(&mut registry, &release);
    let error = package(&mut device.standard, &upgrade).await.unwrap_err();
    assert!(error.contains("registry index has expired"), "{error}");
    let saved = repository::list(device.vfs, device.task).await.unwrap();
    assert_eq!(saved[0].root_version, 3);
    assert_eq!(saved[0].root_key_bytes().unwrap(), public_key(&signer(12)));
    assert_eq!(saved[0].index_version, 1);

    // The signature is checked before the expiry: without it, the date of the
    // index means nothing.
    let signature = format!("{REGISTRY}/{INDEX_PATH}{SIGNATURE_SUFFIX}");
    let index = registry.pages.lock().unwrap().files[&format!("{REGISTRY}/{INDEX_PATH}")].clone();
    let forged = sign(&signer(11), INDEX_DOMAIN, &index);
    registry
        .pages
        .lock()
        .unwrap()
        .files
        .insert(signature, forged);
    let error = package(&mut device.standard, &upgrade).await.unwrap_err();
    assert_eq!(
        error,
        "xila: index.json rejected: signature not made by a trusted key"
    );

    // The saved key authenticates the root without the versions before it.
    registry.index_expires = 4_000_000_000;
    registry.publish(&[&release]);
    registry
        .pages
        .lock()
        .unwrap()
        .files
        .retain(|url, _| !url.contains("/roots/"));
    package(&mut device.standard, &upgrade).await.unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
}

#[task::test]
async fn a_check_writes_the_repository_state_only_when_it_changes() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    let release = Fixture::native("1.0.0", &developer);
    registry.publish(&[&release]);
    let (vfs, task) = (device.vfs, device.task);
    let path = format!("{}/xila.json", repository::REPOSITORIES);
    // A lookup of a package that is not listed checks the repository.
    let check = ["install", "example.xila.absent"];
    // The first check accepts the root and the index of the seeded repository.
    package(&mut device.standard, &check).await.unwrap_err();
    let mut marked = Vec::new();
    File::read_from_path(vfs, task, Path::from_str(&path), &mut marked)
        .await
        .unwrap();
    // The parser accepts this space. A write of the state removes it.
    marked.push(b' ');
    write(vfs, task, &path, &marked).await;

    package(&mut device.standard, &check).await.unwrap_err();
    let mut saved = Vec::new();
    File::read_from_path(vfs, task, Path::from_str(&path), &mut saved)
        .await
        .unwrap();
    assert_eq!(saved, marked);

    registry.publish(&[&release]);
    package(&mut device.standard, &check).await.unwrap_err();
    let repositories = repository::list(vfs, task).await.unwrap();
    assert_eq!(repositories[0].index_version, 2);
    saved.clear();
    File::read_from_path(vfs, task, Path::from_str(&path), &mut saved)
        .await
        .unwrap();
    assert_ne!(saved.last(), Some(&b' '));
}

#[task::test]
async fn upgrading_from_a_repository_moves_between_webassembly_and_native() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    let first = Fixture::webassembly("1.0.0", &developer);
    registry.publish(&[&first]);
    package(&mut device.standard, &["install", NAME])
        .await
        .unwrap();
    assert_eq!(device.mode("executables/hello.wasm").await, DATA_MODE);

    let native = Fixture::native("2.0.0", &developer);
    registry.publish(&[&first, &native]);
    package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
    assert_eq!(device.mode("executables/hello").await, PROGRAM_MODE);
    assert!(!device.exists("executables/hello.wasm").await);

    let last = Fixture::webassembly("3.0.0", &developer);
    registry.publish(&[&first, &native, &last]);
    package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("3.0.0"));
    assert_eq!(device.mode("executables/hello.wasm").await, DATA_MODE);
    assert!(!device.exists("executables/hello").await);

    // The registry also vouches for a native archive that the user downloaded.
    package(&mut device.standard, &["remove", NAME])
        .await
        .unwrap();
    let path = format!("/temporary/{NAME}.xpk");
    write(device.vfs, device.task, &path, &native.archive()).await;
    package(&mut device.standard, &["install", &path])
        .await
        .unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
    assert_eq!(device.mode("executables/hello").await, PROGRAM_MODE);

    // `package info` lists the native entry.
    let offers = repository::available(
        device.standard.context,
        device.task,
        NAME,
        Some("2.0.0"),
        None,
    )
    .await
    .unwrap();
    let entry = offers[0].entry.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(
        (entry.version.as_str(), entry.target.as_str()),
        ("2.0.0", RUNNING_TARGET)
    );
}

#[task::test]
async fn a_repository_refuses_a_native_archive_that_it_does_not_pin() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    let published = Fixture::native("2.0.0", &developer);
    registry.publish(&[&published]);

    // Same name, version and archive size. The entry pins a different SHA-256.
    let mut other = Fixture::native("2.0.0", &developer);
    other.program_bytes = b"\x7fELF another program";
    let path = format!("/temporary/{NAME}.xpk");
    let other_archive = other.archive();
    let mut padded = published.archive();
    assert_eq!(other_archive.len(), padded.len());
    padded.extend_from_slice(&[0; tar_no_std::BLOCKSIZE]);

    // The TAR reader accepts extra zero padding. The registry still pins its size.
    for archive in [&other_archive, &padded] {
        write(device.vfs, device.task, &path, archive).await;
        let error = package(&mut device.standard, &["install", &path])
            .await
            .unwrap_err();
        assert!(error.contains("its size or SHA-256 differs"), "{error}");
        assert_eq!(device.installed_version().await, None);
        assert!(device.is_clean().await);
    }
}

#[task::test]
async fn a_repository_does_not_install_a_local_archive_of_an_unlisted_version() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&Fixture::native("2.0.0", &developer)]);

    let path = format!("/temporary/{NAME}.xpk");
    let unlisted = Fixture::native("4.0.0", &developer).archive();
    write(device.vfs, device.task, &path, &unlisted).await;
    let error = package(&mut device.standard, &["install", &path])
        .await
        .unwrap_err();
    assert!(
        error.contains(&format!("{NAME} 4.0.0 not found")),
        "{error}"
    );
    assert!(error.contains("in the configured repositories"), "{error}");
    assert_eq!(device.installed_version().await, None);
    assert!(device.is_clean().await);
    let origin = repository::origin(device.vfs, device.task, NAME).await;
    assert!(origin.unwrap().is_none());
}

#[task::test]
async fn a_repository_refuses_a_download_that_differs_from_its_entry() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&Fixture::native("2.0.0", &developer)]);

    // The server sends another signed archive of the same size.
    let mut other = Fixture::native("2.0.0", &developer);
    other.program_bytes = b"\x7fELF another program";
    let url = format!("{REGISTRY}/archives/{NAME}/2.0.0.xpk");
    *registry.pages.lock().unwrap().files.get_mut(&url).unwrap() = other.archive();

    let error = package(&mut device.standard, &["install", NAME])
        .await
        .unwrap_err();
    assert!(error.contains("its size or SHA-256 differs"), "{error}");
    assert_eq!(device.installed_version().await, None);
    assert!(device.is_clean().await, "no download file remains");
}

/// Change the modification time in the TAR header of `name` and update the
/// header checksum. No file content changes.
fn touch_header(archive: &[u8], name: &str) -> Vec<u8> {
    let mut archive = archive.to_vec();
    let header = archive
        .as_chunks_mut::<{ tar_no_std::BLOCKSIZE }>()
        .0
        .iter_mut()
        .find(|block| block.starts_with(name.as_bytes()) && block[name.len()] == 0)
        .unwrap();
    // The last octal digit of the time, before its terminator.
    header[146] ^= 1;
    header[148..156].fill(b' ');
    let checksum: u32 = header.iter().map(|&byte| u32::from(byte)).sum();
    header[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
    archive
}

/// A registry source checks the file that extraction reads. This holds for a
/// downloaded file, also when it changes after the download verified it.
#[task::test]
async fn a_registry_source_checks_the_archive_that_it_extracts() {
    let device = Device::new().await;
    let developer = signer(1);
    let published = Fixture::native("2.0.0", &developer);
    let archive = published.archive();
    let entry = registry_entry(&published, &archive);
    let mut other = Fixture::native("2.0.0", &developer);
    other.program_bytes = b"\x7fELF another program";
    let path = format!("/temporary/{NAME}.xpk");
    let mut session = transaction::begin(device.vfs, device.task).await.unwrap();
    // The same manifest, signature and payloads, at the same size.
    let touched = touch_header(&archive, "executables/hello");

    for (bytes, accepted) in [(other.archive(), false), (touched, false), (archive, true)] {
        write(device.vfs, device.task, &path, &bytes).await;
        let source = install::Source::Registry {
            repository: "xila",
            entry: &entry,
        };
        let installed = install::install_verified(
            &mut session,
            device.vfs,
            device.task,
            &path,
            source,
            Mode::Install,
            &[],
        )
        .await;
        match installed {
            Ok(_) => assert!(accepted),
            Err(error) => {
                assert!(!accepted, "{error}");
                assert!(error.contains("its size or SHA-256 differs"), "{error}");
                assert!(device.is_clean().await);
            }
        }
    }
    let origin = repository::origin(device.vfs, device.task, NAME)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin.archive_sha256, entry.archive.sha256);
    assert_eq!(origin.package_key, Some(entry.package_key));
    assert_eq!(origin.repository.as_deref(), Some("xila"));
}

#[task::test]
async fn a_developer_key_install_records_the_digest_of_the_archive() {
    let mut device = Device::new().await;
    let archive = Fixture::native("1.0.0", &signer(1)).archive();
    device.install("install", &archive, KEY_PATH).await.unwrap();

    let origin = repository::origin(device.vfs, device.task, NAME)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin.archive_sha256, describe("archive", &archive).sha256);
    assert_eq!(origin.package_key, Some(pin(1, &signer(1))));
    assert_eq!(origin.repository, None);
}

fn pin(generation: u32, developer: &SigningKey) -> PackageKey {
    PackageKey::new(generation, &public_key(developer)).unwrap()
}

/// Write the rotation record of `NAME` from `previous` to `next`, signed by
/// `by`, and its signature.
async fn write_rotation(
    device: &Device,
    path: &str,
    generation: u32,
    [previous, next, by]: [&SigningKey; 3],
) {
    let record = xila_package_manifest::encode_rotation(&Rotation {
        schema: Some(ROTATION_SCHEMA_URL.into()),
        format_version: ROTATION_FORMAT_VERSION,
        name: NAME.into(),
        generation,
        previous_key: pin(1, previous).public_key,
        new_key: pin(1, next).public_key,
    })
    .unwrap();
    write(device.vfs, device.task, path, record.as_bytes()).await;
    let signature = sign(by, ROTATION_DOMAIN, record.as_bytes());
    let path = format!("{path}{SIGNATURE_SUFFIX}");
    write(device.vfs, device.task, &path, &signature).await;
}

#[cfg(feature = "discard-developer-key")]
#[task::test]
async fn a_developer_key_is_discarded_only_for_the_named_package() {
    let mut device = Device::new().await;
    let (first, second) = (signer(1), signer(2));
    device
        .install(
            "install",
            &Fixture::webassembly("1.0.0", &first).archive(),
            KEY_PATH,
        )
        .await
        .unwrap();
    let path = format!("/temporary/{NAME}.xpk");
    let other = Fixture::webassembly("2.0.0", &second).archive();
    write(device.vfs, device.task, &path, &other).await;
    let upgrade = [
        "upgrade",
        &path,
        "--allow-untrusted",
        "--discard-developer-key",
    ];

    let (succeeded, _, errors) =
        output(&device, &[&upgrade[..], &["example.xila.other"]].concat()).await;
    assert!(!succeeded);
    assert!(errors.contains("names another package"), "{errors}");
    let origin = repository::origin(device.vfs, device.task, NAME)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin.package_key, Some(pin(1, &first)));

    let (succeeded, text, errors) = output(&device, &[&upgrade[..], &[NAME]].concat()).await;
    assert!(succeeded, "{errors}");
    let old = xila_package_manager::trust::fingerprint(&public_key(&first));
    assert!(
        text.contains(&format!("Old key fingerprint: {old}")),
        "{text}"
    );
    assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
    let origin = repository::origin(device.vfs, device.task, NAME)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin.package_key, None);
}

#[task::test]
async fn a_developer_key_stays_pinned_across_local_upgrades() {
    let mut device = Device::new().await;
    let (first, second) = (signer(1), signer(2));
    let path = format!("/temporary/{NAME}.xpk");
    device
        .install(
            "install",
            &Fixture::webassembly("1.0.0", &first).archive(),
            KEY_PATH,
        )
        .await
        .unwrap();

    // Another developer key, or no key at all, does not replace the package.
    let other = Fixture::webassembly("2.0.0", &second).archive();
    let error = device
        .install("upgrade", &other, OTHER_KEY_PATH)
        .await
        .unwrap_err();
    assert!(error.contains("package key continuity failed"), "{error}");
    write(device.vfs, device.task, &path, &other).await;
    let error = package(
        &mut device.standard,
        &["upgrade", &path, "--allow-untrusted"],
    )
    .await
    .unwrap_err();
    assert!(error.contains("package key continuity failed"), "{error}");

    // A rotation record that the previous key did not sign authorizes nothing.
    let rotate = [
        "upgrade",
        &path,
        "--public-key",
        OTHER_KEY_PATH,
        "--rotation",
        "/temporary/2.json",
    ];
    write_rotation(&device, "/temporary/2.json", 2, [&first, &second, &second]).await;
    let error = package(&mut device.standard, &rotate).await.unwrap_err();
    assert!(error.contains("package key continuity failed"), "{error}");
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));

    write_rotation(&device, "/temporary/2.json", 2, [&first, &second, &first]).await;
    package(&mut device.standard, &rotate).await.unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
    let origin = repository::origin(device.vfs, device.task, NAME)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin.package_key, Some(pin(2, &second)));

    // The new pin needs no record again, and the old key is no longer enough.
    let newer = Fixture::webassembly("3.0.0", &second).archive();
    device
        .install("upgrade", &newer, OTHER_KEY_PATH)
        .await
        .unwrap();
    let error = device
        .install(
            "upgrade",
            &Fixture::webassembly("4.0.0", &first).archive(),
            KEY_PATH,
        )
        .await
        .unwrap_err();
    assert!(error.contains("package key continuity failed"), "{error}");
    assert_eq!(device.installed_version().await.as_deref(), Some("3.0.0"));
}

#[task::test]
async fn a_repository_archive_requires_a_package_signature() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    let unsigned = Fixture {
        signer: None,
        ..Fixture::native("1.0.0", &developer)
    };
    registry.publish(&[&unsigned]);

    let path = format!("/temporary/{NAME}.xpk");
    write(device.vfs, device.task, &path, &unsigned.archive()).await;
    let error = package(&mut device.standard, &["install", &path])
        .await
        .unwrap_err();
    assert!(error.contains("MissingSignature"), "{error}");
    assert_eq!(device.installed_version().await, None);
    assert!(device.is_clean().await);
}

#[task::test]
async fn a_package_changes_between_webassembly_and_native_on_upgrade() {
    let mut device = Device::new().await;
    let developer = signer(1);

    device
        .install(
            "install",
            &Fixture::webassembly("1.0.0", &developer).archive(),
            KEY_PATH,
        )
        .await
        .unwrap();
    assert_eq!(device.mode("executables/hello.wasm").await, DATA_MODE);

    // WebAssembly to native: the new program is executable, the module is gone.
    device
        .install(
            "upgrade",
            &Fixture::native("1.1.0", &developer).archive(),
            KEY_PATH,
        )
        .await
        .unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("1.1.0"));
    assert_eq!(device.mode("executables/hello").await, PROGRAM_MODE);
    assert!(!device.exists("executables/hello.wasm").await);

    // Native to WebAssembly: the module is not executable, the program is gone.
    device
        .install(
            "upgrade",
            &Fixture::webassembly("1.2.0", &developer).archive(),
            KEY_PATH,
        )
        .await
        .unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("1.2.0"));
    assert_eq!(device.mode("executables/hello.wasm").await, DATA_MODE);
    assert!(!device.exists("executables/hello").await);
}

#[task::test]
async fn a_repository_does_not_upgrade_a_package_installed_from_an_archive() {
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

    // A registry that offers a newer WebAssembly version does not change it.
    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&Fixture::webassembly("1.1.0", &developer)]);
    let error = package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap_err();
    assert!(error.contains("installed from a local archive"), "{error}");
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
    assert_eq!(device.mode("executables/hello").await, PROGRAM_MODE);
}

#[task::test]
async fn webassembly_packages_keep_working_and_stay_non_executable() {
    let mut device = Device::new().await;
    let developer = signer(1);
    device
        .install(
            "install",
            &Fixture::webassembly("1.0.0", &developer).archive(),
            KEY_PATH,
        )
        .await
        .unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
    assert_eq!(device.mode("executables/hello.wasm").await, DATA_MODE);
    assert_eq!(device.mode("shortcuts/main.json").await, DATA_MODE);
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

/// Peak heap of the installation of a signed native archive of 128 files from
/// a local path, which a signed test registry authenticates. The figures count
/// from the entry of the command to its return.
#[task::test]
#[ignore = "a measurement; run it alone with `mise run size:heap`"]
async fn measure_installation_heap() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    let fixture = Fixture {
        resources: 126,
        ..Fixture::native("1.0.0", &developer)
    };
    registry.publish(&[&fixture]);
    registry.pages.lock().unwrap().body.reserve(64 * 1024);
    let path = format!("/temporary/{NAME}.xpk");
    write(device.vfs, device.task, &path, &fixture.archive()).await;
    let arguments = [String::from("install"), path];

    let start = heap_probe::start();
    run(&mut device.standard, &arguments).await.unwrap();
    let peaks = heap_probe::peaks(start);

    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
    std::println!("Install peak: {} bytes", peaks.installation);
    std::println!("Activation peak: {} bytes", peaks.activation);
}

/// A record file of 1 MiB. It counts the bytes that a reader takes.
struct OversizedRecord(&'static AtomicUsize);

const OVERSIZED: usize = 1024 * 1024;

impl MountOperations for OversizedRecord {}
impl DirectCharacterDevice for OversizedRecord {}

impl DirectBaseOperations for OversizedRecord {
    fn read(
        &self,
        _: &mut Context<'_>,
        buffer: &mut [u8],
        _: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        let count = buffer.len().min(OVERSIZED - self.0.load(Ordering::Acquire));
        buffer[..count].fill(b' ');
        self.0.fetch_add(count, Ordering::AcqRel);
        Poll::Ready(Ok(count))
    }

    fn write(&self, _: &mut Context<'_>, _: &[u8], _: Size) -> Poll<xila::io_error::Result<usize>> {
        Poll::Ready(Err(xila::io_error::Kind::Unsupported))
    }
}

/// The installer stops at the size limit of a record, so a damaged record
/// file cannot use all the memory of the device.
#[task::test]
async fn an_oversized_record_is_refused_before_it_is_read_whole() {
    static TAKEN: AtomicUsize = AtomicUsize::new(0);
    const LIMIT: usize = xila_package_manifest::MAX_MANIFEST_BYTES;

    let mut device = Device::new().await;
    let _registry = Registry::mount(&device).await;
    let (vfs, task) = (device.vfs, device.task);
    let path = format!("{}/large.json", repository::REPOSITORIES);
    vfs.mount_character_device(task, Path::from_str(&path), OversizedRecord(&TAKEN))
        .await
        .unwrap();

    let error = package(
        &mut device.standard,
        &["install", NAME, "--repository", "large"],
    )
    .await
    .unwrap_err();
    assert_eq!(error, format!("{path} is larger than {LIMIT} bytes"));
    let taken = TAKEN.swap(0, Ordering::AcqRel);
    assert!(taken <= LIMIT + 256, "{taken} bytes were read");

    let mut storage = transaction::VirtualStorage::new(vfs, task);
    assert!(storage.read(&path, 1024).await.is_err());
    let taken = TAKEN.swap(0, Ordering::AcqRel);
    assert!(taken <= 1024 + 256, "{taken} bytes were read");

    // The command that repairs the device does not read the record.
    package(&mut device.standard, &["repository", "remove", "large"])
        .await
        .unwrap();
    assert_eq!(TAKEN.load(Ordering::Acquire), 0);

    // A record of exactly the limit is accepted, a missing one is not an error.
    let path = "/temporary/record";
    write(vfs, task, path, &[b' '; 300]).await;
    assert_eq!(storage.read(path, 300).await.unwrap().unwrap().len(), 300);
    assert!(storage.read(path, 299).await.is_err());
    assert_eq!(storage.read("/temporary/none", 300).await.unwrap(), None);
}

#[task::test]
async fn install_prints_the_command_for_each_program_of_a_package() {
    let device = Device::new().await;
    let developer = signer(1);
    let archive_path = format!("/temporary/{NAME}.xpk");

    let mut native = Fixture::native("1.0.0", &developer);
    native.second_program = Some(PROGRAM);
    write(device.vfs, device.task, &archive_path, &native.archive()).await;
    let (succeeded, text, errors) = output(
        &device,
        &["install", &archive_path, "--public-key", KEY_PATH],
    )
    .await;
    assert!(succeeded, "{errors}");
    assert!(errors.is_empty(), "{errors}");
    let lines: Vec<&str> = text.lines().collect();
    let installed = format!("Installed {NAME} 1.0.0. Verified.");
    let hello = format!("/applications/bundles/{NAME}/executables/hello");
    let world = format!("/applications/bundles/{NAME}/executables/world");
    let expected = [&installed, "Start it with:", &hello, &world];
    assert_eq!(lines, expected, "{text}");

    let wasm = Fixture::webassembly("1.1.0", &developer);
    write(device.vfs, device.task, &archive_path, &wasm.archive()).await;
    let (succeeded, text, errors) = output(
        &device,
        &["upgrade", &archive_path, "--public-key", KEY_PATH],
    )
    .await;
    assert!(succeeded, "{errors}");
    assert!(errors.is_empty(), "{errors}");
    // After an upgrade, the user knows the program.
    let upgraded = format!("Upgraded {NAME} from 1.0.0 to 1.1.0. Verified.\n");
    assert_eq!(text, upgraded);

    let (succeeded, _, errors) = output(&device, &["remove", NAME]).await;
    assert!(succeeded, "{errors}");
    let (succeeded, text, errors) = output(
        &device,
        &["install", &archive_path, "--public-key", KEY_PATH],
    )
    .await;
    assert!(succeeded, "{errors}");
    let command = format!(
        "{} /applications/bundles/{NAME}/executables/hello.wasm",
        crate::WEBASSEMBLY_RUNTIME
    );
    assert_eq!(text.lines().last(), Some(command.as_str()), "{text}");
}

#[task::test]
async fn prints_nothing_for_a_package_without_a_program() {
    const PATHS: [&str; 3] = ["/temporary/input", "/temporary/output", "/temporary/errors"];
    let device = Device::new().await;
    let developer = signer(1);

    for file in ["shortcuts/main.json", "executables/hello.wasm"] {
        let mut manifest = Fixture::native("1.0.0", &developer).manifest();
        manifest.files = alloc::vec![describe(file, b"data")];
        let encoded = xila_package_manifest::encode(&manifest)
            .unwrap()
            .into_bytes();
        let indexed = xila_package_manifest::IndexedManifest::decode(encoded).unwrap();

        let mut files = Vec::new();
        for path in PATHS {
            write(device.vfs, device.task, path, b"").await;
            let path = Path::from_str(path);
            let access = AccessFlags::READ_WRITE.into();
            files.push(
                File::open(device.vfs, device.task, path, access)
                    .await
                    .unwrap(),
            );
        }
        let [input, output, errors] = files.try_into().ok().unwrap();
        let mut standard = Standard::new(device.standard.context, input, output, errors);
        crate::write_manifest_programs(&mut standard, NAME, &indexed)
            .await
            .unwrap();
        standard.out().flush().await.unwrap();

        let mut bytes = Vec::new();
        File::read_from_path(
            device.vfs,
            device.task,
            Path::from_str(PATHS[1]),
            &mut bytes,
        )
        .await
        .unwrap();
        assert!(bytes.is_empty(), "{file}: {bytes:?}");
    }
}
