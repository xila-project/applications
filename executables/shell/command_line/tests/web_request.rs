#![cfg(all(
    feature = "network",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

use core::task::{Context, Poll};
use std::sync::Mutex;

use command_line_shell::Shell;
use xila::{
    file_system::{DirectBaseOperations, DirectCharacterDevice, MountOperations, Size},
    io_error::Result,
    task,
    virtual_file_system::File,
};

testing_support::instantiate_global_allocator!();

/// An HTTP device that gives the rest of an answer to each read.
struct Server(Mutex<Vec<u8>>);

impl MountOperations for Server {}
impl DirectCharacterDevice for Server {}

impl DirectBaseOperations for Server {
    fn read(&self, _: &mut Context<'_>, output: &mut [u8], _: Size) -> Poll<Result<usize>> {
        let mut answer = self.0.lock().unwrap();
        let size = answer.len().min(output.len());
        output[..size].copy_from_slice(&answer[..size]);
        answer.drain(..size);
        Poll::Ready(Ok(size))
    }

    fn write(&self, _: &mut Context<'_>, buffer: &[u8], _: Size) -> Poll<Result<usize>> {
        Poll::Ready(Ok(buffer.len()))
    }
}

#[task::test]
async fn web_request_writes_the_complete_answer() {
    let mut answer = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
    answer.extend((0..10_000).map(|index| b'a' + (index % 26) as u8));

    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    context
        .virtual_file_system
        .mount_character_device(
            task,
            "/devices/network/http_client",
            Server(Mutex::new(answer.clone())),
        )
        .await
        .unwrap();
    context
        .task_manager
        .set_environment_variable(task, "User", "root")
        .unwrap();

    let line = "web_request http://example.org/ > /answer";
    Shell::new(standard)
        .await
        .main(vec!["-c".into(), line.into()])
        .await
        .unwrap();

    let mut written = Vec::new();
    File::read_from_path(context.virtual_file_system, task, "/answer", &mut written)
        .await
        .unwrap();
    answer.push(b'\n');
    assert!(written == answer, "{} bytes", written.len());
}
