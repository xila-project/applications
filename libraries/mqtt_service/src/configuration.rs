//! Readers for the entries of a configuration file. Each error names the entry
//! that is wrong.

use std::{fmt, format, string::String, time::Duration, vec::Vec};
use wasm_response::json::{Reader, Source};

/// The longest name of a device or of a value.
pub const MAXIMUM_NAME_LENGTH: usize = 32;
pub const MAXIMUM_LABEL_LENGTH: usize = 64;
/// The longest host of the broker, and the longest address of another device.
pub const MAXIMUM_ADDRESS_LENGTH: usize = 64;
/// The longest user name and password.
const MAXIMUM_CREDENTIAL_LENGTH: usize = 128;
/// The longest value of an entry with a fixed list of values.
const MAXIMUM_CHOICE_LENGTH: usize = 16;
/// The MQTT device refuses a longer client identifier.
const MAXIMUM_CLIENT_IDENTIFIER_LENGTH: usize = 64;
/// One day.
const MAXIMUM_PERIOD: u32 = 86_400;

/// The entry `broker`.
#[derive(Default)]
pub struct Broker {
    pub host: String,
    pub port: Option<u16>,
    pub secure: bool,
    pub client_identifier: String,
    pub user_name: String,
    pub password: String,
}

/// Without the user name and the password, so that no message can show them.
impl fmt::Debug for Broker {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut fields = formatter.debug_struct("Broker");
        fields.field("host", &self.host).finish_non_exhaustive()
    }
}

/// A wrong entry and the reason.
#[derive(Debug, PartialEq, Eq)]
pub struct Error {
    entry: String,
    problem: String,
}

pub type Result<T> = core::result::Result<T, Error>;
pub type Json<S> = Reader<S, Error>;

impl Error {
    pub fn new(problem: impl Into<String>) -> Self {
        let entry = String::new();
        let problem = problem.into();
        Self { entry, problem }
    }

    /// Adds the entry that contains the wrong one.
    #[must_use]
    pub fn within(mut self, entry: &str) -> Self {
        if !self.entry.is_empty() {
            self.entry.insert_str(0, ", ");
        }
        self.entry.insert_str(0, entry);
        self
    }
}

impl From<wasm_response::Error> for Error {
    fn from(error: wasm_response::Error) -> Self {
        Self::new(match error {
            wasm_response::Error::TooLarge => "the text is too long",
            wasm_response::Error::InvalidResponse => "not valid JSON, or a value of another type",
            _ => "cannot read the file",
        })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.entry.is_empty() {
            return formatter.write_str(&self.problem);
        }
        write!(formatter, "{}: {}", self.entry, self.problem)
    }
}

/// Reads the members of an object. `member` returns `false` for a key that it
/// does not know. An unknown key is an error, because it can be a wrong
/// spelling of an optional one.
pub fn members<S: Source>(
    json: &mut Json<S>,
    mut member: impl FnMut(&mut Json<S>, &str) -> Result<bool>,
) -> Result<()> {
    json.object(|json, key| match member(json, key) {
        Ok(true) => Ok(()),
        Ok(false) => Err(Error::new("unknown key").within(key)),
        Err(error) => Err(error.within(key)),
    })
}

pub fn required<T>(value: Option<T>, key: &str) -> Result<T> {
    value.ok_or_else(|| Error::new("missing").within(key))
}

/// Text without control characters. A value can be empty.
pub fn optional_text<S: Source>(json: &mut Json<S>, limit: usize) -> Result<String> {
    let too_long = Error::from(wasm_response::Error::TooLarge);
    let text = json.string(limit).map_err(|error| {
        if error == too_long {
            return Error::new(format!("use at most {limit} bytes"));
        }
        error
    })?;
    if text.chars().any(char::is_control) {
        return Err(Error::new("a control character is not allowed"));
    }
    Ok(text)
}

pub fn text<S: Source>(json: &mut Json<S>, limit: usize) -> Result<String> {
    let text = optional_text(json, limit)?;
    if text.is_empty() {
        return Err(Error::new("the text is empty"));
    }
    Ok(text)
}

/// One level of a topic. The unique identifiers join the names with `-`, so a
/// name with this character could give the same identifier two times.
pub fn name<S: Source>(json: &mut Json<S>) -> Result<String> {
    let name = text(json, MAXIMUM_NAME_LENGTH)?;
    let is_allowed = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    if !name.bytes().all(is_allowed) {
        return Err(Error::new("use letters, digits and _ only"));
    }
    Ok(name)
}

pub fn boolean<S: Source>(json: &mut Json<S>) -> Result<bool> {
    let value = json.optional_boolean()?;
    value.ok_or_else(|| Error::new("use true or false"))
}

pub fn whole<S: Source>(json: &mut Json<S>, minimum: u32, maximum: u32) -> Result<u32> {
    let number = json.number()?;
    if number.fract() != 0.0 || !(f64::from(minimum)..=f64::from(maximum)).contains(&number) {
        let problem = format!("use a whole number from {minimum} to {maximum}");
        return Err(Error::new(problem));
    }
    Ok(number as u32)
}

/// A time in seconds.
pub fn period<S: Source>(json: &mut Json<S>) -> Result<Duration> {
    let seconds = whole(json, 1, MAXIMUM_PERIOD)?;
    Ok(Duration::from_secs(seconds.into()))
}

pub fn choice<S: Source, T: Copy>(json: &mut Json<S>, choices: &[(&str, T)]) -> Result<T> {
    let text = optional_text(json, MAXIMUM_CHOICE_LENGTH)?;
    if let Some((_, value)) = choices.iter().find(|(name, _)| *name == text) {
        return Ok(*value);
    }
    let names: Vec<_> = choices.iter().map(|(name, _)| *name).collect();
    Err(Error::new(format!("use one of {}", names.join(", "))))
}

/// Reads an array of objects with different names. `read` writes the name of
/// the object to its second argument, so that an error can show it.
pub fn list<S: Source, T>(
    json: &mut Json<S>,
    entry: &str,
    maximum: usize,
    name: fn(&T) -> &str,
    mut read: impl FnMut(&mut Json<S>, &mut String) -> Result<T>,
) -> Result<Vec<T>> {
    let mut items = Vec::<T>::new();
    json.array(|json| {
        let mut found = String::new();
        let result = if items.len() == maximum {
            Err(Error::new(format!("more than {maximum} of them")))
        } else {
            read(json, &mut found)
        };
        let result = result.and_then(|item| {
            if items.iter().any(|other| name(other) == name(&item)) {
                return Err(Error::new("another one has this name"));
            }
            Ok(item)
        });
        match result {
            Ok(item) => items.push(item),
            Err(error) => {
                let number = items.len() + 1;
                return Err(error.within(&if found.is_empty() {
                    format!("{entry} {number}")
                } else {
                    format!("{entry} {number} ({found})")
                }));
            }
        }
        Ok(())
    })?;
    if items.is_empty() {
        return Err(Error::new("the list is empty"));
    }
    Ok(items)
}

impl Broker {
    pub fn read<S: Source>(json: &mut Json<S>) -> Result<Self> {
        let mut broker = Self::default();
        members(json, |json, key| {
            match key {
                "host" => broker.host = text(json, MAXIMUM_ADDRESS_LENGTH)?,
                "port" => broker.port = Some(whole(json, 1, 0xffff)? as u16),
                "secure" => broker.secure = boolean(json)?,
                "client_identifier" => {
                    broker.client_identifier = text(json, MAXIMUM_CLIENT_IDENTIFIER_LENGTH)?;
                }
                "user_name" => broker.user_name = text(json, MAXIMUM_CREDENTIAL_LENGTH)?,
                "password" => broker.password = text(json, MAXIMUM_CREDENTIAL_LENGTH)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        if broker.host.is_empty() {
            return Err(Error::new("missing").within("host"));
        }
        if broker.user_name.is_empty() && !broker.password.is_empty() {
            return Err(Error::new("missing, but there is a password").within("user_name"));
        }
        Ok(broker)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_response::json::SliceSource;

    fn broker(entries: &str) -> Result<Broker> {
        let text = format!("{{{entries}}}");
        Broker::read(&mut Json::new(SliceSource::new(text.as_bytes())))
    }

    #[test]
    fn a_wrong_entry_of_the_broker_has_a_message_with_its_name() {
        let long = |key, length| {
            let start = r#""host": "b", "user_name": "u""#;
            format!(r#"{start}, "{key}": "{:x>length$}""#, "")
        };
        for (entries, expected) in [
            ("", "host: missing"),
            (r#""host": """#, "host: the text is empty"),
            (
                r#""host": "a\nb""#,
                "host: a control character is not allowed",
            ),
            (
                r#""host": "b", "port": 0"#,
                "port: use a whole number from 1 to 65535",
            ),
            (r#""host": "b", "secure": 1"#, "secure: use true or false"),
            (r#""host": "b", "user": "a""#, "user: unknown key"),
            (
                r#""host": "b", "password": "a""#,
                "user_name: missing, but there is a password",
            ),
            (
                &format!(r#""host": "{:x>65}""#, ""),
                "host: use at most 64 bytes",
            ),
            (
                &long("client_identifier", 65),
                "client_identifier: use at most 64 bytes",
            ),
            (&long("password", 129), "password: use at most 128 bytes"),
        ] {
            assert_eq!(broker(entries).unwrap_err().to_string(), expected);
        }
        let longest = broker(&long("client_identifier", 64)).unwrap();
        assert_eq!(longest.client_identifier.len(), 64);
        assert_eq!(broker(&long("password", 128)).unwrap().password.len(), 128);
    }

    #[test]
    fn an_item_of_a_list_has_its_number_and_its_name_in_the_message() {
        let read = |text: &str| {
            let mut json = Json::new(SliceSource::new(text.as_bytes()));
            let item = |json: &mut Json<_>, found: &mut String| {
                members(json, |json, key| {
                    match key {
                        "name" => *found = name(json)?,
                        "kind" => choice(json, &[("a", ()), ("b", ())])?,
                        _ => return Ok(false),
                    }
                    Ok(true)
                })?;
                Ok(found.clone())
            };
            list(&mut json, "item", 2, |item: &String| item, item)
        };
        let (one, two) = (r#"{"name": "x"}"#, r#"{"name": "y"}"#);
        assert_eq!(read(&format!("[{one}, {two}]")).unwrap(), ["x", "y"]);
        for (text, expected) in [
            ("[]".into(), "the list is empty"),
            (
                format!("[{one}, {one}]"),
                "item 2 (x): another one has this name",
            ),
            (
                format!("[{one}, {two}, {one}]"),
                "item 3: more than 2 of them",
            ),
            (
                r#"[{"name": "x", "kind": "c"}]"#.into(),
                "item 1 (x), kind: use one of a, b",
            ),
            (
                r#"[{"name": "x", "kind": "a_long_wrong_kind"}]"#.into(),
                "item 1 (x), kind: use at most 16 bytes",
            ),
            (
                r#"[{"name": "a-b"}]"#.into(),
                "item 1, name: use letters, digits and _ only",
            ),
        ] {
            assert_eq!(read(&text).unwrap_err().to_string(), expected);
        }
    }
}
