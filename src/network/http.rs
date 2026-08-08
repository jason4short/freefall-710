use alloc::vec;
use core::pin::pin;

use embassy_net::{Stack, tcp::Error as TcpError, tcp::TcpSocket};
use embassy_time::{Duration, Timer};
use picoserve::{
    Error as ServerError,
    response::StatusCode,
    routing::{get, get_service, post},
};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

pub mod config;
pub mod control;
pub mod firmware;
pub mod history;
pub mod status;

const CORS_ORIGIN: (&str, &str) = ("Access-Control-Allow-Origin", "*");
const CORS_PREFLIGHT: &[(&str, &str)] = &[
    ("Access-Control-Allow-Origin", "*"),
    ("Access-Control-Allow-Methods", "GET, POST, OPTIONS"),
    ("Access-Control-Allow-Headers", "content-type"),
    ("Access-Control-Max-Age", "86400"),
];

// Number of concurrent HTTP connections supported, each one needs it's own "thread"
pub const MAX_CONNECTIONS: usize = 3;

static CONFIG: picoserve::Config = picoserve::Config::new(picoserve::Timeouts {
    start_read_request: Duration::from_secs(5),
    persistent_start_read_request: Duration::from_millis(500),
    // OTA uploads stream a full firmware image to flash (upload + erase + write + SHA verify),
    // which can take well over a minute. This timeout covers the entire request body read,
    // so it must be long enough for the slowest plausible OTA transfer.
    read_request: Duration::from_secs(120),
    write: Duration::from_secs(5),
})
.keep_connection_alive();
static INDEX_HTML: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/index.min.html.gz"));

async fn handle_options() -> impl picoserve::response::IntoResponse {
    picoserve::response::Response::empty(StatusCode::OK).with_headers(CORS_PREFLIGHT)
}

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

// Single connection HTTP server process. Run as many instances in paralllel as
// supported connections
async fn serve_connection(net_stack: Stack<'_>) {
    let reboot_pending: Cell<bool> = Cell::new(false);

    let app = picoserve::Router::new()
        .route(
            "/",
            get_service(picoserve::response::File::with_content_type_and_headers(
                picoserve::response::File::MIME_HTML,
                INDEX_HTML,
                &[
                    ("Content-Encoding", "gzip"),
                    ("Access-Control-Allow-Origin", "*"),
                ],
            )),
        )
        .route("/api/status", get(status::handle_status))
        .route("/api/history", get(history::handle_history))
        .route(
            "/api/control",
            get(control::handle_control_get)
                .post(control::handle_control_post)
                .options(handle_options),
        )
        .route(
            "/api/config",
            get(config::handle_config_get)
                .post(config::handle_config_post)
                .options(handle_options),
        )
        .route(
            "/api/ota",
            post(firmware::handle_ota_post).options(handle_options),
        )
        .route(
            "/api/reboot",
            post(firmware::handle_reboot_post).options(handle_options),
        )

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

        // If we've just done a OTA update, issue a reboot from the thread that handled the OTA request
        if reboot_pending.get() {
            Timer::after(Duration::from_millis(500)).await;
            esp_hal::system::software_reset();
        }
    }
}
