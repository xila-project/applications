//! `mqtt publish HOST TOPIC [MESSAGE] | mqtt subscribe HOST FILTER`: exchange
//! messages with an MQTT broker. Built with the `mqtt-command` feature.
//!
//! The command writes and reads the frames of the device
//! `/devices/network/mqtt_client`, which the firmware mounts. It reads the
//! password from a file, because arguments appear in the history and in task
//! listings.

use alloc::vec::Vec;
use core::{fmt, pin::pin};
use embassy_futures::select::{Either, select};
use getargs_derive::GetArgs;
use mqtt_frames::{
    Command, Connect, DEFAULT_PORT, DEFAULT_SECURE_PORT, DEVICE_PATH, Event, EventReader, Quality,
};
use xila::{
    file_system::AccessFlags, internationalization::t, io_error::Kind, virtual_file_system::File,
};

use super::{CommandContext, UserCommand, directory::resolve_path};
use crate::{Error, SIGNAL_POLL_INTERVAL, sudo::wipe};

/// The identifier of the only command that needs a result.
const IDENTIFIER: u16 = 1;

pub struct MqttCommand;

#[derive(GetArgs)]
#[command(
    name = "mqtt",
    about = "Exchange messages with an MQTT broker. ACTION is publish (send MESSAGE to TOPIC) or subscribe (print the messages of the filter TOPIC until you press Enter)."
)]
pub(super) struct MqttArguments<'a> {
    action: &'a str,
    host: &'a str,
    topic: &'a str,
    /// The payload, for publish. Without it, the payload is empty.
    message: Option<&'a str>,
    /// The port of the broker. The default is 1883, or 8883 with --tls.
    #[arg(short = 'p', long = "port")]
    port: Option<u16>,
    /// Connect with Transport Layer Security.
    #[arg(short = 's', long = "tls")]
    secure: bool,
    /// The quality of service: 0 to 2.
    #[arg(short = 'q', long = "quality", default_value_t = 0)]
    quality: u8,
    /// Ask the broker to keep the message for later subscribers, for publish.
    #[arg(short = 'r', long = "retain")]
    retain: bool,
    /// Stop after this number of messages, for subscribe.
    #[arg(short = 'c', long = "count")]
    count: Option<u32>,
    /// The client identifier. By default, the broker selects one.
    #[arg(short = 'i', long = "identifier", default_value = "")]
    identifier: &'a str,
    #[arg(short = 'u', long = "user", default_value = "")]
    user: &'a str,
    /// Read the password of the user from the first line of this file.
    #[arg(long = "password-file")]
    password_file: Option<&'a str>,
}

/// Why an `mqtt` action failed.
#[derive(Debug, Clone)]
pub enum MqttError {
    /// The action or its arguments are not valid.
    Usage,
    /// The MQTT device does not open, for example because no firmware part
    /// mounts it.
    Device(Kind),
    PasswordFile(Kind),
    /// The session with the broker failed.
    Session(Kind),
    /// The broker refused the filter of the subscription.
    Subscription,
}

impl fmt::Display for MqttError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage => write!(formatter, "{}", t!("mqtt.errors.usage")),
            Self::Device(error) => {
                write!(formatter, "{}", t!("mqtt.errors.device", arg0 = error))
            }
            Self::PasswordFile(error) => write!(
                formatter,
                "{}",
                t!("mqtt.errors.password_file", arg0 = error)
            ),
            Self::Session(error) => {
                write!(formatter, "{}", t!("mqtt.errors.session", arg0 = error))
            }
            Self::Subscription => write!(formatter, "{}", t!("mqtt.errors.subscription")),
        }
    }
}

impl From<Kind> for MqttError {
    fn from(error: Kind) -> Self {
        Self::Session(error)
    }
}

impl From<mqtt_frames::Error> for MqttError {
    fn from(error: mqtt_frames::Error) -> Self {
        Self::Session(match error {
            mqtt_frames::Error::TooLong => Kind::MessageTooLarge,
            mqtt_frames::Error::OutOfMemory => Kind::OutOfMemory,
            mqtt_frames::Error::InvalidEvent => Kind::ProtocolError,
        })
    }
}

impl UserCommand for MqttCommand {
    async fn execute<'a, I, C>(
        &self,
        context: &mut C,
        options: &mut getargs::Options<&'a str, I>,
        _paths: &str,
    ) -> crate::Result<(), Error<'a>>
    where
        I: Iterator<Item = &'a str>,
        C: CommandContext,
    {
        let arguments = MqttArguments::parse(options)?;
        let quality = Quality::from_number(arguments.quality);
        let command = match (arguments.action, quality, arguments.message) {
            ("publish", Some(quality), message) if arguments.count.is_none() => Command::Publish {
                identifier: IDENTIFIER,
                topic: arguments.topic,
                payload: message.unwrap_or_default().as_bytes(),
                quality,
                retain: arguments.retain,
            },
            ("subscribe", Some(maximum_quality), None) if !arguments.retain => Command::Subscribe {
                identifier: IDENTIFIER,
                filter: arguments.topic,
                maximum_quality,
            },
            _ => return Err(Error::Mqtt(MqttError::Usage)),
        };
        let password = read_password(context, &arguments).await?;
        let mut device = File::open(
            context.executable_context().virtual_file_system,
            context.task_id(),
            DEVICE_PATH,
            AccessFlags::READ_WRITE.into(),
        )
        .await
        .map_err(|error| Error::Mqtt(MqttError::Device(error)))?;
        let manager = context.executable_context().task_manager;
        let task = context.task_id();
        let stopped = async {
            while !xila::lifecycle::tasks::termination_requested(manager, task).await {
                xila::task::Manager::sleep(SIGNAL_POLL_INTERVAL).await;
            }
        };
        let work = run(context, &mut device, &arguments, password, &command);
        let result = match select(work, stopped).await {
            Either::First(result) => result,
            // The broker may not have the message.
            Either::Second(()) if matches!(command, Command::Publish { .. }) => {
                Err(Error::Mqtt(Kind::Interrupted.into()))
            }
            Either::Second(()) => Ok(()),
        };
        // The device ends a session that is still open.
        let closed = device
            .close(context.executable_context().virtual_file_system)
            .await;
        result?;
        closed.map_err(|error| Error::Mqtt(error.into()))
    }
}

/// The first line of the password file. The caller erases it.
async fn read_password<C: CommandContext>(
    context: &C,
    arguments: &MqttArguments<'_>,
) -> crate::Result<Vec<u8>> {
    let mut password = Vec::new();
    if let Some(path) = arguments.password_file {
        // A password has at most 255 bytes. The buffer does not move and leaves
        // no copy behind if the file has at most 256 bytes.
        password.reserve_exact(512);
        let path = resolve_path(context, path)?;
        let result = File::read_from_path(
            context.executable_context().virtual_file_system,
            context.task_id(),
            &path,
            &mut password,
        )
        .await;
        if let Err(error) = result {
            wipe(&mut password);
            return Err(Error::Mqtt(MqttError::PasswordFile(error)));
        }
        let line = password
            .iter()
            .position(|byte| matches!(byte, b'\r' | b'\n'));
        password.truncate(line.unwrap_or(password.len()));
    }
    Ok(password)
}

async fn run<C: CommandContext>(
    context: &mut C,
    device: &mut File<'static>,
    arguments: &MqttArguments<'_>,
    mut password: Vec<u8>,
    command: &Command<'_>,
) -> crate::Result<()> {
    let default_port = if arguments.secure {
        DEFAULT_SECURE_PORT
    } else {
        DEFAULT_PORT
    };
    let connect = Command::Connect(Connect {
        port: arguments.port.unwrap_or(default_port),
        secure: arguments.secure,
        client_identifier: arguments.identifier,
        user_name: arguments.user,
        password: &password,
        ..Connect::new(arguments.host)
    })
    .encode();
    wipe(&mut password);
    let mut connect = connect.map_err(|error| Error::Mqtt(error.into()))?;
    let written = device.write(&connect).await;
    wipe(&mut connect);
    written.map_err(|error| Error::Mqtt(error.into()))?;

    let mut reader = EventReader::default();
    if matches!(command, Command::Publish { .. }) {
        return publish(device, &mut reader, command)
            .await
            .map_err(Error::Mqtt);
    }
    subscribe(context, device, &mut reader, command, arguments.count).await
}

/// Waits for the next event. An event that reports a failure is an error.
async fn next_event<'a>(
    device: &mut File<'_>,
    reader: &'a mut EventReader,
) -> Result<Event<'a>, MqttError> {
    loop {
        let count = device.read(reader.buffer()?).await?;
        if count == 0 {
            return Err(Kind::ConnectionReset.into());
        }
        if reader.advance(count) {
            break;
        }
    }
    match reader.event()? {
        Event::Disconnected { error: Some(error) } => Err(Kind::try_from(error.get())
            .unwrap_or(Kind::InputOutput)
            .into()),
        event => Ok(event),
    }
}

/// A blocking write waits while an event has no reader. The session has no
/// subscription, so a broker that follows the protocol sends no message, and no
/// write waits for ever. A stop signal ends the command in each case.
async fn publish(
    device: &mut File<'_>,
    reader: &mut EventReader,
    command: &Command<'_>,
) -> Result<(), MqttError> {
    while !matches!(next_event(device, reader).await?, Event::Connected { .. }) {}
    device.write(&command.encode()?).await?;
    // The caller closes the device, and this ends the session. The device does
    // not wait for acknowledgements then.
    while !matches!(next_event(device, reader).await?, Event::Completed { .. }) {}
    Ok(())
}

/// Prints the messages until `count` is reached or a line of standard input
/// arrives. At the end of standard input, only the first condition remains.
async fn subscribe<C: CommandContext>(
    context: &mut C,
    device: &mut File<'_>,
    reader: &mut EventReader,
    command: &Command<'_>,
    mut count: Option<u32>,
) -> crate::Result<()> {
    // Takes the line that stops the command, so the shell does not run it. One
    // byte at a time leaves the lines after it in the input.
    let mut input = [0; 1];
    let mut watch_input = true;
    let mut is_subscribing = false;
    while count != Some(0) {
        let event = {
            let mut event = pin!(next_event(device, reader));
            loop {
                let standard_input = async {
                    if !watch_input {
                        core::future::pending::<()>().await;
                    }
                    context.standard().input().read(&mut input).await
                };
                match select(&mut event, standard_input).await {
                    Either::First(event) => {
                        break event.map_err(|error| {
                            Error::Mqtt(match error {
                                MqttError::Session(Kind::ProtocolError) if is_subscribing => {
                                    MqttError::Subscription
                                }
                                error => error,
                            })
                        })?;
                    }
                    Either::Second(Ok(0)) => watch_input = false,
                    Either::Second(result) => {
                        result.map_err(Error::FailedToReadFile)?;
                        if matches!(input, [b'\n' | b'\r']) {
                            return Ok(());
                        }
                    }
                }
            }
        };
        match event {
            Event::Connected { .. } => {
                let frame = command
                    .encode()
                    .map_err(|error| Error::Mqtt(error.into()))?;
                // The only command after the connection: it never waits.
                device
                    .write(&frame)
                    .await
                    .map_err(|error| Error::Mqtt(error.into()))?;
                is_subscribing = true;
            }
            Event::Message(message) => {
                context.write_out(message.topic.as_bytes()).await?;
                context.write_out(b" ").await?;
                context.write_out_line(message.payload).await?;
                count = count.map(|count| count - 1);
            }
            Event::Completed { .. } => is_subscribing = false,
            Event::Disconnected { .. } => return Ok(()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::MqttArguments;

    #[test]
    fn arguments_have_defaults_and_options() {
        let parsed = MqttArguments::from_args(["publish", "host", "a/b"].into_iter()).unwrap();
        assert_eq!((parsed.port, parsed.quality, parsed.count), (None, 0, None));
        assert!(parsed.message.is_none() && !parsed.secure && !parsed.retain);
        let parsed = MqttArguments::from_args(
            [
                "publish",
                "-p",
                "18",
                "--tls",
                "-q",
                "2",
                "-r",
                "-u",
                "me",
                "host",
                "a/b",
                "hello world",
            ]
            .into_iter(),
        )
        .unwrap();
        assert_eq!((parsed.port, parsed.quality), (Some(18), 2));
        assert_eq!((parsed.user, parsed.message), ("me", Some("hello world")));
        assert!(parsed.secure && parsed.retain);
        assert!(MqttArguments::from_args(["publish", "host"].into_iter()).is_err());
    }
}
