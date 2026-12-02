use std::io::{Read, Write};

/// Reads two samples through the safe guest API and computes loads from them.
#[cfg(target_arch = "wasm32")]
fn test_task_metrics() {
    use wasm::task_metrics::{
        self, EXECUTOR_RECORD_LIMIT, ExecutorRecord, TASK_RECORD_LIMIT, TaskRecord,
    };

    let mut executors = [[ExecutorRecord::default(); EXECUTOR_RECORD_LIMIT]; 2];
    let mut tasks = [[TaskRecord::default(); TASK_RECORD_LIMIT]; 2];
    let first = task_metrics::read(&mut executors[0], &mut tasks[0]).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(60));
    let second = task_metrics::read(&mut executors[1], &mut tasks[1]).unwrap();
    let count = |count: u32, capacity: usize| (count as usize).min(capacity);
    let previous = &executors[0][..count(first.executor_count, EXECUTOR_RECORD_LIMIT)];
    let current = &executors[1][..count(second.executor_count, EXECUTOR_RECORD_LIMIT)];
    assert!(!current.is_empty());
    assert!(task_metrics::total_load(task_metrics::executor_loads(previous, current)).is_some());

    let previous = &tasks[0][..count(first.task_count, TASK_RECORD_LIMIT)];
    let current = &tasks[1][..count(second.task_count, TASK_RECORD_LIMIT)];
    assert!(
        current
            .iter()
            .any(|task| task.executor == executors[1][0].executor)
    );
    let mut shares = [0; TASK_RECORD_LIMIT];
    let window = second.timestamp_nanoseconds - first.timestamp_nanoseconds;
    assert!(window >= 50_000_000);
    task_metrics::task_shares(previous, current, window, &mut shares);

    // Empty buffers still give the counts.
    let counts = task_metrics::read(&mut [], &mut []).unwrap();
    assert_eq!(counts.executor_count, second.executor_count);
    println!("Task metrics: {} tasks", counts.task_count);
}

#[unsafe(export_name = "gcd")]
pub fn gcd(mut a: i32, mut b: i32) -> i32 {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a
}

fn test_stdio() -> Result<(), ()> {
    println!("Test stdout");
    eprintln!("Test stderr");
    let mut input = String::new();
    std::io::stdin().read_line(&mut input).unwrap();
    println!("Input: {}", input);
    Ok(())
}

fn test_file() {
    println!("Testing file operations...");
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open("/test.txt")
            .unwrap();
        file.write_all(b"Hello World from WASM!").unwrap();
    }
    {
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .open("/test.txt")
            .unwrap();
        let mut string = String::new();
        file.read_to_string(&mut string).unwrap();
        assert_eq!(string, "Hello World from WASM!");
    }
}

fn test_environment_variables() {
    println!("Environment variables:");
    for (key, value) in std::env::vars() {
        println!("{}: {}", key, value);
    }
}

fn test_directory() {
    println!("Testing directory operations...");
    for entry in std::fs::read_dir("/").unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        let kind = if kind.is_dir() {
            "Directory"
        } else if kind.is_file() {
            "File"
        } else {
            "Other"
        };
        println!("{:?} - {}", entry.file_name(), kind);
    }
}

fn main() -> Result<(), ()> {
    // `--write-time-zone PATH`: write the `TZ` variable that the guest received
    // through WASI `environ_get` to PATH, then exit. It needs no input.
    let mut arguments = std::env::args().skip_while(|argument| argument != "--write-time-zone");
    if let Some(path) = arguments.nth(1) {
        std::fs::write(path, std::env::var("TZ").unwrap_or_default()).unwrap();
        return Ok(());
    }
    // `--task-metrics`: check the task metrics host call, then exit.
    #[cfg(target_arch = "wasm32")]
    if std::env::args().any(|argument| argument == "--task-metrics") {
        test_task_metrics();
        return Ok(());
    }
    test_stdio()?;
    test_file();
    test_directory();
    test_environment_variables();
    Ok(())
}
