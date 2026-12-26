//! Runs the service as a native process and connects scripted clients to it.
#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

testing_support::instantiate_global_allocator!();

#[allow(dead_code)]
#[path = "../../wasm/tests/support/loopback.rs"]
mod loopback;

use embassy_futures::{join::join, select::select};
use std::time::{Duration, Instant};
use xila::{
    executable::{self, LinkedHome, NetworkRights, Standard, linked_executable, mount_executables},
    file_system::{PathOwned, StateFlags},
    network::TcpSocket,
    task::{self, TaskIdentifier},
    virtual_file_system::File,
};

xila_sys::entry!(web_server::run);

linked_executable!(unsafe WebServer => xila_entry, stack_size = 64 * 1024,
    network = NetworkRights::LISTEN,
    home = LinkedHome::read_write(PathOwned::new("/home".into()).unwrap()));

const EXECUTABLE: &str = "/applications/executables/web_server";
const NOT_FOUND: &str = "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
/// Larger than the buffers of the program, the host and the client together.
const LARGE_SIZE: usize = 10_007;

struct Service {
    context: &'static executable::ExecutableContext,
    task: TaskIdentifier,
    error: File<'static>,
}

fn large_file() -> Vec<u8> {
    (0..LARGE_SIZE).map(|index| (index % 251) as u8).collect()
}

async fn start() -> Service {
    let service = start_without_network().await;
    loopback::mount(service.context, service.task).await;
    service
}

/// Starts the service. Its home contains a site, and files outside the site.
async fn start_without_network() -> Service {
    let standard = testing::initialize(false, true).await;
    let context = standard.context;
    let files = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    for directory in ["/home", "/home/site", "/home/site/pages", "/outside"] {
        files.create_directory(task, &directory).await.unwrap();
    }
    let large = large_file();
    for (file, content) in [
        ("/home/site/index.html", &b"<p>index"[..]),
        ("/home/site/pages/a.css", b"p {}"),
        ("/home/site/empty.txt", b""),
        ("/home/site/.hidden", b"secret"),
        ("/home/site/status", b"secret"),
        ("/home/site/large", &large),
        ("/home/secret", b"secret"),
        ("/outside/secret", b"secret"),
    ] {
        File::write_to_path(files, task, file, content)
            .await
            .unwrap();
    }
    for (target, link) in [
        ("/home/site/index.html", "/home/site/inside.html"),
        ("/outside/secret", "/home/site/secret"),
        ("/outside", "/home/site/outside"),
    ] {
        files
            .create_symlink(task, target.as_ref(), link.as_ref())
            .await
            .unwrap();
    }
    mount_executables!(context, files, task, &[(EXECUTABLE, WebServer)])
        .await
        .unwrap();
    let (error, writer) = File::create_unnamed_pipe(files, 512, StateFlags::NonBlocking)
        .await
        .unwrap();
    let (input, output, _) = standard.split();
    let standard = Standard::new(context, input, output, writer);
    // The service runs until the end of the test.
    executable::execute(context, EXECUTABLE, Vec::new(), standard, None)
        .await
        .unwrap();
    Service {
        context,
        task,
        error,
    }
}

impl Service {
    async fn connect(&self) -> TcpSocket {
        for _ in 0..200 {
            let network = self.context.network_manager.unwrap();
            let mut client = network.new_tcp_socket(2048, 2048, None).await.unwrap();
            if client.connect(loopback::HOST, 80).await.is_ok() {
                return client;
            }
            task::Manager::sleep(Duration::from_millis(20)).await;
        }
        panic!("the service does not listen");
    }

    async fn exchange(&self, request: &str) -> Vec<u8> {
        let mut client = self.connect().await;
        send(&mut client, request).await;
        let answer = receive(&mut client).await.unwrap();
        client.close().await;
        client.flush().await.unwrap();
        answer
    }

    async fn get(&self, target: &str) -> String {
        let answer = self.exchange(&request("GET", target)).await;
        String::from_utf8(answer).unwrap()
    }

    async fn assert_no_error(mut self) {
        let mut text = [0; 512];
        let result = self.error.read(&mut text).await;
        assert!(result.is_err(), "{:?}", String::from_utf8_lossy(&text));
    }
}

fn request(method: &str, target: &str) -> String {
    format!("{method} {target} HTTP/1.1\r\nHost: device\r\n\r\n")
}

fn answer(media_type: &str, body: &str) -> String {
    let size = body.len();
    format!(
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: {media_type}\r\nContent-Length: {size}\r\n\r\n{body}"
    )
}

async fn send(client: &mut TcpSocket, text: &str) {
    let mut bytes = text.as_bytes();
    while !bytes.is_empty() {
        let count = client.write(bytes).await.unwrap();
        bytes = &bytes[count..];
    }
}

/// Reads until the service ends the connection. A reset is an error.
async fn receive(client: &mut TcpSocket) -> Result<Vec<u8>, xila::io_error::Kind> {
    let mut answer = Vec::new();
    let mut part = [0; 512];
    loop {
        match client.read(&mut part).await? {
            0 => return Ok(answer),
            count => answer.extend_from_slice(&part[..count]),
        }
    }
}

fn assert_time(start: Instant, seconds: f32) {
    let time = start.elapsed().as_secs_f32();
    assert!((seconds - 0.5..seconds + 3.0).contains(&time), "{time}");
}

#[task::test]
async fn only_files_of_the_site_are_served() {
    let service = start().await;
    let index = answer("text/html; charset=utf-8", "<p>index");
    assert_eq!(service.get("/").await, index);
    let style = answer("text/css; charset=utf-8", "p {}");
    assert_eq!(service.get("/pages/a.css").await, style);
    let empty = answer("text/plain; charset=utf-8", "");
    assert_eq!(service.get("/empty.txt").await, empty);
    for target in [
        "/missing",
        "/index.html/a",
        "/index.html?a=b",
        "/pages",
        "/pages/",
        "//index.html",
        "/pages//a.css",
        "/pages\\a.css",
        "/.hidden",
        "/../secret",
        "/pages/../../secret",
        "/%2e%2e/secret",
        "/..\\secret",
        // Links, also one that stays in the site.
        "/inside.html",
        "/secret",
        "/outside/secret",
    ] {
        assert_eq!(service.get(target).await, NOT_FOUND, "{target}");
    }
    service.assert_no_error().await;
}

#[task::test]
async fn a_request_over_a_limit_is_refused() {
    let service = start().await;
    let index = answer("text/html; charset=utf-8", "<p>index");
    let start = "GET / HTTP/1.1\r\nHost: device\r\n";
    let with_fields = |count: usize| format!("{start}{}\r\n", "A: b\r\n".repeat(count - 1));
    let with_size = |size: usize| {
        let filler = "b".repeat(size - start.len() - "A: \r\n\r\n".len());
        format!("{start}A: {filler}\r\n\r\n")
    };
    for (request, expected) in [
        (with_fields(16), index.as_str()),
        (with_fields(17), NOT_FOUND),
        (with_size(1024), &index),
        (with_size(1025), NOT_FOUND),
        (request("POST", "/"), NOT_FOUND),
        (request("OPTIONS", "/"), NOT_FOUND),
        (request("get", "/"), NOT_FOUND),
        ("no request\r\n\r\n".into(), NOT_FOUND),
    ] {
        let answer = service.exchange(&request).await;
        assert_eq!(String::from_utf8(answer).unwrap(), expected, "{request}");
    }
    service.assert_no_error().await;
}

#[task::test]
async fn a_large_file_is_served_in_parts() {
    let service = start().await;
    let head = format!(
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/octet-stream\r\nContent-Length: {LARGE_SIZE}\r\n\r\n"
    );
    let expected = [head.as_bytes(), &large_file()].concat();
    let only_head = service.exchange(&request("HEAD", "/large")).await;
    assert_eq!(only_head, head.as_bytes());
    assert!(service.exchange(&request("GET", "/large")).await == expected);

    // This client ends its side before it reads the answer.
    let mut client = service.connect().await;
    send(&mut client, &request("GET", "/large")).await;
    client.close().await;
    assert!(receive(&mut client).await.unwrap() == expected);

    // A client that leaves early is not an error.
    for text in ["", "GET / HT", &request("GET", "/large")] {
        let mut client = service.connect().await;
        send(&mut client, text).await;
        client.flush().await.unwrap();
        client.close_forced().await;
        client.flush().await.unwrap();
    }
    assert!(service.exchange(&request("GET", "/large")).await == expected);
    service.assert_no_error().await;
}

#[task::test]
async fn the_status_shows_the_version_only_on_demand() {
    let service = start().await;
    let status = service.get("/status").await;
    let (head, body) = status.split_once("\r\n\r\n").unwrap();
    assert!(head.contains("Content-Type: application/json"), "{head}");
    let body = body.strip_prefix("{\"seconds_since_start\":").unwrap();
    assert!(body.strip_suffix('}').unwrap().parse::<u64>().is_ok());

    let files = service.context.virtual_file_system;
    File::write_to_path(files, service.task, "/home/show-version", b"")
        .await
        .unwrap();
    let status = service.get("/status").await;
    assert!(status.contains(",\"version\":\""), "{status}");
    service.assert_no_error().await;
}

#[task::test]
async fn a_slow_sender_is_cut_at_the_deadline() {
    let service = start().await;
    let mut slow = service.connect().await;
    let start = Instant::now();
    // The next client waits until the service cuts the slow one.
    let trickle = async {
        while slow.write(b"G").await.is_ok() {
            task::Manager::sleep(Duration::from_millis(300)).await;
        }
        assert_time(start, 5.0);
    };
    let ((), index) = join(trickle, service.get("/")).await;
    assert_eq!(index, answer("text/html; charset=utf-8", "<p>index"));
    assert_time(start, 5.0);
    service.assert_no_error().await;
}

#[task::test]
async fn a_client_that_does_not_read_is_cut_at_the_deadline() {
    let service = start().await;
    let mut slow = service.connect().await;
    let start = Instant::now();
    send(&mut slow, &request("GET", "/large")).await;
    let index = service.get("/").await;
    assert_eq!(index, answer("text/html; charset=utf-8", "<p>index"));
    assert_time(start, 5.0);
    // The reset shows that the answer is not complete.
    assert!(receive(&mut slow).await.is_err());
    service.assert_no_error().await;
}

#[task::test]
async fn a_client_that_reads_slowly_is_cut_after_one_minute() {
    let service = start().await;
    let mut slow = service.connect().await;
    let start = Instant::now();
    send(&mut slow, &request("GET", "/large")).await;
    // Each read is progress, but the complete file needs more than one minute.
    let read = async {
        let mut part = [0; 128];
        while slow.read(&mut part).await.is_ok_and(|count| count != 0) {
            task::Manager::sleep(Duration::from_secs(2)).await;
        }
    };
    select(read, service.get("/")).await;
    assert_time(start, 60.0);
}

#[task::test]
async fn the_network_can_start_after_the_service() {
    let service = start_without_network().await;
    task::Manager::sleep(Duration::from_millis(1500)).await;
    loopback::mount(service.context, service.task).await;
    let index = service.get("/").await;
    assert_eq!(index, answer("text/html; charset=utf-8", "<p>index"));
    // The service replaces a listener without a client after 30 seconds.
    task::Manager::sleep(Duration::from_secs(31)).await;
    assert_eq!(service.get("/").await, index);
    service.assert_no_error().await;
}
