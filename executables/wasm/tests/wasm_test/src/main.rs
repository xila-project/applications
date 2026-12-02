use std::io::{Read, Write};

/// Reads executor totals through the safe guest API without a per-task grant.
#[cfg(target_arch = "wasm32")]
fn test_task_metrics() {
    use wasm::task_metrics::{self, EXECUTOR_RECORD_LIMIT, ExecutorRecord, TaskRecord};

    let mut executors = [ExecutorRecord::default(); EXECUTOR_RECORD_LIMIT];
    let mut tasks = [TaskRecord {
        busy_nanoseconds: u64::MAX,
        ..Default::default()
    }];
    let original_tasks = tasks;
    let header = task_metrics::read(&mut executors, &mut tasks).unwrap();
    assert_eq!(header.record_version, task_metrics::RECORD_VERSION);
    assert!(header.executor_count >= 1);
    assert_ne!(executors[0], ExecutorRecord::default());
    assert_eq!(header.task_count, 0);
    assert_eq!(tasks, original_tasks);
    let original_executors = executors;
    assert_eq!(
        task_metrics::read(&mut executors, &mut tasks),
        Err(task_metrics::Error::Busy)
    );
    assert_eq!(executors, original_executors);
    assert_eq!(tasks, original_tasks);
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
