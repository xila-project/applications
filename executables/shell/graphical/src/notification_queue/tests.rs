use super::*;
use std::{string::ToString, vec, vec::Vec};
use xila::{
    executable::ExecutableContext, file_system::AccessFlags, task, users::GroupIdentifier,
    virtual_file_system::File,
};

const PLAIN: UserIdentifier = UserIdentifier::new(1999);

/// Mount the node and return the opening of root for the reader.
async fn initialize() -> (TaskIdentifier, &'static ExecutableContext, File<'static>) {
    let context = testing::initialize(false, false).await.context;
    let task = context.task_manager.get_current_task_identifier().await;
    context
        .users_manager
        .add_user(PLAIN, "plain", GroupIdentifier::ROOT, "/")
        .unwrap();
    mount(context.virtual_file_system, task).await.unwrap();
    let reader = open(context, task, AccessFlags::Read).await.unwrap();
    (task, context, reader)
}

async fn open(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    access: AccessFlags,
) -> Result<File<'static>> {
    File::open(context.virtual_file_system, task, PATH, access.into()).await
}

/// Open the node for writing as the program `name` of `user`.
async fn open_as(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    user: UserIdentifier,
    name: &str,
) -> File<'static> {
    context.task_manager.set_user(task, user).unwrap();
    context.task_manager.set_name(task, name.into()).unwrap();
    open(context, task, AccessFlags::Write).await.unwrap()
}

/// Read each message and return the lines of its record.
async fn drain(reader: &mut File<'_>) -> Vec<Vec<String>> {
    let mut messages = Vec::new();
    let mut buffer = [0; MAXIMUM_RECORD_LENGTH];
    loop {
        let length = reader.read(&mut buffer).await.unwrap();
        if length == 0 {
            return messages;
        }
        let record = str::from_utf8(&buffer[..length]).unwrap();
        messages.push(record.split('\n').map(String::from).collect());
    }
}

async fn titles(reader: &mut File<'_>) -> Vec<String> {
    let messages = drain(reader).await;
    messages.iter().map(|lines| lines[2].clone()).collect()
}

async fn close(context: &ExecutableContext, files: impl IntoIterator<Item = File<'static>>) {
    for file in files {
        file.close(context.virtual_file_system).await.unwrap();
    }
}

#[task::test]
async fn a_message_has_the_source_of_the_kernel() {
    let (task, context, mut reader) = initialize().await;
    let mut clock = open_as(context, task, PLAIN, "clock").await;
    // A title cannot add a line that looks like another source.
    let message = b"2Alarm\nWake up\n1000\nsettings\n";
    assert_eq!(clock.write(message).await, Ok(message.len()));
    // A small buffer does not lose the message.
    assert_eq!(reader.read(&mut [0; 8]).await, Err(Kind::InvalidArgument));
    assert_eq!(
        drain(&mut reader).await,
        [["21999", "clock", "Alarm", "Wake up 1000 settings"]]
    );

    // `echo` writes the line break separately. The reader gets no message for it.
    assert_eq!(clock.write(b"\n").await, Ok(1));
    assert!(drain(&mut reader).await.is_empty());

    // The name of a service is the package, not the name of its program.
    let service = UserIdentifier::SERVICE_MINIMUM;
    context
        .users_manager
        .register_service(service, "service.dev.example.sensor", "/")
        .unwrap();
    let mut sensor = open_as(context, task, service, "settings").await;
    sensor.write(b"3Sensor").await.unwrap();
    // The name of a program file cannot add a line, and has a limit.
    let long = "é\n".repeat(MAXIMUM_SOURCE_LENGTH);
    let mut other = open_as(context, task, PLAIN, &long).await;
    other.write(b"3Other").await.unwrap();
    let messages = drain(&mut reader).await;
    assert_eq!(messages[0][1], "package/dev.example.sensor");
    let long = long.replace('\n', " ");
    let end = long.floor_char_boundary(MAXIMUM_SOURCE_LENGTH);
    assert_eq!(messages[1][1], long[..end]);

    close(context, [clock, sensor, other, reader]).await;
}

#[task::test]
async fn a_message_outside_the_limits_is_refused() {
    let (task, context, mut reader) = initialize().await;
    let mut program = open_as(context, task, PLAIN, "program").await;
    let title = "t".repeat(MAXIMUM_TITLE_LENGTH);
    let text = "x".repeat(MAXIMUM_TEXT_LENGTH);
    let refused = [
        String::new(),
        "3".into(),
        "3\ntext".into(),
        "3 \t\u{202e}\ntext".into(),
        "3\u{061c}\u{200e}\u{200f}\ntext".into(),
        "3\u{200b}\u{2060}\u{feff} \ntext".into(),
        "0title".into(),
        "4title".into(),
        "title".into(),
        format!("3{title}t\n"),
        format!("3t\n{text}x"),
        format!("3{title}\n{text}\nx"),
    ];
    for message in refused {
        let result = program.write(message.as_bytes()).await;
        assert_eq!(result, Err(Kind::InvalidArgument), "{message:?}");
    }
    assert_eq!(program.write(b"3\xff").await, Err(Kind::InvalidArgument));
    assert!(drain(&mut reader).await.is_empty());

    let longest = format!("3{title}\n{text}\n");
    program.write(longest.as_bytes()).await.unwrap();
    program
        .write("1a\x1b[2J\t\u{202e}b".as_bytes())
        .await
        .unwrap();
    assert_eq!(
        drain(&mut reader).await,
        [
            ["31999", "program", &title, &text],
            ["11999", "program", "a [2J  b", ""],
        ]
    );
    // Characters without width are not in the record.
    program
        .write("3a\u{200b}b\u{2060}c\n\u{feff}d".as_bytes())
        .await
        .unwrap();
    assert_eq!(drain(&mut reader).await, [["31999", "program", "abc", "d"]]);
    close(context, [program, reader]).await;
}

#[task::test]
async fn each_program_keeps_its_newest_message() {
    let (task, context, mut reader) = initialize().await;
    let mut quiet = open_as(context, task, PLAIN, "quiet").await;
    quiet.write(b"3quiet").await.unwrap();
    // Two openings of one program share its places.
    let mut first = open_as(context, task, PLAIN, "loud").await;
    let mut second = open_as(context, task, PLAIN, "loud").await;
    for number in 0..MAXIMUM_WAITING {
        let file = if number % 2 == 0 {
            &mut first
        } else {
            &mut second
        };
        file.write(format!("3loud {number}").as_bytes())
            .await
            .unwrap();
    }
    assert_eq!(titles(&mut reader).await, ["quiet", "loud 4", "loud 5"]);

    // Three programs fill the queue.
    let mut files = vec![quiet, first, second];
    let mut expected = Vec::new();
    for number in 0..MAXIMUM_WAITING / MAXIMUM_WAITING_FOR_EACH_PROGRAM {
        let mut file = open_as(context, task, PLAIN, &format!("p{number}")).await;
        for _ in 0..MAXIMUM_WAITING_FOR_EACH_PROGRAM {
            let title = expected.len().to_string();
            file.write(format!("3{title}").as_bytes()).await.unwrap();
            expected.push(title);
        }
        files.push(file);
    }
    assert_eq!(expected, ["0", "1", "2", "3", "4", "5"]);
    // The messages of the other programs take the place of the older message of a
    // program that has two.
    for title in ["quiet", "fourth", "fifth"] {
        let mut file = open_as(context, task, PLAIN, title).await;
        file.write(format!("3{title}").as_bytes()).await.unwrap();
        files.push(file);
    }
    // Each place now has another program: a new one gets an error, and a program with
    // a message replaces it.
    let mut late = open_as(context, task, PLAIN, "late").await;
    assert_eq!(late.write(b"3late").await, Err(Kind::NoSpace));
    files[3].write(b"3new").await.unwrap();
    assert_eq!(
        titles(&mut reader).await,
        ["3", "5", "quiet", "fourth", "fifth", "new"]
    );
    late.write(b"3late").await.unwrap();
    assert_eq!(titles(&mut reader).await, ["late"]);

    files.extend([late, reader]);
    close(context, files).await;
}

#[task::test]
async fn a_verified_message_gets_a_place_in_a_full_queue() {
    let (task, context, mut reader) = initialize().await;
    let service = UserIdentifier::SERVICE_MINIMUM;
    context
        .users_manager
        .register_service(service, "service.dev.example.sensor", "/")
        .unwrap();
    // One user fills each place with the name of another file.
    let mut files = Vec::new();
    for number in 0..MAXIMUM_WAITING {
        let mut file = open_as(context, task, PLAIN, &format!("p{number}")).await;
        file.write(format!("3p{number}").as_bytes()).await.unwrap();
        files.push(file);
    }
    // A service, root and a verified package each replace the oldest of them.
    for (user, name) in [
        (service, "sensor"),
        (UserIdentifier::ROOT, "init"),
        (PLAIN, "package/dev.example.clock"),
    ] {
        let mut file = open_as(context, task, user, name).await;
        file.write(format!("3{name}").as_bytes()).await.unwrap();
        files.push(file);
    }
    let mut late = open_as(context, task, PLAIN, "late").await;
    assert_eq!(late.write(b"3late").await, Err(Kind::NoSpace));
    // A verified message does not replace the newest message of another one.
    for name in ["package/a", "package/b", "package/c"] {
        let mut file = open_as(context, task, PLAIN, name).await;
        file.write(format!("3{name}").as_bytes()).await.unwrap();
        files.push(file);
    }
    let mut full = open_as(context, task, PLAIN, "package/d").await;
    assert_eq!(full.write(b"3d").await, Err(Kind::NoSpace));
    assert_eq!(
        titles(&mut reader).await,
        [
            "sensor",
            "init",
            "package/dev.example.clock",
            "package/a",
            "package/b",
            "package/c"
        ]
    );

    files.extend([late, full, reader]);
    close(context, files).await;
}

#[task::test]
async fn only_root_mounts_the_queue() {
    let context = testing::initialize(false, false).await.context;
    let task = context.task_manager.get_current_task_identifier().await;
    context
        .users_manager
        .add_user(PLAIN, "plain", GroupIdentifier::ROOT, "/")
        .unwrap();
    // The owner of the node reads the messages of each program.
    context.task_manager.set_user(task, PLAIN).unwrap();
    let result = mount(context.virtual_file_system, task).await;
    assert_eq!(result, Err(Kind::PermissionDenied));
    context
        .task_manager
        .set_user(task, UserIdentifier::ROOT)
        .unwrap();
    // The refused mount left no entry at the path.
    mount(context.virtual_file_system, task).await.unwrap();
}

#[task::test]
async fn only_root_reads_the_messages() {
    let (task, context, mut reader) = initialize().await;
    let virtual_file_system = context.virtual_file_system;
    let mut writer = open_as(context, task, PLAIN, "program").await;
    writer.write(b"3title").await.unwrap();
    for access in [AccessFlags::Read, AccessFlags::READ_WRITE] {
        let result = open(context, task, access).await;
        assert!(matches!(result, Err(Kind::PermissionDenied)));
    }
    // A user can create entries in the directory, but cannot replace the node.
    let other = "/devices/other";
    let result = virtual_file_system.remove(task, PATH).await;
    assert_eq!(result, Err(Kind::PermissionDenied));
    let result = virtual_file_system.rename(task, &PATH, &other).await;
    assert_eq!(result, Err(Kind::PermissionDenied));
    virtual_file_system
        .create_directory(task, &other)
        .await
        .unwrap();
    let result = virtual_file_system.rename(task, &other, &PATH).await;
    assert!(result.is_err());

    // The shell opens the node as root, then becomes the user of the session.
    assert_eq!(titles(&mut reader).await, ["title"]);
    close(context, [writer, reader]).await;
}

#[test]
fn a_record_gives_its_parts() {
    let notification = Notification::parse(b"21000\nweather\nRain\nIn one hour").unwrap();
    assert_eq!(notification.level, Level::Warning);
    assert_eq!(notification.user, 1000);
    assert_eq!(notification.source, "weather");
    assert_eq!(notification.title, "Rain");
    assert_eq!(notification.text, "In one hour");
    assert_eq!(notification.get_package(), None);
}

#[test]
fn only_the_prefix_gives_a_package() {
    let notification = Notification::parse(b"10\npackage/clock\nTime\n").unwrap();
    assert_eq!(notification.level, Level::Error);
    assert_eq!(notification.get_package(), Some("clock"));
    assert_eq!(notification.text, "");
}

#[test]
fn a_damaged_record_is_refused() {
    for record in [
        &b""[..],
        b"0",
        b"40\na\nb\nc",
        b"3",
        b"3user\na\nb\nc",
        b"370000\na\nb\nc",
        b"30\na\nb",
        b"30\na\nb\nc\nd",
        b"30\na\n\xff\nc",
    ] {
        assert_eq!(Notification::parse(record), None, "{record:?}");
    }
    assert_eq!(Level::from_digit(b'3'), Some(Level::Information));
}
