use embassy_time::{Duration, Timer};
use picoserve::response::StatusCode;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::ota;

use super::CORS_ORIGIN;

// Wraps a response that can optionally trigger a device reboot after the response is sent.
struct MaybeReboot<R> {
    response: R,
    reboot: bool,
}

impl<R: picoserve::response::IntoResponse> picoserve::response::IntoResponse for MaybeReboot<R> {
    async fn write_to<
        Conn: picoserve::io::Read,
        W: picoserve::response::ResponseWriter<Error = Conn::Error>,
    >(
        self,
        connection: picoserve::response::Connection<'_, Conn>,
        response_writer: W,
    ) -> Result<picoserve::ResponseSent, W::Error> {
        let sent = self.response.write_to(connection, response_writer).await?;
        if self.reboot {
            Timer::after(Duration::from_millis(500)).await;
            esp_hal::system::software_reset();
        }
        Ok(sent)
    }
}

/// Extractor that streams the request body (a firmware image) straight into the
/// inactive OTA slot. The whole update happens in `from_request`, where the body
/// reader is available; the outcome is turned into a response by the handler.
pub(crate) struct OtaUpload(Result<(), (StatusCode, &'static str)>);

/// On the 710, refuse disruptive firmware actions while cooking or outside the
/// physical Connect-hold pairing window.
#[cfg(model = "electric_710")]
fn check_firmware_gate() -> Result<(), (StatusCode, &'static str)> {
    let powered = crate::device_state::DEVICE_STATE_CHANGE
        .anon_receiver()
        .try_get()
        .is_some_and(|s| s.power_on);
    if powered {
        return Err((
            StatusCode::CONFLICT,
            "smoker is powered on; turn it off before updating or rebooting",
        ));
    }
    #[cfg(feature = "ble")]
    {
        use core::sync::atomic::Ordering;
        let now = embassy_time::Instant::now().as_secs() as u32;
        if !crate::ble::setup_allowed(now, crate::ble::CONNECT_PRESSED_S.load(Ordering::Relaxed)) {
            return Err((
                StatusCode::FORBIDDEN,
                "hold Connect on the smoker (PAIR) first",
            ));
        }
    }
    Ok(())
}

impl<'r, State> picoserve::extract::FromRequest<'r, State> for OtaUpload {
    type Rejection = core::convert::Infallible;

    async fn from_request<R: picoserve::io::Read>(
        _state: &'r State,
        _request_parts: picoserve::request::RequestParts<'r>,
        request_body: picoserve::request::RequestBody<'r, R>,
    ) -> Result<Self, Self::Rejection> {
        #[cfg(model = "electric_710")]
        if let Err(err) = check_firmware_gate() {
            return Ok(OtaUpload(Err(err)));
        }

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
    OtaUpload(outcome): OtaUpload,
) -> impl picoserve::response::IntoResponse {
    match outcome {
        Ok(()) => MaybeReboot {
            response: picoserve::response::Response::new(
                StatusCode::OK,
                "Firmware updated, rebooting",
            ),
            reboot: true,
        },
        Err((status, msg)) => MaybeReboot {
            response: picoserve::response::Response::new(status, msg),
            reboot: false,
        },
    }
}

pub(crate) async fn handle_reboot_post() -> impl picoserve::response::IntoResponse {
    #[cfg(model = "electric_710")]
    if let Err((status, msg)) = check_firmware_gate() {
        return MaybeReboot {
            response: picoserve::response::Response::new(status, msg).with_headers(CORS_ORIGIN),
            reboot: false,
        };
    }
    MaybeReboot {
        response: picoserve::response::Response::new(StatusCode::OK, "Rebooting")
            .with_headers(CORS_ORIGIN),
        reboot: true,
    }
}

#[cfg(dev_api)]
pub(crate) async fn handle_panic_get() -> &'static str {
    panic!("API Panic")
}
