#![cfg(target_os = "linux")]
testing_support::instantiate_global_allocator!();

#[cfg(feature = "files")]
#[path = "script/files.rs"]
mod files;

use core::{
    future::{Future, poll_fn},
    pin::pin,
    task::Poll,
    time::Duration,
};
use executable::{Error, ExecutableContext, ExecutableTrait, Launch, Standard, execute_with};
use file_system::{AccessFlags, CreateFlags, Flags, StateFlags};
use python::PythonExecutable;
use task::{TaskIdentifier, signal::Signal};
use users::{GroupIdentifier, UserIdentifier, names::SUDO_GROUP_IDENTIFIER};
use virtual_file_system::File;

const EXECUTABLE: &str = "/applications/executables/python";
/// The size for a board with external RAM.
const HEAP_SIZE: usize = 128 * 1024;

struct Fixture {
    context: &'static ExecutableContext,
    task: TaskIdentifier,
}

impl Fixture {
    async fn new() -> Self {
        let context = testing::initialize(false, false).await.context;
        let task = context.task_manager.get_current_task_identifier().await;
        let fixture = Self { context, task };
        fixture.mount(HEAP_SIZE).await;
        fixture
    }

    async fn mount(&self, heap_size: usize) {
        python::mount(self.context, self.task, EXECUTABLE, heap_size)
            .await
            .unwrap();
    }

    async fn open(&self, path: &str) -> File<'static> {
        let create = Flags::new(AccessFlags::READ_WRITE, Some(CreateFlags::Create), None);
        File::open(self.context.virtual_file_system, self.task, path, create)
            .await
            .unwrap()
    }

    async fn write(&self, path: &str, text: &str) {
        let mut file = self.open(path).await;
        assert_eq!(file.write(text.as_bytes()).await.unwrap(), text.len());
        file.close(self.context.virtual_file_system).await.unwrap();
    }

    async fn read(&self, path: &str) -> String {
        let mut text = Vec::new();
        let mut file = self.open(path).await;
        file.read_to_end(&mut text, 256).await.unwrap();
        file.close(self.context.virtual_file_system).await.unwrap();
        String::from_utf8(text).unwrap()
    }

    /// The streams `/<label>.in`, `/<label>.out` and `/<label>.err`.
    async fn streams(&self, label: &str) -> Standard<'static> {
        Standard::new(
            self.context,
            self.open(&format!("/{label}.in")).await,
            self.open(&format!("/{label}.out")).await,
            self.open(&format!("/{label}.err")).await,
        )
    }

    async fn start(
        &self,
        label: &str,
        arguments: &[&str],
    ) -> Result<task::JoinHandle<isize>, Error> {
        self.start_with(self.streams(label).await, arguments).await
    }

    async fn start_with(
        &self,
        standard: Standard<'static>,
        arguments: &[&str],
    ) -> Result<task::JoinHandle<isize>, Error> {
        execute_with(
            self.context,
            EXECUTABLE,
            owned(arguments),
            standard,
            None,
            Launch::default(),
        )
        .await
    }

    /// Run a script to its end. Give the status and the text of the standard error.
    async fn run(&self, label: &str, arguments: &[&str]) -> (usize, String) {
        let handle = self.start(label, arguments).await.unwrap();
        let status = handle.join().await.unsigned_abs();
        (status, self.read(&format!("/{label}.err")).await)
    }

    /// The two ends of a pipe: to read and to write.
    fn pipe(&self, size: usize) -> (File<'static>, File<'static>) {
        File::create_unnamed_pipe(self.context.virtual_file_system, size, StateFlags::empty())
            .unwrap()
    }

    /// Do what Control+C does.
    fn interrupt(&self) {
        let manager = self.context.task_manager;
        // The first task is its own parent.
        let children = manager.get_children(self.task).unwrap();
        for child in children.into_iter().filter(|child| *child != self.task) {
            manager.send_signal(child, Signal::Interrupt).unwrap();
        }
    }
}

fn owned(arguments: &[&str]) -> Vec<String> {
    arguments.iter().map(|text| text.to_string()).collect()
}

/// One test, because a process has one interpreter.
#[task::test]
async fn scripts() {
    let fixture = Fixture::new().await;
    fixture
        .write("/helper.py", "def twice(x):\n    return 2 * x\n")
        .await;
    fixture
        .write(
            "/main.py",
            "import sys, time, helper\nprint(helper.twice(21), sys.argv, sys.path)\ntime.sleep_ms(30)\nsys.exit(3)\n",
        )
        .await;
    assert_eq!(
        fixture.run("main", &["/main.py", "one"]).await,
        (3, String::new())
    );
    assert_eq!(
        fixture.read("/main.out").await,
        "42 ['/main.py', 'one'] ['/']\n"
    );
    assert_eq!(fixture.run("usage", &[]).await.0, 2);

    fixture.write("/input.in", "first\nsecond").await;
    fixture
        .write("/input.py", "print(input('? '), input())\n")
        .await;
    assert_eq!(
        fixture.run("input", &["/input.py"]).await,
        (0, String::new())
    );
    assert_eq!(fixture.read("/input.out").await, "? first second\n");

    errors(&fixture).await;
    one_script_at_a_time(&fixture).await;
    cancelled(&fixture).await;
    interrupted(&fixture).await;
    closed_output(&fixture).await;
    output_before_traceback(&fixture).await;
    #[cfg(feature = "files")]
    files::files(&fixture).await;
    // The last one: it leaves another size of the heap.
    heap_sizes(&fixture).await;
}

async fn errors(fixture: &Fixture) {
    fixture
        .write("/wrong.py", "import helper\nhelper.twice()\n")
        .await;
    let (status, text) = fixture.run("wrong", &["/wrong.py"]).await;
    assert_eq!(status, 1);
    assert!(
        text.contains("File \"/wrong.py\", line 2") && text.contains("TypeError"),
        "{text}"
    );

    fixture
        .write("/exit.py", "import sys\nsys.exit('no sensor')\n")
        .await;
    assert_eq!(
        fixture.run("exit", &["/exit.py"]).await,
        (1, "no sensor\n".into())
    );
}

async fn one_script_at_a_time(fixture: &Fixture) {
    fixture
        .write("/loop.py", "print('start')\nwhile True:\n    pass\n")
        .await;
    let first = fixture.start("first", &["/loop.py"]).await.unwrap();
    task::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        fixture.run("second", &["/main.py"]).await,
        (16, "python: another script is running\n".into())
    );

    fixture.interrupt();
    assert_eq!(first.join().await.unsigned_abs(), 130);
    assert_eq!(fixture.run("third", &["/main.py"]).await.0, 3);
}

/// A cancelled program does not block the next one.
async fn cancelled(fixture: &Fixture) {
    fixture
        .write("/sleep.py", "import time\ntime.sleep(60)\n")
        .await;
    for script in ["/loop.py", "/sleep.py"] {
        let standard = fixture.streams("cancelled").await;
        let mut program = PythonExecutable::main(standard, owned(&[script]));
        let mut end = pin!(task::sleep(Duration::from_millis(50)));
        poll_fn(|context| {
            assert!(program.as_mut().poll(context).is_pending(), "{script}");
            end.as_mut().poll(context)
        })
        .await;
        drop(program);
        assert_eq!(fixture.run("next", &["/main.py"]).await.0, 3, "{script}");
    }
}

/// Control+C ends each wait: for the input, for a reader of the output or of the error, in a sleep,
/// and for the text of a module or of the script.
async fn interrupted(fixture: &Fixture) {
    let scripts = [
        "input()\n",
        "while True:\n    try:\n        input()\n    except EOFError:\n        pass\n",
        "while True:\n    print('text')\n",
        "print('x' * 100, end='')\n",
        "raise ValueError('text')\n",
        "import time\ntime.sleep(3600)\n",
        "import slow\n",
    ];
    // Nothing comes from this pipe, and it has a writer.
    let files = fixture.context.virtual_file_system;
    files
        .create_named_pipe(&"/slow.py", 16, fixture.task)
        .await
        .unwrap();
    let _writer = fixture.open("/slow.py").await;
    for (index, text) in scripts.iter().enumerate() {
        let script = format!("/wait{index}.py");
        fixture.write(&script, text).await;
        interrupt(fixture, &script, text).await;
    }
    interrupt(fixture, "/slow.py", "the script").await;
}

async fn interrupt(fixture: &Fixture, script: &str, text: &str) {
    let ((input, writer), (_output_reader, output), (mut error_reader, error)) =
        (fixture.pipe(16), fixture.pipe(16), fixture.pipe(16));
    let standard = Standard::new(fixture.context, input, output, error);
    let program = fixture.start_with(standard, &[script]).await.unwrap();
    let mut end = pin!(program.join());
    task::sleep(Duration::from_millis(50)).await;
    let ended = poll_fn(|context| Poll::Ready(end.as_mut().poll(context).is_ready())).await;
    assert!(!ended, "{text}");
    fixture.interrupt();
    // The terminal also ends its read at Control+C.
    let files = fixture.context.virtual_file_system;
    writer.close(files).await.unwrap();
    assert_eq!(end.await.unsigned_abs(), 130, "{text}");
    let mut errors = Vec::new();
    error_reader.read_to_end(&mut errors, 256).await.unwrap();
    assert!(errors.is_empty() || text.starts_with("raise"), "{text}");
}

/// A script stops when the reader of its output is gone. A short script ends with the same status.
async fn closed_output(fixture: &Fixture) {
    let files = fixture.context.virtual_file_system;
    for text in [
        "while True:\n    print('text')\n",
        "import time\ntime.sleep(1)\nprint('x')\n",
        "import time\nfor _ in range(4):\n    print('text')\ntime.sleep(3600)\n",
    ] {
        fixture.write("/print.py", text).await;
        let (reader, output) = fixture.pipe(16);
        let (input, error) = (
            fixture.open("/closed.in").await,
            fixture.open("/closed.err").await,
        );
        let standard = Standard::new(fixture.context, input, output, error);
        let program = fixture.start_with(standard, &["/print.py"]).await.unwrap();
        task::sleep(Duration::from_millis(50)).await;
        reader.close(files).await.unwrap();
        assert_eq!(program.join().await.unsigned_abs(), 1);
        assert_eq!(fixture.read("/closed.err").await, "");
    }
}

async fn output_before_traceback(fixture: &Fixture) {
    fixture
        .write("/order.py", "print('before ', end='')\nraise ValueError\n")
        .await;
    let (mut reader, output) = fixture.pipe(512);
    let error = output.duplicate().await.unwrap();
    let standard = Standard::new(
        fixture.context,
        fixture.open("/order.in").await,
        output,
        error,
    );
    let program = fixture.start_with(standard, &["/order.py"]).await.unwrap();
    assert_eq!(program.join().await.unsigned_abs(), 1);
    let mut text = Vec::new();
    reader.read_to_end(&mut text, 256).await.unwrap();
    assert!(text.starts_with(b"before Traceback"), "{text:?}");
}

/// Each round of the two programs leaves garbage: an array of 10,000 bytes, or many small texts.
const SIEVE: &str = "
def work():
    composite = bytearray(10000)
    count = 0
    for number in range(2, 10000):
        if not composite[number]:
            count += 1
            for multiple in range(number * number, 10000, number):
                composite[multiple] = 1
    return count
for _ in range(40):
    assert work() == 1229
";
const TEXT: &str = "
def work():
    words = []
    for index in range(200):
        words.append(f'word{index * 75 % 60} ')
    counts = {}
    for word in ''.join(words).split():
        counts[word] = counts.get(word, 0) + 1
    return len(counts)
for _ in range(100):
    assert work() == 4
";

/// The size of the heap comes from the mount, and a script can use the memory of its garbage again.
async fn heap_sizes(fixture: &Fixture) {
    let large = "bytearray(40000)\n";
    let huge = isize::MAX as usize;
    for (label, heap_size, text, error) in [
        ("sieve", HEAP_SIZE, SIEVE, None),
        ("text", HEAP_SIZE, TEXT, None),
        ("large", HEAP_SIZE, large, None),
        ("small", 32 * 1024, large, Some("MemoryError")),
        ("huge", huge, large, Some("not enough memory")),
    ] {
        fixture.mount(heap_size).await;
        let script = format!("/{label}.py");
        fixture.write(&script, text).await;
        let (status, errors) = fixture.run(label, &[&script]).await;
        assert_eq!(status, usize::from(error.is_some()), "{label}: {errors}");
        assert!(errors.contains(error.unwrap_or("")), "{label}: {errors}");
    }
}

#[task::test]
async fn only_root_and_sudo_can_start_it() {
    let fixture = Fixture::new().await;
    let context = fixture.context;
    let (user, group) = (UserIdentifier::new(1500), GroupIdentifier::new(1500));
    context
        .users_manager
        .add_group(group, "normal", &[])
        .unwrap();
    context
        .users_manager
        .add_user(user, "normal", group, "/users/normal")
        .unwrap();
    let (refused, accepted) = (
        fixture.streams("refused").await,
        fixture.streams("accepted").await,
    );
    context.task_manager.set_user(fixture.task, user).unwrap();
    let start = |standard| {
        execute_with(
            context,
            EXECUTABLE,
            vec![],
            standard,
            None,
            Launch::default(),
        )
    };
    assert!(matches!(start(refused).await, Err(Error::PermissionDenied)));
    context
        .users_manager
        .add_to_group(user, SUDO_GROUP_IDENTIFIER)
        .unwrap();
    // Without a script, the program gives the usage status.
    let program = start(accepted).await.unwrap();
    assert_eq!(program.join().await.unsigned_abs(), 2);
}
