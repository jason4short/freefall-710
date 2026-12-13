use alloc::vec;
use core::cell::RefCell;
use core::pin::pin;

use heapless::Vec as HeaplessVec;

use embassy_net::{Stack, tcp::Error as TcpError, tcp::TcpSocket};
use embassy_time::Duration;
use picoserve::{
    Error as ServerError,
    response::StatusCode,
    routing::{get, get_service, post},
};

use serde::{Deserialize, Deserializer};

use crate::network::l1;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

pub mod config;
pub mod control;
pub mod firmware;
pub mod history;
pub mod raw;
pub mod status;
pub mod wifi_scan;

// Serde field wrapper type to differentiate betwwen a JSON field being missing
// versus being null.
#[derive(Clone, Debug, Default)]
enum OptionalField<T> {
    #[default]
    Missing,
    Null,
    Value(T),
}

impl<T> From<Option<T>> for OptionalField<T> {
    fn from(opt: Option<T>) -> OptionalField<T> {
        match opt {
            Some(v) => OptionalField::Value(v),
            None => OptionalField::Null,
        }
    }
}

impl<'de, T> Deserialize<'de> for OptionalField<T>
where
    T: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Option::deserialize(deserializer).map(Into::into)
    }
}

// Wrapper type around a reference to allow `picoserve::response::Json` to
// serialize it. Functionally this just dereferences the value before
// calling serialize. Used by the http endpoints.
pub(crate) struct SerializeRef<'a, T: serde::Serialize>(pub core::cell::Ref<'a, T>);

impl<T: serde::Serialize> serde::Serialize for SerializeRef<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (*self.0).serialize(serializer)
    }
}

// Cross-origin API access is disabled by default: no CORS headers are sent, so browsers only allow
// the web app served by the device itself to use the API. Setting the FREEFALL_CORS_ALLOW_ORIGIN
// environment variable at compile time additionally allows the origin it names. The value is sent
// verbatim as `Access-Control-Allow-Origin`, so it is either a single origin (for example
// `http://localhost:8000`), or `*` to allow any host.
const CORS_ALLOW_ORIGIN: Option<&str> = match option_env!("FREEFALL_CORS_ALLOW_ORIGIN") {
    Some(origin) if !origin.is_empty() => Some(origin),
    _ => None,
};
const CORS_ORIGIN: Option<(&str, &str)> = match CORS_ALLOW_ORIGIN {
    Some(origin) => Some(("Access-Control-Allow-Origin", origin)),
    None => None,
};
const CORS_PREFLIGHT: Option<[(&str, &str); 4]> = match CORS_ALLOW_ORIGIN {
    Some(origin) => Some([
        ("Access-Control-Allow-Origin", origin),
        ("Access-Control-Allow-Methods", "GET, POST, OPTIONS"),
        ("Access-Control-Allow-Headers", "content-type"),
        ("Access-Control-Max-Age", "86400"),
    ]),
    None => None,
};

// Number of concurrent HTTP connections supported, each one needs it's own "thread"
// 710: each connection holds ~5 KB of heap; with WiFi + BLE the heap ran ~89 %
// full and WiFi dropped out twice in the first installed hour. Three is plenty
// for the app plus an update.
#[cfg(not(model = "electric_710"))]
pub const MAX_CONNECTIONS: usize = 6;
#[cfg(model = "electric_710")]
pub const MAX_CONNECTIONS: usize = 3;

static CONFIG: picoserve::Config = picoserve::Config::new(picoserve::Timeouts {
    start_read_request: Duration::from_secs(5),
    persistent_start_read_request: Duration::from_millis(500),
    // OTA uploads stream a full firmware image to flash (upload + erase + write + SHA verify),
    // which can take well over a minute. This timeout covers the entire request body read,
    // so it must be long enough for the slowest plausible OTA transfer.
    // The 710 sits on a weak link (-75 to -85 dBm on the bench measured ~10 KB/s, so
    // a 1.27 MB image takes ~2 min); give it 10.
    read_request: Duration::from_secs(if cfg!(model = "electric_710") { 600 } else { 120 }),
    write: Duration::from_secs(5),
})
.keep_connection_alive();
static INDEX_HTML: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/index.min.html.gz"));

/// POST /api/pid: PID gains, as MQTT `set/pid` (710 heater).
#[cfg(model = "electric_710")]
async fn handle_pid_post(body: heapless::Vec<u8, 256>) -> impl picoserve::response::IntoResponse {
    let (ok, ack) = crate::network::mqtt::pid_command(&body);
    // picoserve's alloc feature is off, so hand it a fixed-size string (acks are short).
    let mut text = heapless::String::<128>::new();
    let _ = text.push_str(&ack);
    picoserve::response::Response::new(if ok { StatusCode::OK } else { StatusCode::BAD_REQUEST }, text)
        .with_headers(CORS_ORIGIN)
}

/// POST /api/probe_cal: probe calibration, as MQTT `set/probe_cal` (710).
#[cfg(model = "electric_710")]
async fn handle_probe_cal_post(body: heapless::Vec<u8, 256>) -> impl picoserve::response::IntoResponse {
    let (ok, ack) = crate::network::mqtt::probe_cal_command(&body).await;
    let mut text = heapless::String::<128>::new();
    let _ = text.push_str(&ack);
    picoserve::response::Response::new(if ok { StatusCode::OK } else { StatusCode::BAD_REQUEST }, text)
        .with_headers(CORS_ORIGIN)
}

/// POST /api/broker `{"host":"a.b.c.d","port":1883,"user":"..","password":".."}`: the
/// network twin of the BLE broker setup, with the same rule (only within the setup
/// window a Connect hold opens), for when BLE isn't reachable.
#[cfg(all(model = "electric_710", feature = "ble"))]
#[derive(Deserialize)]
struct ApiBrokerRequest {
    host: alloc::string::String,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    user: alloc::string::String,
    #[serde(default)]
    password: alloc::string::String,
}

#[cfg(all(model = "electric_710", feature = "ble"))]
async fn handle_broker_post(
    picoserve::extract::Json(req): picoserve::extract::Json<ApiBrokerRequest>,
) -> impl picoserve::response::IntoResponse {
    use core::sync::atomic::Ordering;
    let now = embassy_time::Instant::now().as_secs() as u32;
    if !crate::ble::setup_allowed(now, crate::ble::CONNECT_PRESSED_S.load(Ordering::Relaxed)) {
        return picoserve::response::Response::new(
            StatusCode::FORBIDDEN,
            "hold Connect on the smoker (PAIR) first",
        )
        .with_headers(CORS_ORIGIN);
    }
    let host = alloc::format!("{}:{}", req.host, req.port.unwrap_or(1883));
    let broker = match crate::ble::new_broker(host.as_bytes(), req.user.as_bytes(), req.password.as_bytes()) {
        Ok(b) => b,
        Err(e) => return picoserve::response::Response::new(StatusCode::BAD_REQUEST, e).with_headers(CORS_ORIGIN),
    };
    let Some(mut config) = crate::device_config::DEVICE_CONFIG.anon_receiver().try_get() else {
        return picoserve::response::Response::new(StatusCode::SERVICE_UNAVAILABLE, "config not ready")
            .with_headers(CORS_ORIGIN);
    };
    config.mqtt = broker;
    config::DEVICE_CONFIG_UPDATE.dyn_sender().send(config).await;
    info!("[http] new MQTT broker {}", req.host.as_str());
    picoserve::response::Response::new(StatusCode::OK, "applied").with_headers(CORS_ORIGIN)
}

async fn handle_options() -> impl picoserve::response::IntoResponse {
    picoserve::response::Response::empty(StatusCode::OK).with_headers(CORS_PREFLIGHT)
}

// Connection thread local storage buffer that is passed as reference to handlers.
pub(crate) enum ConnectionState {
    Empty,
    Status(status::ApiStatusResponse),
    Control(control::ApiControlResponse),
    Config(config::ApiDeviceConfig),
    WifiScan(HeaplessVec<l1::WifiScanResult, { l1::WIFI_SCAN_MAX_RESULTS }>),
}

#[cfg(model = "electric_710")]
pub async fn run(net_stack: Stack<'_>) {
    const _: () = assert!(
        MAX_CONNECTIONS == 3,
        "Update the pinned locals below to match MAX_CONNECTIONS"
    );
    embassy_futures::join::join_array([
        pin!(serve_connection(net_stack)),
        pin!(serve_connection(net_stack)),
        pin!(serve_connection(net_stack)),
    ])
    .await;
}

#[cfg(not(model = "electric_710"))]
pub async fn run(net_stack: Stack<'_>) {
    const _: () = assert!(
        MAX_CONNECTIONS == 6,
        "Update the pinned locals below to match MAX_CONNECTIONS"
    );
    embassy_futures::join::join_array([
        pin!(serve_connection(net_stack)),
        pin!(serve_connection(net_stack)),
        pin!(serve_connection(net_stack)),
        pin!(serve_connection(net_stack)),
        pin!(serve_connection(net_stack)),
        pin!(serve_connection(net_stack)),
    ])
    .await;
}

// Single connection HTTP server process. Run as many instances in paralllel as
// supported connections
async fn serve_connection(net_stack: Stack<'_>) {
    let conn_state: RefCell<ConnectionState> = RefCell::new(ConnectionState::Empty);

    let app = picoserve::Router::new()
        .route(
            "/",
            get_service(picoserve::response::File::with_content_type_and_headers(
                picoserve::response::File::MIME_HTML,
                INDEX_HTML,
                &[("Content-Encoding", "gzip")],
            )),
        )
        .route(
            "/api/status",
            get::<&RefCell<ConnectionState>, (), _, _>(status::handle_status),
        )
        .route(
            "/api/history",
            get::<&RefCell<ConnectionState>, (), _, _>(history::handle_history),
        )
        .route(
            "/api/raw",
            get::<&RefCell<ConnectionState>, (), _, _>(raw::handle_raw),
        )
        .route(
            "/api/control",
            get::<&RefCell<ConnectionState>, (), _, _>(control::handle_control_get)
                .post(control::handle_control_post)
                .options(handle_options),
        )
        .route(
            "/api/config",
            get::<&RefCell<ConnectionState>, (), _, _>(config::handle_config_get)
                .post(config::handle_config_post)
                .options(handle_options),
        )
        .route(
            "/api/ota",
            post::<&RefCell<ConnectionState>, (), _, _>(firmware::handle_ota_post)
                .options(handle_options),
        )
        .route(
            "/api/reboot",
            post::<&RefCell<ConnectionState>, (), _, _>(firmware::handle_reboot_post)
                .options(handle_options),
        )
        .route(
            "/api/wifi_scan",
            get::<&RefCell<ConnectionState>, (), _, _>(wifi_scan::handle_wifi_scan_get),
        );
    #[cfg(all(model = "electric_710", feature = "ble"))]
    let app = app.route(
        "/api/broker",
        post::<&RefCell<ConnectionState>, (), _, _>(handle_broker_post).options(handle_options),
    );
    #[cfg(model = "electric_710")]
    let app = app.route(
        "/api/pid",
        post::<&RefCell<ConnectionState>, (), _, _>(handle_pid_post).options(handle_options),
    );
    #[cfg(model = "electric_710")]
    let app = app.route(
        "/api/probe_cal",
        post::<&RefCell<ConnectionState>, (), _, _>(handle_probe_cal_post).options(handle_options),
    );
    #[cfg(dev_api)]
    let app = app.route(
        "/api/panic",
        get::<&RefCell<ConnectionState>, (), _, _>(firmware::handle_panic_get),
    );
    let app = app.with_state(&conn_state);

    // Connection buffers are heap allocated. This should be okay because they are a fixed size and
    // number of instances that are allocated when the network stack starts. So if this over-subscribes
    // the heap we will see it immediately.
    let mut rx_buf = vec![0u8; 1536];
    let mut tx_buf = vec![0u8; 1536];
    let mut http_buf = vec![0u8; 2048];

    loop {
        let mut socket = TcpSocket::new(net_stack, &mut rx_buf, &mut tx_buf);
        socket.set_timeout(Some(Duration::from_secs(150)));

        match socket.accept(80).await {
            Ok(()) => {
                match picoserve::Server::custom(
                    &app,
                    picoserve::time::EmbassyTimer,
                    &CONFIG,
                    &mut http_buf,
                )
                .serve(socket)
                .await
                {
                    Ok(_) => {}
                    Err(ServerError::Read(TcpError::ConnectionReset)) => {}
                    Err(ServerError::ReadTimeout(_)) => {} // keep-alive idle close
                    Err(ServerError::WriteTimeout(_)) => {} // TCP shutdown flush
                    Err(e) => {
                        info!("[http] serve error: {:?}", e);
                    }
                }
            }
            Err(e) => {
                info!("[http] accept error: {:?}", e);
            }
        }
    }
}
