use serde::Serialize;

use crate::{adc, thermocouple};

use super::CORS_ORIGIN;

#[derive(Clone, Serialize)]
pub struct ApiRawResponse {
    pub adc_channels: Option<[u16; 7]>,
    pub thermocouple: Option<i32>,
}

pub(crate) async fn handle_raw() -> impl picoserve::response::IntoResponse {
    let response = ApiRawResponse {
        adc_channels: adc::RAW_CHANNELS.lock(|raw| *raw.borrow()),
        thermocouple: thermocouple::RAW_VALUE.lock(|raw| *raw.borrow()),
    };

    picoserve::response::Json(response)
        .into_response()
        .with_headers(CORS_ORIGIN)
}
