//! Sign-in with the user name and the password of a Home Assistant user.
//!
//! The device sends the password one time and gets its own refresh token. Only
//! this token is stored, in the token file, with the prefix `refresh:`. A
//! token without the prefix is a long-lived access token. The device exchanges
//! the refresh token for an access token of 30 minutes, which stays in memory.
//!
//! Home Assistant creates a long-lived access token only over WebSocket, which
//! the HTTP devices do not support.

use crate::error::{Error, Result};
use crate::json::{Kind, Reader, push_string};
use crate::net::{Body, Connector, Endpoint, JSON, Transport, read_body, send, status_error};
use crate::storage::MAXIMUM_TOKEN_LENGTH;
use std::{
    format,
    string::String,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// The name of this application for Home Assistant, which wants a web address
/// and shows it in the list of the refresh tokens of the user. A refresh token
/// works only with the identifier that created it.
const CLIENT_IDENTIFIER: &str = "https://www.xila.dev/";
/// [`CLIENT_IDENTIFIER`] in the body of a form.
const CLIENT_IDENTIFIER_FORM: &str = "https%3A%2F%2Fwww.xila.dev%2F";
/// Marks a refresh token. An access token cannot hold a colon.
const REFRESH_PREFIX: &str = "refresh:";
const FLOW_PATH: &str = "/auth/login_flow";
const TOKEN_PATH: &str = "/auth/token";
const MODULE_FIELD: &str = "multi_factor_auth_module";
const FORM: &str = "application/x-www-form-urlencoded";
/// Longest access token lifetime used, so that a wrong answer cannot
/// overflow the clock.
const MAXIMUM_LIFETIME_SECONDS: f64 = 86_400.0;
/// Longest body of a refused token request that is read.
const MAXIMUM_REFUSAL_LENGTH: usize = 256;

/// What Home Assistant wants after the password or the code.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// The code of the second factor.
    Code,
    /// Nothing: this is the token to store.
    Token(String),
}

/// A sign-in in progress on the server. It ends after 5 minutes.
pub struct Flow {
    identifier: String,
    /// The server that asked for the password or the code. No other server
    /// gets them.
    pub endpoint: Endpoint,
}

impl Flow {
    /// Starts a sign-in with the user accounts of Home Assistant itself.
    pub fn start<C: Connector>(connector: &mut C, endpoint: &Endpoint) -> Result<Self> {
        let body = format!(
            "{{\"client_id\":\"{CLIENT_IDENTIFIER}\",\"handler\":[\"homeassistant\",null],\"redirect_uri\":\"{CLIENT_IDENTIFIER}\"}}"
        );
        let (status, response) = send(connector, endpoint, FLOW_PATH, "", JSON, Some(&body))?;
        match status {
            200 => Ok(Self {
                identifier: checked(parse_answer(response)?.flow)?,
                endpoint: endpoint.clone(),
            }),
            404 => Err(Error::SignInUnavailable),
            status => Err(refusal(status)),
        }
    }

    /// Sends the `username` and the `password`, or the `code` of the second
    /// factor. The flow stays usable after [`Error::WrongCode`].
    pub fn send<C: Connector>(
        &self,
        connector: &mut C,
        access: &mut Access,
        fields: &[(&str, &str)],
    ) -> Result<Step> {
        // An escape uses at most 6 bytes for one: with this capacity the body
        // never moves, so no copy of the password stays behind.
        let length: usize = fields
            .iter()
            .map(|(name, value)| name.len() + 6 * value.len() + 6)
            .sum();
        let mut body = Zeroizing::new(String::with_capacity(length + CLIENT_IDENTIFIER.len() + 16));
        body.push_str("{\"client_id\":");
        push_string(&mut body, CLIENT_IDENTIFIER);
        for (name, value) in fields {
            body.push(',');
            push_string(&mut body, name);
            body.push(':');
            push_string(&mut body, value);
        }
        body.push('}');

        let path = format!("{FLOW_PATH}/{}", self.identifier);
        let (status, response) = send(connector, &self.endpoint, &path, "", JSON, Some(&body))?;
        drop(body);
        match status {
            200 => (),
            404 => return Err(Error::SignInEnded),
            status => return Err(refusal(status)),
        }
        let answer = parse_answer(response)?;
        match (
            answer.kind.as_str(),
            answer.step.as_str(),
            answer.error.as_str(),
        ) {
            ("create_entry", _, _) => {
                let code = checked(answer.result)?;
                let grant = format!("grant_type=authorization_code&code={code}");
                let refresh = access
                    .request(connector, &self.endpoint, &grant)?
                    .ok_or(Error::InvalidResponse)?;
                access.refresh = checked(refresh)?;
                access.retried = false;
                Ok(Step::Token(format!("{REFRESH_PREFIX}{}", access.refresh)))
            }
            ("form", _, "invalid_auth") => Err(Error::WrongPassword),
            ("form", _, "invalid_code") => Err(Error::WrongCode),
            ("form", "mfa", "") => Ok(Step::Code),
            // The user has several second factors. The code of an application
            // needs no message to another device.
            ("form", "select_mfa_module", "") if fields[0].0 != MODULE_FIELD => {
                self.send(connector, access, &[(MODULE_FIELD, "totp")])
            }
            ("abort", _, _) => Err(Error::SignInEnded),
            _ => Err(Error::InvalidResponse),
        }
    }
}

/// The access token that belongs to the stored token, and the refusals of the
/// server. Home Assistant counts each refused request as a failed sign-in, and
/// can ban the address of the device. A refused token thus makes no request
/// until [`Access::retry`].
#[derive(Default)]
pub struct Access {
    refresh: String,
    token: String,
    /// When to get a new access token, `None` without a usable one.
    renewal: Option<Instant>,
    /// The server refused an access token, and the next one is its only retry.
    retried: bool,
    /// The server that refused a stored token, the token and the reason.
    refused: Option<(Endpoint, String, Error)>,
}

impl Access {
    /// The access token of a request, from the `stored` token. It gets a new
    /// one after half of its lifetime, before the server refuses it.
    pub fn bearer<'a, C: Connector>(
        &'a mut self,
        connector: &mut C,
        endpoint: &Endpoint,
        stored: &'a str,
    ) -> Result<&'a str> {
        if let Some(error) = self.refusal(endpoint, stored) {
            return Err(error.clone());
        }
        let Some(refresh) = stored.strip_prefix(REFRESH_PREFIX) else {
            return Ok(stored);
        };
        let valid = self.renewal.is_some_and(|renewal| Instant::now() < renewal);
        if !valid || self.refresh != refresh {
            // An access token that reached its renewal was good.
            self.retried &= self.renewal.is_none() && self.refresh == refresh;
            let grant = format!("grant_type=refresh_token&refresh_token={refresh}");
            if let Err(error) = self.request(connector, endpoint, &grant) {
                if matches!(error, Error::SignInEnded | Error::SignInBlocked) {
                    self.refused = Some((endpoint.clone(), String::from(stored), error.clone()));
                }
                return Err(error);
            }
            self.refresh = String::from(refresh);
        }
        Ok(&self.token)
    }

    /// Records a 401 answer to a request with the access token of `stored`. A
    /// sign-in gets one new access token, because a change of the clock of the
    /// server also ends the present one.
    pub fn refuse(&mut self, endpoint: &Endpoint, stored: &str) {
        self.renewal = None;
        if self.retried || !stored.starts_with(REFRESH_PREFIX) {
            self.refused = Some((endpoint.clone(), String::from(stored), Error::Unauthorized));
        }
        self.retried = true;
    }

    /// Why the server refused the `stored` token, `None` if it did not.
    pub fn refusal(&self, endpoint: &Endpoint, stored: &str) -> Option<&Error> {
        let (server, token, error) = self.refused.as_ref()?;
        (server == endpoint && token == stored).then_some(error)
    }

    /// Permits one new attempt with a refused token.
    pub fn retry(&mut self) {
        self.refused = None;
    }

    /// Gets an access token, and the refresh token when the answer has one.
    fn request<C: Connector>(
        &mut self,
        connector: &mut C,
        endpoint: &Endpoint,
        grant: &str,
    ) -> Result<Option<String>> {
        self.renewal = None;
        let body = format!("{grant}&client_id={CLIENT_IDENTIFIER_FORM}");
        let (status, mut response) = send(connector, endpoint, TOKEN_PATH, "", FORM, Some(&body))?;
        match status {
            200 => (),
            // `invalid_grant` or `invalid_request`. Without them, a proxy
            // refused the request, and the token can still be good.
            400 => {
                let text = read_body(&mut response, MAXIMUM_REFUSAL_LENGTH).unwrap_or_default();
                return Err(if text.contains("\"invalid_") {
                    Error::SignInEnded
                } else {
                    Error::Http(400)
                });
            }
            status => return Err(refusal(status)),
        }
        let (mut token, mut refresh, mut lifetime) = (None, None, None);
        let mut reader = Reader::new(response);
        reader.object(|reader, key| {
            match key {
                "access_token" => token = reader.optional_string(MAXIMUM_TOKEN_LENGTH)?,
                "refresh_token" => refresh = reader.optional_string(MAXIMUM_TOKEN_LENGTH)?,
                "expires_in" => lifetime = reader.optional_number()?,
                _ => reader.skip()?,
            }
            Ok(())
        })?;
        reader.finish()?;
        // The new access token must not go with the old refresh token. A fault
        // before this line keeps the refresh token, and with it `retried`.
        self.refresh.clear();
        self.token = checked(token.unwrap_or_default())?;
        let lifetime = lifetime
            .unwrap_or_default()
            .clamp(0.0, MAXIMUM_LIFETIME_SECONDS);
        self.renewal = Some(Instant::now() + Duration::from_secs(lifetime as u64 / 2));
        Ok(refresh)
    }
}

/// The parts of a sign-in answer that matter here, empty when absent.
#[derive(Default)]
struct Answer {
    kind: String,
    step: String,
    flow: String,
    result: String,
    error: String,
}

fn parse_answer<T: Transport>(body: Body<T>) -> Result<Answer> {
    let mut answer = Answer::default();
    let mut reader = Reader::new(body);
    reader.object(|reader, key| {
        let field = match key {
            "type" => &mut answer.kind,
            "step_id" => &mut answer.step,
            "flow_id" => &mut answer.flow,
            "result" => &mut answer.result,
            "errors" if reader.kind()? == Kind::Object => {
                return reader.object(|reader, key| {
                    if key != "base" {
                        return reader.skip();
                    }
                    answer.error = reader
                        .optional_string(MAXIMUM_TOKEN_LENGTH)?
                        .unwrap_or_default();
                    Ok(())
                });
            }
            _ => return reader.skip(),
        };
        *field = reader
            .optional_string(MAXIMUM_TOKEN_LENGTH)?
            .unwrap_or_default();
        Ok(())
    })?;
    reader.finish()?;
    Ok(answer)
}

/// A value of the server that goes into a path, a form or a header without an
/// escape.
fn checked(value: String) -> Result<String> {
    let valid = !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'));
    if valid {
        Ok(value)
    } else {
        Err(Error::InvalidResponse)
    }
}

/// 403 is a banned address or a user that may not sign in.
fn refusal(status: u16) -> Error {
    match status {
        403 => Error::SignInBlocked,
        status => status_error(status),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{Recorder, endpoint, ok, recorder};

    const STARTED: &str = r#"{"type":"form","flow_id":"f10w","handler":["homeassistant",null],"data_schema":[{"name":"username","required":true,"type":"string"}],"errors":{},"description_placeholders":null,"step_id":"init","last_step":null}"#;
    const SECOND_FACTOR: &str = r#"{"type":"form","flow_id":"f10w","step_id":"mfa","errors":{},"description_placeholders":{"mfa_module_id":"totp"}}"#;
    const FINISHED: &str = r#"{"version":1,"type":"create_entry","flow_id":"f10w","title":"","result":"c0de","description":null}"#;
    const TOKENS: &str = r#"{"access_token":"head.body.sign","token_type":"Bearer","refresh_token":"5ec2e7","expires_in":1800,"ha_auth_provider":"homeassistant"}"#;
    const RENEWED: &str =
        r#"{"access_token":"head.new.sign","token_type":"Bearer","expires_in":1800}"#;

    const BLOCKED: &str = "HTTP/1.1 403 Forbidden\r\n\r\n403: Forbidden";
    /// The answer of Home Assistant for a refresh token that does not exist.
    const ENDED: &str = "HTTP/1.1 400 Bad Request\r\n\r\n{\"error\":\"invalid_grant\"}";
    const STORED: &str = "refresh:5ec2e7";

    fn server(answers: &[&str]) -> Recorder {
        let answers: Vec<String> = answers.iter().map(|answer| ok(answer)).collect();
        recorder(&answers.iter().map(String::as_str).collect::<Vec<_>>())
    }

    fn sign_in(connector: &mut Recorder, access: &mut Access) -> Result<Step> {
        let fields = [("username", "olivia"), ("password", "pass \"word\"")];
        Flow::start(connector, &endpoint())?.send(connector, access, &fields)
    }

    #[test]
    fn password_gives_a_refresh_token_and_an_access_token() {
        let mut connector = server(&[STARTED, FINISHED, TOKENS]);
        let mut access = Access::default();
        let step = sign_in(&mut connector, &mut access).unwrap();
        assert_eq!(step, Step::Token("refresh:5ec2e7".into()));
        // The access token of the sign-in serves the first requests.
        assert_eq!(
            access.bearer(&mut connector, &endpoint(), "refresh:5ec2e7"),
            Ok("head.body.sign")
        );
        for ((_, request), (path, content_type, body)) in connector.requests.iter().zip([
            (
                "/auth/login_flow",
                JSON,
                r#"{"client_id":"https://www.xila.dev/","handler":["homeassistant",null],"redirect_uri":"https://www.xila.dev/"}"#,
            ),
            (
                "/auth/login_flow/f10w",
                JSON,
                r#"{"client_id":"https://www.xila.dev/","username":"olivia","password":"pass \"word\""}"#,
            ),
            (
                "/auth/token",
                FORM,
                "grant_type=authorization_code&code=c0de&client_id=https%3A%2F%2Fwww.xila.dev%2F",
            ),
        ]) {
            assert!(request.starts_with(&format!("POST {path} HTTP/1.1\r\n")), "{request}");
            assert!(!request.contains("Authorization"), "{request}");
            assert!(
                request.ends_with(&format!(
                    "Content-Type: {content_type}\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )),
                "{request}"
            );
        }
        assert_eq!(connector.requests.len(), 3);
    }

    #[test]
    fn second_factor_needs_a_code() {
        let choice = SECOND_FACTOR.replace("\"mfa\"", "\"select_mfa_module\"");
        let wrong =
            SECOND_FACTOR.replace("\"errors\":{}", "\"errors\":{\"base\":\"invalid_code\"}");
        let mut connector = server(&[
            STARTED,
            &choice,
            SECOND_FACTOR,
            &wrong,
            FINISHED,
            TOKENS,
            r#"{"type":"abort","flow_id":"f10w","reason":"too_many_retry"}"#,
        ]);
        let mut access = Access::default();
        let flow = Flow::start(&mut connector, &endpoint()).unwrap();
        assert_eq!(
            flow.send(&mut connector, &mut access, &[("password", "p")]),
            Ok(Step::Code)
        );
        let (_, request) = &connector.requests[2];
        assert!(
            request.ends_with(r#","multi_factor_auth_module":"totp"}"#),
            "{request}"
        );
        for expected in [
            Err(Error::WrongCode),
            Ok(Step::Token("refresh:5ec2e7".into())),
            Err(Error::SignInEnded),
        ] {
            assert_eq!(
                flow.send(&mut connector, &mut access, &[("code", "123456")]),
                expected
            );
        }
        let (_, request) = &connector.requests[3];
        assert!(request.ends_with(r#","code":"123456"}"#), "{request}");
    }

    #[test]
    fn failures_have_their_own_errors_and_give_no_token() {
        let form = |from: &str, to: &str| ok(&STARTED.replace(from, to));
        let started = ok(STARTED);
        let no_refresh_token = ok(&TOKENS.replace("refresh_token", "other"));
        let half = |answer: &str| ok(&answer[..answer.len() - 20]);
        for (answers, expected) in [
            (
                vec![started.clone(), form("{}", r#"{"base":"invalid_auth"}"#)],
                Error::WrongPassword,
            ),
            (
                vec!["HTTP/1.1 404 Not Found\r\n\r\n{}".into()],
                Error::SignInUnavailable,
            ),
            // A banned address, then a user that is not active.
            (vec![BLOCKED.into()], Error::SignInBlocked),
            (vec![started.clone(), BLOCKED.into()], Error::SignInBlocked),
            (
                vec!["HTTP/1.1 502 Bad Gateway\r\n\r\n".into()],
                Error::Http(502),
            ),
            // The server refuses the connection, or closes it too early.
            (vec![], Error::Network),
            (vec![started.clone()], Error::Network),
            (vec![started.clone(), String::new()], Error::InvalidResponse),
            (vec![half(STARTED)], Error::InvalidResponse),
            (
                vec![started.clone(), half(FINISHED)],
                Error::InvalidResponse,
            ),
            (
                vec![started.clone(), ok(FINISHED), half(TOKENS)],
                Error::InvalidResponse,
            ),
            // No refresh token: the access token must not stay.
            (
                vec![started.clone(), ok(FINISHED), no_refresh_token],
                Error::InvalidResponse,
            ),
            (
                vec![form("f10w", &"f".repeat(MAXIMUM_TOKEN_LENGTH + 1))],
                Error::TooLarge,
            ),
            (
                vec![started.clone() + &" ".repeat(2 * 1024 * 1024)],
                Error::TooLarge,
            ),
            // A value that would change the request line.
            (vec![form("f10w", "f/../x")], Error::InvalidResponse),
            (vec![form("f10w", "f\\r\\nX: 1")], Error::InvalidResponse),
        ] {
            let answers: Vec<&str> = answers.iter().map(String::as_str).collect();
            // The access token of another server, from before the sign-in.
            let mut access = Access::default();
            access
                .bearer(&mut server(&[RENEWED]), &endpoint(), STORED)
                .unwrap();
            assert_eq!(sign_in(&mut recorder(&answers), &mut access), Err(expected));
            // It never becomes the access token of the sign-in that failed.
            assert_ne!(
                access.bearer(&mut recorder(&[]), &endpoint(), STORED),
                Ok("head.body.sign")
            );
        }
    }

    #[test]
    fn access_tokens_are_renewed_before_they_expire() {
        let mut access = Access::default();
        let mut connector = server(&[RENEWED]);
        // A long-lived access token needs no request.
        assert_eq!(
            access.bearer(&mut connector, &endpoint(), "head.long.sign"),
            Ok("head.long.sign")
        );
        assert!(connector.requests.is_empty());
        for _ in 0..2 {
            assert_eq!(
                access.bearer(&mut connector, &endpoint(), "refresh:5ec2e7"),
                Ok("head.new.sign")
            );
        }
        assert_eq!(connector.requests.len(), 1);
        assert!(connector.requests[0].1.ends_with(
            "\r\n\r\ngrant_type=refresh_token&refresh_token=5ec2e7&client_id=https%3A%2F%2Fwww.xila.dev%2F"
        ));

        // Another refresh token does not get the access token of the first one.
        let mut connector = server(&[&RENEWED.replace("new", "other")]);
        assert_eq!(
            access.bearer(&mut connector, &endpoint(), "refresh:07e2"),
            Ok("head.other.sign")
        );
    }

    #[test]
    fn a_refused_token_makes_no_request_until_the_retry() {
        for (answer, expected) in [(ENDED, Error::SignInEnded), (BLOCKED, Error::SignInBlocked)] {
            let mut access = Access::default();
            let mut connector = recorder(&[answer, &ok(RENEWED)]);
            for _ in 0..3 {
                assert_eq!(
                    access.bearer(&mut connector, &endpoint(), STORED),
                    Err(expected.clone())
                );
            }
            assert_eq!(connector.requests.len(), 1);
            assert_eq!(access.refusal(&endpoint(), STORED), Some(&expected));
            // Another token is not refused.
            assert_eq!(access.refusal(&endpoint(), "head.long.sign"), None);
            access.retry();
            assert_eq!(
                access.bearer(&mut connector, &endpoint(), STORED),
                Ok("head.new.sign")
            );
        }

        // A long-lived access token has the same state.
        let mut access = Access::default();
        access.refuse(&endpoint(), "head.long.sign");
        let mut offline = recorder(&[]);
        assert_eq!(
            access.bearer(&mut offline, &endpoint(), "head.long.sign"),
            Err(Error::Unauthorized)
        );
        // Another server did not refuse it: the user can correct the address.
        let other = Endpoint::parse("http://other.local:8123").unwrap();
        assert_eq!(
            access.bearer(&mut offline, &other, "head.long.sign"),
            Ok("head.long.sign")
        );
        access.retry();
        assert_eq!(
            access.bearer(&mut offline, &endpoint(), "head.long.sign"),
            Ok("head.long.sign")
        );
        assert!(offline.requests.is_empty());
    }

    #[test]
    fn a_refused_access_token_is_replaced_one_time() {
        const FAULT: &str = "HTTP/1.1 502 Bad Gateway\r\n\r\n";
        let renewed = &*ok(RENEWED);
        // A fault during the renewal does not permit another replacement.
        for answers in [
            vec![renewed, renewed, renewed],
            vec![renewed, FAULT, renewed, renewed],
        ] {
            let mut access = Access::default();
            let mut connector = recorder(&answers);
            access.bearer(&mut connector, &endpoint(), STORED).unwrap();
            access.refuse(&endpoint(), STORED);
            assert_eq!(access.refusal(&endpoint(), STORED), None);
            if answers.contains(&FAULT) {
                assert_eq!(
                    access.bearer(&mut connector, &endpoint(), STORED),
                    Err(Error::Http(502))
                );
            }
            access.bearer(&mut connector, &endpoint(), STORED).unwrap();
            access.refuse(&endpoint(), STORED);
            assert_eq!(
                access.bearer(&mut connector, &endpoint(), STORED),
                Err(Error::Unauthorized)
            );
            assert_eq!(connector.requests.len(), answers.len() - 1);
        }
    }

    #[test]
    fn a_fault_of_the_network_or_of_a_proxy_does_not_refuse_the_token() {
        for (answers, expected) in [
            (vec![], Error::Network),
            (vec!["HTTP/1.1 502 Bad Gateway\r\n\r\n"], Error::Http(502)),
            (
                vec!["HTTP/1.1 400 Bad Request\r\n\r\n400: Bad Request"],
                Error::Http(400),
            ),
        ] {
            let mut access = Access::default();
            assert_eq!(
                access.bearer(&mut recorder(&answers), &endpoint(), STORED),
                Err(expected)
            );
            assert_eq!(access.refusal(&endpoint(), STORED), None);
            assert_eq!(
                access.bearer(&mut server(&[RENEWED]), &endpoint(), STORED),
                Ok("head.new.sign")
            );
        }
    }
}
