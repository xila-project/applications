#![cfg(target_os = "linux")]
//! Installs a signed Python package, and starts it from a normal account.
testing_support::instantiate_global_allocator!();

use ed25519_dalek::{Signer, SigningKey};
use executable::{Error, ExecutableContext, Launch, Standard, execute_with};
use file_system::{AccessFlags, CreateFlags, Flags, Path, Permissions};
use installer::PackageExecutable;
use manifest::{Manifest, ManifestFile, SuitePublicKey, XilaVersion};
use python_application::PythonApplicationExecutable;
use task::TaskIdentifier;
use users::{GroupIdentifier, UserIdentifier};
use verification::Sha256Verifier;
use virtual_file_system::{Directory, File};
use xila_package_writer::{SourceFile, write_package};

const PYTHON: &str = "/applications/executables/python";
const RUNNER: &str = "/applications/executables/python_application";
const INSTALLER: &str = "/applications/executables/package";
const ARCHIVE: &str = "/temporary/package.xpk";
const KEY: &str = "/temporary/package.pub";
const BUNDLE: &str = "/applications/bundles/example.xila.temperature";
const EXECUTABLES: &str = "/applications/bundles/example.xila.temperature/executables";
const PROGRAM: &str = "/applications/bundles/example.xila.temperature/executables/temperature.py";
const REFUSAL: &str = "python_application: not a Python program of an installed package\n";
const NORMAL: UserIdentifier = UserIdentifier::new(1500);

struct Fixture {
    context: &'static ExecutableContext,
    task: TaskIdentifier,
}

impl Fixture {
    async fn new() -> Self {
        let context = testing::initialize(false, false).await.context;
        let task = context.task_manager.get_current_task_identifier().await;
        let fixture = Self { context, task };
        fixture.set_user(UserIdentifier::ROOT);
        let files = context.virtual_file_system;
        python::mount(context, task, PYTHON, 128 * 1024)
            .await
            .unwrap();
        executable::mount_executables!(
            context,
            files,
            task,
            &[
                (RUNNER, PythonApplicationExecutable),
                (INSTALLER, PackageExecutable)
            ]
        )
        .await
        .unwrap();
        let group = GroupIdentifier::new(1500);
        let users = context.users_manager;
        users.add_group(group, "normal", &[]).unwrap();
        users
            .add_user(NORMAL, "normal", group, "/users/normal")
            .unwrap();
        fixture
    }

    fn set_user(&self, user: UserIdentifier) {
        self.context.task_manager.set_user(self.task, user).unwrap();
    }

    async fn write(&self, path: &str, bytes: &[u8]) {
        let files = self.context.virtual_file_system;
        File::write_to_path(files, self.task, path, bytes)
            .await
            .unwrap();
    }

    /// Start `program` as `user`. Give its status and the texts of its output and errors.
    async fn run(
        &self,
        user: UserIdentifier,
        program: &str,
        arguments: &[&str],
    ) -> Result<(usize, String, String), Error> {
        const STREAMS: [&str; 3] = ["/temporary/in", "/temporary/out", "/temporary/err"];
        let files = self.context.virtual_file_system;
        self.set_user(UserIdentifier::ROOT);
        let mut streams = Vec::new();
        for path in STREAMS {
            let create = Flags::new(AccessFlags::READ_WRITE, Some(CreateFlags::Create), None);
            self.write(path, b"").await;
            streams.push(File::open(files, self.task, path, create).await.unwrap());
        }
        let [input, output, error] = streams.try_into().ok().unwrap();
        self.set_user(user);
        let standard = Standard::new(self.context, input, output, error);
        let arguments = arguments.iter().map(|text| text.to_string()).collect();
        let launch = Launch::default();
        let program = execute_with(self.context, program, arguments, standard, None, launch).await;
        self.set_user(UserIdentifier::ROOT);
        let status = program?.join().await.unsigned_abs();
        let mut texts = Vec::new();
        for path in &STREAMS[1..] {
            let mut bytes = Vec::new();
            File::read_from_path(files, self.task, *path, &mut bytes)
                .await
                .unwrap();
            texts.push(String::from_utf8(bytes).unwrap());
        }
        let error = texts.pop().unwrap();
        Ok((status, texts.pop().unwrap(), error))
    }

    /// Install a signed package from a file, as root.
    async fn install(&self, name: &str, target: &str, sources: &[(&str, &[u8])]) {
        let signer = SigningKey::from_bytes(&[1; 32]);
        let key = SuitePublicKey::from_ed25519(signer.verifying_key().as_bytes());
        let sources: Vec<SourceFile<'_>> = sources
            .iter()
            .map(|&(path, bytes)| SourceFile { path, bytes })
            .collect();
        let manifest = Manifest {
            schema: Some(manifest::SCHEMA_URL.into()),
            format_version: manifest::FORMAT_VERSION,
            name: name.into(),
            version: "1.0.0".into(),
            target: target.into(),
            xila_version: XilaVersion::new(0, 1),
            capabilities: Vec::new(),
            files: sources.iter().map(describe).collect(),
            metadata: None,
        };
        let json = manifest::encode(&manifest).unwrap();
        let message = manifest::signed_message(manifest::SIGNED_DOMAIN, &key, json.as_bytes());
        let signature = [&[1][..], &signer.sign(&message.unwrap()).to_bytes()].concat();
        let mut archive = Vec::new();
        write_package(&mut archive, &manifest, &sources, Some(&signature)).unwrap();
        self.write(ARCHIVE, &archive).await;
        self.write(KEY, key.as_bytes()).await;
        let words = ["install", ARCHIVE, "--public-key", KEY];
        let root = UserIdentifier::ROOT;
        let (status, _, error) = self.run(root, INSTALLER, &words).await.unwrap();
        assert_eq!(status, 0, "{error}");
    }
}

fn describe(file: &SourceFile<'_>) -> ManifestFile {
    let mut hasher = Sha256Verifier::new();
    hasher.update(file.bytes).unwrap();
    let digest = hasher.finalize().unwrap();
    ManifestFile {
        path: file.path.into(),
        size: file.bytes.len() as u64,
        sha256: digest.iter().map(|byte| format!("{byte:02x}")).collect(),
    }
}

/// One test, because a process has one interpreter.
#[task::test]
async fn a_normal_account_starts_only_an_installed_program() {
    let fixture = Fixture::new().await;
    // `names` is in a directory that the program adds to the import path.
    let program = b"import sys\nsys.path.append('shared')\nfrom names import TITLE\nfrom units import describe\nprint(TITLE, describe(int(sys.argv[1])))\n";
    let library = b"from .temperature import convert\ndef describe(value):\n    return '%d C = %d F' % (value, convert(value))\n";
    let module = b"def convert(value):\n    return value * 9 // 5 + 32\n";
    fixture
        .install(
            "example.xila.temperature",
            "micropython",
            &[
                ("executables/temperature.py", program),
                ("executables/shared/names.py", b"TITLE = 'Temperature:'\n"),
                ("executables/units/__init__.py", library),
                ("executables/units/temperature.py", module),
            ],
        )
        .await;
    // Relative import paths resolve in the directory of the package.
    let (files, task) = (fixture.context.virtual_file_system, fixture.task);
    let tasks = fixture.context.task_manager;
    tasks
        .set_environment_variable(task, "Current_directory", "/temporary")
        .unwrap();
    let started = fixture.run(NORMAL, RUNNER, &[PROGRAM, "20"]).await;
    let text = "Temperature: 20 C = 68 F\n";
    assert_eq!(started.unwrap(), (0, text.into(), String::new()));

    // A program has the rights of its account for files, and `/devices` works.
    fixture.set_user(UserIdentifier::ROOT);
    fixture.write("/temporary/secret", b"secret").await;
    let mode = Permissions::from_octal(0o600).unwrap();
    files
        .set_permissions(task, "/temporary/secret", mode)
        .await
        .unwrap();
    let program = b"import os\nfrom units import data\nwith open('/temporary/record', 'w') as file:\n    file.write('20 C')\nwith open('/devices/random/source', 'rb') as source:\n    print(len(source.read(4)))\nprint(open('/temporary/record').read(), sorted(os.listdir('units')))\nfor path, mode in ('/temporary/secret', 'r'), ('recorder.py', 'a'), ('new', 'w'):\n    try:\n        open(path, mode)\n    except OSError as error:\n        print(error.args[0])\n";
    fixture
        .install(
            "example.xila.recorder",
            "micropython",
            &[
                ("executables/recorder.py", program),
                ("executables/units/data.py", b""),
            ],
        )
        .await;
    let recorder = "/applications/bundles/example.xila.recorder/executables/recorder.py";
    let started = fixture.run(NORMAL, RUNNER, &[recorder]).await;
    let text = "4\n20 C ['data.py']\n13\n13\n13\n";
    assert_eq!(started.unwrap(), (0, text.into(), String::new()));
    let record = files.get_statistics_for_task(task, &"/temporary/record");
    assert_eq!(record.await.unwrap().user, NORMAL);

    // `python` stays a program for administrators.
    let refused = fixture.run(NORMAL, PYTHON, &[PROGRAM, "20"]).await;
    assert!(matches!(refused, Err(Error::PermissionDenied)));

    // A WebAssembly package runs in a sandbox, so its Python file must not start.
    fixture
        .install(
            "example.xila.module",
            "wasm32-wasip1",
            &[
                ("executables/hidden.py", b"print(1)\n"),
                ("executables/module.wasm", b"\0asm"),
            ],
        )
        .await;
    // An account that owns a directory of the path could replace the program.
    for (package, owner, mode) in [
        ("example.xila.owned", NORMAL, 0o755),
        ("example.xila.shared", UserIdentifier::ROOT, 0o777),
        // A download or an installation that is not complete.
        (".staging-1", UserIdentifier::ROOT, 0o755),
    ] {
        let bundle = format!("/applications/bundles/{package}");
        let directory = format!("{bundle}/executables");
        let program = format!("{directory}/main.py");
        Directory::create(files, task, &bundle).await.unwrap();
        Directory::create(files, task, &directory).await.unwrap();
        fixture.write(&program, b"print(1)\n").await;
        for (path, mode) in [(&program, 0o555), (&directory, mode)] {
            let mode = Permissions::from_octal(mode).unwrap();
            files.set_permissions(task, path, mode).await.unwrap();
        }
        files
            .set_ownership(task, &directory, Some(owner), None)
            .await
            .unwrap();
    }
    fixture.write("/temporary/main.py", b"print(1)\n").await;
    // Symbolic links of root: to a program, to its directory and to its bundle.
    let linked = "/applications/bundles/example.xila.linked";
    Directory::create(files, task, linked).await.unwrap();
    for (target, link) in [
        (PROGRAM, "/temporary/link.py"),
        (EXECUTABLES, &format!("{linked}/executables")),
        (BUNDLE, "/applications/bundles/example.xila.whole"),
    ] {
        let (target, link) = (Path::from_str(target), Path::from_str(link));
        files.create_symlink(task, target, link).await.unwrap();
    }
    for arguments in [
        &[][..],
        &["/temporary/main.py"],
        &["/temporary/main.py", PROGRAM],
        &["/applications/bundles/example.xila.temperature/executables/units/__init__.py"],
        &["/applications/bundles/example.xila.temperature/executables/missing.py"],
        &["/applications/bundles/example.xila.temperature/../../../temporary/main.py"],
        &["/applications/bundles/example.xila.module/executables/hidden.py"],
        &["/applications/bundles/example.xila.module/executables/module.wasm"],
        &["/applications/bundles/example.xila.owned/executables/main.py"],
        &["/applications/bundles/example.xila.shared/executables/main.py"],
        &["/applications/bundles/.staging-1/executables/main.py"],
        &["/temporary/link.py"],
        &["/applications/bundles/example.xila.linked/executables/temperature.py"],
        &["/applications/bundles/example.xila.whole/executables/temperature.py"],
        // Other forms of the path of a program, and paths that are not a program.
        &[""],
        &["-c", "print(1)"],
        &["main.py"],
        &["./main.py"],
        &[&PROGRAM[1..]],
        &[&format!("/{PROGRAM}")],
        &[&format!("{PROGRAM}/")],
        &[&format!("{PROGRAM}\0")],
        &[&format!("{PROGRAM}\n")],
        &[&PROGRAM.to_uppercase()],
        &[&PROGRAM.replace("bundles/", "bundles//")],
        &[&PROGRAM.replace("executables/t", "executables/./t")],
        &[&PROGRAM.replace("executables/t", "executables/units/../t")],
        &[EXECUTABLES],
        &[&format!("{EXECUTABLES}/units")],
        &[&format!("{EXECUTABLES}/.py")],
    ] {
        let refused = fixture.run(NORMAL, RUNNER, arguments).await.unwrap();
        assert_eq!(refused, (1, String::new(), REFUSAL.into()), "{arguments:?}");
    }

    // The account cannot change the package.
    fixture.set_user(NORMAL);
    for path in [PROGRAM, &format!("{EXECUTABLES}/new.py")] {
        let written = File::write_to_path(files, task, path, b"print(1)\n").await;
        assert!(written.is_err(), "{path}");
    }
    let mode = Permissions::from_octal(0o777).unwrap();
    assert!(files.set_permissions(task, PROGRAM, mode).await.is_err());
    assert!(
        files
            .rename(task, &BUNDLE, &"/temporary/bundle")
            .await
            .is_err()
    );
}
