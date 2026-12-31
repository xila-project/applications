//! The function `open` and the functions of `os`.

use super::*;
use file_system::{Kind, Permissions};

/// `error(function, arguments...)` gives the number of the `OSError`.
const HELPER: &str = "
def error(function, *arguments):
    try:
        function(*arguments)
    except OSError as error:
        return error.args[0]
";

/// The name of a script, its text and its output. A script starts in the directory `/work`, which has
/// the file `lines` and the empty directory `empty`.
const SCRIPTS: &[(&str, &str, &str)] = &[
    (
        "write and read",
        r"
with open('new', 'w') as file:
    print(file.write('one\n'), file.write('two'), file.tell())
with open('/work/new') as file:
    print(file.read().split(), file.read(), error(file.write, 'x'))
with open('new', 'w') as file:
    print(error(file.read))
print(open('new').read())
",
        "4 3 7\n['one', 'two']  9\n9\n\n",
    ),
    (
        "append",
        r"
with open('lines', 'a') as file:
    print(file.tell(), file.write('four\n'))
with open('lines', 'a+') as file:
    file.seek(0)
    print(file.readline(), end='')
    file.write('five\n')
    print(file.tell())
print(open('lines').read().split())
",
        "14 5\none\n24\n['one', 'two', 'three', 'four', 'five']\n",
    ),
    (
        "a new file",
        "
with open('created', 'x') as file:
    file.write('first')
print(error(open, 'created', 'x'), open('created').read())
",
        "17 first\n",
    ),
    (
        "binary",
        r"
with open('data', 'wb+') as file:
    file.write(bytes(range(256)))
    file.seek(254)
    print(file.read(), file.read())
    print(file.seek(-2, 2), file.seek(1, 1), file.seek(0), error(file.seek, -1, 1))
    part = bytearray(3)
    print(file.readinto(part), part)
",
        "b'\\xfe\\xff' b''\n254 255 0 22\n3 bytearray(b'\\x00\\x01\\x02')\n",
    ),
    (
        "change a part",
        "
with open('lines', 'r+') as file:
    file.seek(4)
    file.write('TWO')
    file.flush()
    print(open('lines').read().split())
",
        "['one', 'TWO', 'three']\n",
    ),
    (
        "lines",
        "
with open('lines') as file:
    print(file.readline(), end='')
    for line in file:
        print(len(line), line, end='')
print(open('lines').readlines())
",
        "one\n4 two\n6 three\n['one\\n', 'two\\n', 'three\\n']\n",
    ),
    (
        "directories",
        "
os.mkdir('made')
open('made/file', 'w').close()
os.mkdir('made/inside')
print(sorted(os.listdir('made')), sorted(os.ilistdir('made')))
print(error(os.rmdir, 'made'), error(os.mkdir, 'made'))
os.rmdir('made/inside')
os.remove('made/file')
os.rmdir('made')
print('made' in os.listdir(), os.listdir('empty'), 'work' in os.listdir('/'))
",
        "['file', 'inside'] [('file', 32768, 0), ('inside', 16384, 0)]\n39 17\nFalse [] True\n",
    ),
    (
        "status",
        "
status = os.stat('lines')
print(status[0] == 0x8000, status[6], status[8] > 0)
print(os.stat('empty')[0] == 0x4000, os.stat('/')[0] == 0x4000)
",
        "True 14 True\nTrue True\n",
    ),
    (
        "rename",
        "
os.rename('lines', 'empty/moved')
with open('empty/moved') as file:
    print(error(os.stat, 'lines'), file.readline(), end='')
    print(error(os.rename, 'empty/moved', 'other'))
open('other', 'w').close()
os.rename('empty/moved', '/work/other')
print(os.stat('other')[6], os.listdir('empty'))
",
        "2 one\n16\n14 []\n",
    ),
    (
        "errors",
        "
print(error(open, 'missing'), error(open, 'missing/file', 'w'), error(open, 'lines/file'))
print(error(open, 'empty'), error(open, 'empty', 'w'), error(os.listdir, 'lines'))
print(error(os.remove, 'missing'), error(os.remove, 'empty'), error(os.rmdir, 'lines'))
print(error(os.rename, 'missing', 'new'), error(os.stat, 'missing'), error(os.listdir, 'missing'), error(os.rmdir, ''))
file = open('lines')
file.close()
file.close()
print(error(file.read), os.listdir('empty'))
",
        "2 2 20\n21 21 20\n2 21 20\n2 2 2 2\n9 []\n",
    ),
    (
        "too many open files",
        "
files = [open('lines') for _ in range(8)]
print(error(open, 'lines', 'w'), error(open, 'ninth', 'w'), error(os.listdir))
try:
    import module
except OSError as error:
    print(error.args[0])
files.pop().close()
import module
print(module.NAME, os.stat('lines')[6], 'ninth' in os.listdir())
",
        "24 24 24\n24\nmodule 14 False\n",
    ),
    (
        "an import while a file is open",
        "
with open('lines') as file:
    print(file.readline(), end='')
    import module
    print(module.NAME, file.readline(), end='')
",
        "one\nmodule two\n",
    ),
    (
        "devices",
        "
with open('/devices/random/source', 'rb') as source:
    print(len(source.read(6)), source.read(8) != source.read(8), error(source.seek, 0))
with open('/devices/compute/hasher', 'rb+') as hasher:
    hasher.write('abc')
    print(hasher.read(32)[:4])
with open('/devices/standard_io/null', 'a') as null:
    print(null.write('text'))
",
        "6 True 95\nb'\\xbax\\x16\\xbf'\n4\n",
    ),
    (
        "full storage",
        "
def fill(file):
    while True:
        file.write(bytes(4096))
file = open('large', 'wb')
print(error(fill, file))
error(file.close)
os.remove('large')
with open('small', 'w') as file:
    print(file.write('text'))
",
        "28\n4\n",
    ),
];

pub(super) async fn files(fixture: &Fixture) {
    let context = fixture.context;
    let manager = context.task_manager;
    let previous = manager.get_environment_variable(fixture.task, "Current_directory");
    assert!(previous.is_err());
    manager
        .set_environment_variable(fixture.task, "Current_directory", "/work")
        .unwrap();
    create_directory(fixture, "/work").await;
    create_directory(fixture, "/work/empty").await;
    fixture.write("/module.py", "NAME = 'module'\n").await;
    for (name, text, expected) in SCRIPTS {
        replace(fixture, "/work/lines", "one\ntwo\nthree\n").await;
        replace(fixture, "/files.py", &format!("import os\n{HELPER}{text}")).await;
        let output = run(fixture).await;
        assert_eq!(output, (0, (*expected).into(), String::new()), "{name}");
    }
    left_open(fixture).await;
    stopped_waits(fixture).await;
    other_account(fixture).await;
    manager
        .remove_environment_variable(fixture.task, "Current_directory")
        .unwrap();
}

async fn create_directory(fixture: &Fixture, path: &str) {
    let files = fixture.context.virtual_file_system;
    files.create_directory(fixture.task, &path).await.unwrap();
}

async fn replace(fixture: &Fixture, path: &str, text: &str) {
    let files = fixture.context.virtual_file_system;
    File::write_to_path(files, fixture.task, path, text.as_bytes())
        .await
        .unwrap();
}

/// Run `/files.py`. Give its status, its output and its errors.
async fn run(fixture: &Fixture) -> (usize, String, String) {
    replace(fixture, "/files.out", "").await;
    replace(fixture, "/files.err", "").await;
    let (status, error) = fixture.run("files", &["/files.py"]).await;
    (status, fixture.read("/files.out").await, error)
}

/// Each end of a script closes its files: the text is then complete in the storage.
async fn left_open(fixture: &Fixture) {
    for (status, end) in [
        (0, ""),
        (1, "raise ValueError\n"),
        (3, "import sys\nsys.exit(3)\n"),
        (130, "while True:\n    pass\n"),
        (130, "open('/slow').read()\n"),
    ] {
        let text = format!(
            "files = [open('left%d' % index, 'w') for index in range(7)]\nfor file in files:\n    file.write('text')\n{end}"
        );
        replace(fixture, "/files.py", &text).await;
        if status == 130 {
            let files = fixture.context.virtual_file_system;
            let _ = files.create_named_pipe(&"/slow", 16, fixture.task).await;
            let _writer = fixture.open("/slow").await;
            interrupt(fixture, "/files.py", end).await;
        } else {
            assert_eq!(run(fixture).await.0, status, "{end}");
        }
        for index in 0..7 {
            let path = format!("/work/left{index}");
            assert_eq!(fixture.read(&path).await, "text", "{end}");
            replace(fixture, &path, "").await;
        }
    }

    // A program that its caller drops.
    let standard = fixture.streams("dropped").await;
    let text = "file = open('left0', 'w')\nfile.write('text')\nopen('/slow').read()\n";
    replace(fixture, "/files.py", text).await;
    let _writer = fixture.open("/slow").await;
    let mut program = PythonExecutable::main(standard, owned(&["/files.py"]));
    let mut end = pin!(task::sleep(Duration::from_millis(50)));
    poll_fn(|context| {
        assert!(program.as_mut().poll(context).is_pending());
        end.as_mut().poll(context)
    })
    .await;
    drop(program);
    assert_eq!(fixture.read("/work/left0").await, "text");
}

/// Control+C ends a read or a write that waits. The interpreter does not repeat it, and a script
/// cannot continue after it.
async fn stopped_waits(fixture: &Fixture) {
    let files = fixture.context.virtual_file_system;
    files
        .create_named_pipe(&"/full", 16, fixture.task)
        .await
        .unwrap();
    let mut reader = fixture.open("/full").await;
    let _writer = fixture.open("/slow").await;
    for (text, written) in [
        ("open('/slow').read(1)", ""),
        ("open('/slow').readline()", ""),
        (
            "open('/full', 'w').write('0123456789abcdefghij')",
            "0123456789abcdef",
        ),
    ] {
        let script = format!(
            "try:\n    {text}\nexcept OSError:\n    pass\nfinally:\n    open('after', 'w').close()\n"
        );
        replace(fixture, "/files.py", &script).await;
        interrupt(fixture, "/files.py", text).await;
        let after = files
            .get_statistics_for_task(fixture.task, &"/work/after")
            .await;
        assert!(after.is_err(), "{text}");
        let mut buffer = [0; 64];
        let mut count = 0;
        if !written.is_empty() {
            count = reader.read(&mut buffer).await.unwrap();
        }
        assert_eq!(&buffer[..count], written.as_bytes(), "{text}");
    }
}

/// The file system refuses what it refuses to the account in the shell.
async fn other_account(fixture: &Fixture) {
    let (context, task) = (fixture.context, fixture.task);
    let (files, users) = (context.virtual_file_system, context.users_manager);
    let (user, group) = (UserIdentifier::new(1500), GroupIdentifier::new(1500));
    users.add_group(group, "normal", &[]).unwrap();
    users
        .add_user(user, "normal", group, "/users/normal")
        .unwrap();
    users.add_to_group(user, SUDO_GROUP_IDENTIFIER).unwrap();
    create_directory(fixture, "/work/private").await;
    replace(fixture, "/work/private/file", "secret").await;
    replace(fixture, "/work/secret", "secret").await;
    create_directory(fixture, "/work/own").await;
    for (path, mode) in [("/work/private", 0o700), ("/work/secret", 0o600)] {
        let mode = Permissions::from_octal(mode).unwrap();
        files.set_permissions(task, path, mode).await.unwrap();
    }
    files
        .set_ownership(task, "/work/own", Some(user), Some(group))
        .await
        .unwrap();
    let text = "
print(error(open, 'secret'), error(open, 'secret', 'a'), error(open, 'private/file'))
print(error(open, 'lines', 'w'), error(open, 'absent', 'w'), error(os.listdir, 'private'))
print(error(os.mkdir, 'absent'), error(os.remove, 'lines'), error(os.rmdir, 'empty'))
print(error(os.rename, 'lines', 'own/lines'), error(os.stat, 'private/file'))
with open('own/file', 'w') as file:
    file.write('text')
os.mkdir('own/directory')
print(open('lines').readline())
";
    replace(fixture, "/files.py", &format!("import os\n{HELPER}{text}")).await;
    let standard = fixture.streams("account").await;
    context.task_manager.set_user(task, user).unwrap();
    let program = fixture.start_with(standard, &["/files.py"]).await.unwrap();
    // The shell uses the same call for `>`.
    File::write_to_path(files, task, "/work/own/shell", b"text")
        .await
        .unwrap();
    let status = program.join().await;
    context
        .task_manager
        .set_user(task, UserIdentifier::ROOT)
        .unwrap();
    assert_eq!(fixture.read("/account.err").await, "");
    assert_eq!(status, 0);
    assert_eq!(
        fixture.read("/account.out").await,
        "13 13 13\n13 13 13\n13 13 13\n13 13\none\n\n"
    );
    let mut modes = Vec::new();
    for name in ["file", "shell", "directory"] {
        let statistics = files
            .get_statistics_for_task(task, &format!("/work/own/{name}"))
            .await
            .unwrap();
        assert_eq!((statistics.user, statistics.group), (user, group), "{name}");
        assert_eq!(statistics.kind == Kind::Directory, name == "directory");
        modes.push(statistics.permissions);
    }
    assert_eq!(modes[0], modes[1]);
}
