use core::cell::{Ref, RefCell};

use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Timer};
use picoserve::extract::State;
use picoserve::response::StatusCode;
use serde::{Serialize, Serializer, ser::SerializeStruct};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::network::l1;

use super::{CORS_ORIGIN, ConnectionState, SerializeRef};

const SCAN_TIMEOUT: Duration = Duration::from_secs(15);

impl Serialize for l1::WifiScanResult {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut s = serializer.serialize_struct("WifiScanResult", 3)?;
        s.serialize_field("ssid", &self.ssid)?;
        s.serialize_field("password_protected", &self.password_protected)?;
        s.serialize_field("signal_strength", &self.signal_strength)?;
        s.end()
    }
}

pub(crate) async fn handle_wifi_scan_get(
    State(scratch): State<&RefCell<ConnectionState>>,
) -> impl picoserve::response::IntoResponse {
    // Only one scan request/response can be in flight at a time; hold the
    // lock for the whole round trip so concurrent callers don't race on the
    // underlying signals.
    let access_points = {
        let _permit = l1::WIFI_SCAN_LOCK.lock().await;
        l1::WIFI_SCAN_REQUEST.reset();
        l1::WIFI_SCAN_RESULT.reset();
        l1::WIFI_SCAN_REQUEST.signal(());

        match select(l1::WIFI_SCAN_RESULT.wait(), Timer::after(SCAN_TIMEOUT)).await {
            Either::First(Ok(scan_result)) => scan_result,
            Either::First(Err(_)) => {
                return Err(picoserve::response::Response::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "WiFi scan failed",
                )
                .with_headers(CORS_ORIGIN));
            }
            Either::Second(_) => {
                return Err(picoserve::response::Response::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "WiFi scan time out",
                )
                .with_headers(CORS_ORIGIN));
            }
        }
    };

    scratch.replace(ConnectionState::WifiScan(access_points));
    let scan_ref = Ref::map(scratch.borrow(), |s| match s {
        ConnectionState::WifiScan(v) => v,
        _ => unreachable!(),
    });

    Ok(picoserve::response::Json(SerializeRef(scan_ref))
        .into_response()
        .with_headers(CORS_ORIGIN))
}
