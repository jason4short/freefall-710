use core::cell::Cell;

use picoserve::{extract::State, response::StatusCode};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::ota;

use super::CORS_ORIGIN;

/// Extractor that streams the request body (a firmware image) straight into the
/// inactive OTA slot. The whole update happens in `from_request`, where the body
/// reader is available; the outcome is turned into a response by the handler.
pub(crate) struct OtaUpload(Result<(), (StatusCode, &'static str)>);

impl<'r, State> picoserve::extract::FromRequest<'r, State> for OtaUpload {
    type Rejection = core::convert::Infallible;

    async fn from_request<R: picoserve::io::Read>(
        _state: &'r State,
        _request_parts: picoserve::request::RequestParts<'r>,
        request_body: picoserve::request::RequestBody<'r, R>,
    ) -> Result<Self, Self::Rejection> {
        let len = request_body.content_length();
        let reader = request_body.reader();

        let outcome = match ota::OTA.try_lock() {
            Err(_) => Err((StatusCode::CONFLICT, "OTA update already in progress")),
            Ok(mut guard) => match guard.as_mut() {
                None => Err((StatusCode::SERVICE_UNAVAILABLE, "OTA subsystem unavailable")),
                Some(ctx) => match ctx.run_update(reader, len).await {
                    Ok(()) => Ok(()),
                    Err(e) => Err(ota_error_response(e)),
                },
            },
        };
        Ok(OtaUpload(outcome))
    }
}

fn ota_error_response(e: ota::OtaError) -> (StatusCode, &'static str) {
    use ota::OtaError::*;
    match e {
        TooSmall => (StatusCode::BAD_REQUEST, "image too small to be valid"),
        TooLarge => (StatusCode::BAD_REQUEST, "image larger than OTA partition"),
        ShortBody => (
            StatusCode::BAD_REQUEST,
            "upload ended before Content-Length",
        ),
        BadMagic => (
            StatusCode::BAD_REQUEST,
            "not a valid esp32 application image",
        ),
        ShaMismatch => (StatusCode::BAD_REQUEST, "image SHA-256 mismatch"),
        Read => (StatusCode::BAD_REQUEST, "error reading upload"),
        NotConfirmed => (
            StatusCode::CONFLICT,
            "current firmware not yet confirmed; retry after it is committed or rolled back",
        ),
        Flash | Bootloader => (StatusCode::INTERNAL_SERVER_ERROR, "flash error"),
    }
}

pub(crate) async fn handle_ota_post(
    State(reboot_pending): State<&Cell<bool>>,
    OtaUpload(outcome): OtaUpload,
) -> impl picoserve::response::IntoResponse {
    match outcome {
        Ok(()) => {
            reboot_pending.set(true);
            picoserve::response::Response::new(StatusCode::OK, "Firmware updated, rebooting")
        }
        Err((status, msg)) => picoserve::response::Response::new(status, msg),
    }
    .with_headers(CORS_ORIGIN)
}

pub(crate) async fn handle_reboot_post(
    State(reboot_pending): State<&Cell<bool>>,
) -> impl picoserve::response::IntoResponse {
    reboot_pending.set(true);
    picoserve::response::Response::new(StatusCode::OK, "Rebooting").with_headers(CORS_ORIGIN)
}
