//! Debugging requests of a session: screen capture and input injection.
//!
//! Each request checks its access again, so that a removed marker stops a
//! running session. A screenshot checks it also between bands. It holds one
//! band of rows at a time, never a frame.

use alloc::{
    format,
    string::{String, ToString},
};
use console_protocol::{
    FailureCode, MAXIMUM_DATA, Message,
    debugging::{InputState, PixelFormat, Request, Response, Screenshot},
};
use device::screen::Point;
use embedded_i18n::t;
use graphics::{
    Manager,
    input::{Key, State},
    screenshot::{DEFAULT_SCREEN_CAPTURE_BAND_ROWS, ScreenCaptureFormat},
};

use super::{Failure, Session, session_is_privileged};

/// A screenshot checks its access again after this number of bands: about
/// every 5 seconds for a 320 pixel wide screen at 115200 baud.
const BANDS_PER_ACCESS_CHECK: u16 = 8;

/// The result of a request: an error of the console ends the session.
type Answer = Result<Result<(), String>, Failure>;

impl Session<'_> {
    /// Whether the session user and the parent user are privileged and
    /// root-controlled markers enable transfer and debugging.
    pub(super) async fn debugging_allowed(&self) -> bool {
        session_is_privileged(self.standard, self.task).await
            && crate::is_enabled(self.standard, self.task, crate::Service::Transfer).await
            && crate::is_enabled(self.standard, self.task, crate::Service::Debugging).await
    }

    pub(super) async fn advertise_debugging(
        &self,
        mut welcome: Message<'static>,
    ) -> Message<'static> {
        if let Message::Welcome { services, .. } = &mut welcome {
            services.debugging = self.debugging_allowed().await;
        }
        welcome
    }

    pub(super) async fn debug(&mut self, request: Request<'_>) -> Answer {
        if !self.debugging_allowed().await {
            return Err(denied());
        }
        let manager =
            graphics::try_ffi_manager().ok_or_else(|| failure(graphics::Error::NotAvailable))?;
        match request {
            Request::Screenshot => return self.screenshot(manager).await,
            Request::Resolution => {
                let resolution = manager.get_resolution().await.map_err(failure)?;
                let result = format!(
                    "{{\"width\":{},\"height\":{}}}",
                    resolution.get_x(),
                    resolution.get_y()
                );
                return Ok(self.send_result(&result).await);
            }
            Request::Text { text } => {
                // The input queue can accept a prefix only. The host sends the rest.
                let queued = manager.inject_text_chunk(text).await.map_err(failure)?;
                let result = format!("{{\"queued_bytes\":{queued}}}");
                return Ok(self.send_result(&result).await);
            }
            Request::PointerClick { x, y } => manager.inject_pointer_click(point(x, y)?).await,
            Request::PointerMove { x, y } => manager.inject_pointer_move(point(x, y)?).await,
            Request::PointerButton { state } => {
                manager.inject_pointer_button(input_state(state)).await
            }
            Request::Key { key: name, state } => {
                manager.inject_key(key(name)?, input_state(state)).await
            }
            Request::PressKey { key: name } => manager.inject_key_press(key(name)?).await,
            // Not supported: https://github.com/xila-project/applications/issues/505
            Request::Diagnostics
            | Request::Capabilities
            | Request::UserInterfaceTree { .. }
            | Request::Click(_) => {
                return Err((
                    FailureCode::InvalidRequest,
                    String::from(t!("errors.unsupported_operation")),
                ));
            }
        }
        .map_err(failure)?;
        Ok(self.send(&Message::Done).await)
    }

    /// Send the dimensions, then the RGB565 pixels band by band.
    async fn screenshot(&mut self, manager: &Manager) -> Answer {
        let mut capture = manager
            .begin_screen_capture(
                ScreenCaptureFormat::Rgb565,
                DEFAULT_SCREEN_CAPTURE_BAND_ROWS,
            )
            .await
            .map_err(failure)?;
        let metadata = capture.metadata();
        let header = Response::Screenshot(Screenshot {
            width: metadata.width,
            height: metadata.height,
            format: PixelFormat::Rgb565,
        });
        if let Err(error) = self.send(&Message::DebugResponse(header)).await {
            return Ok(Err(error));
        }
        let mut bands = 0u16;
        while let Some(band) = capture.next_band().await.map_err(failure)? {
            for data in band.chunks(MAXIMUM_DATA) {
                if let Err(error) = self
                    .send(&Message::DebugResponse(Response::Data(data)))
                    .await
                {
                    return Ok(Err(error));
                }
            }
            bands += 1;
            if bands.is_multiple_of(BANDS_PER_ACCESS_CHECK) && !self.debugging_allowed().await {
                return Err(denied());
            }
        }
        Ok(self.send(&Message::Done).await)
    }

    /// Send a JSON result that fits in one frame, then `Done`.
    async fn send_result(&mut self, result: &str) -> Result<(), String> {
        self.send(&Message::DebugResponse(Response::Data(result.as_bytes())))
            .await?;
        self.send(&Message::Done).await
    }
}

fn denied() -> Failure {
    (
        FailureCode::PermissionDenied,
        String::from(t!("errors.debugging_unavailable")),
    )
}

fn failure(error: graphics::Error) -> Failure {
    let code = match error {
        graphics::Error::InvalidParameter => FailureCode::InvalidRequest,
        _ => FailureCode::Failed,
    };
    (code, error.to_string())
}

fn point(x: u16, y: u16) -> Result<Point, Failure> {
    match (i16::try_from(x), i16::try_from(y)) {
        (Ok(x), Ok(y)) => Ok(Point::new(x, y)),
        _ => Err(failure(graphics::Error::InvalidParameter)),
    }
}

fn key(name: &str) -> Result<Key, Failure> {
    key_names::parse_key(name).ok_or_else(|| {
        (
            FailureCode::InvalidRequest,
            String::from(t!("errors.unsupported_key")),
        )
    })
}

fn input_state(state: InputState) -> State {
    match state {
        InputState::Pressed => State::Pressed,
        InputState::Released => State::Released,
    }
}
