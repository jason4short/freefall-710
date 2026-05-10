extern crate alloc;
use embassy_net::{Runner, Stack, StackResources,tcp::TcpSocket};
use embassy_time::{Duration, Timer};
use esp_radio::wifi::{
    Config as WifiConfig, Interface, WifiController, sta::StationConfig
};
use esp_hal::time::{
    Instant as HalInstant,
    Duration as HalDuration
};

#[allow(unused_imports)] // Allow unused log::info import we don't need to add every time for debugging
use log::info;
use static_cell::StaticCell;
use serde::Serialize;
use picoserve::routing::{get, get_service};

use crate::{device_state::{self, DeviceState}, thermistor::degrees_c_to_f};

pub const WIFI_SSID:     &str = env!("DEFAULT_SSID");
pub const WIFI_PASSWORD: &str = env!("DEFAULT_PASSWORD");
pub const MAX_CONNECTIONS: usize = 4;

#[derive(Clone, Serialize)]
pub struct StatusResponse {
    pub current_temp: Option<f32>,
    pub fan_speed: u8,
    pub timer_duration_ms: Option<u64>,
    pub timer_elapsed_ms: u64,
    pub meat_probe_temp: [Option<f32>; 4],
}

#[derive(Clone, Serialize)]
pub struct ConfigResponse {
    pub set_temp: Option<f32>,
    pub set_timer: Option<TimerValue>,
    pub meat_probe_set_temp: [Option<f32>; 4],
}

#[derive(Clone, Serialize)]
pub struct TimerValue {
    pub hours: u64,
    pub minutes: u64,
}

fn build_status_response(state: &DeviceState) -> StatusResponse {
    let (timer_duration_ms, timer_elapsed_ms) = if let Some((dur, start)) = state.timer {
        let elapsed = HalInstant::now() - start;
        (
            Some(dur.as_millis() as u64),
            elapsed.as_millis() as u64
        )
    } else {
        (None, 0)
    };

    StatusResponse {
        current_temp: state.current_temp.map(degrees_c_to_f),
        fan_speed: state.fan_speed,
        timer_duration_ms,
        timer_elapsed_ms,
        meat_probe_temp: [
            state.meat_probe_temp[0].map(degrees_c_to_f),
            state.meat_probe_temp[1].map(degrees_c_to_f),
            state.meat_probe_temp[2].map(degrees_c_to_f),
            state.meat_probe_temp[3].map(degrees_c_to_f),
        ],
    }
}

fn build_config_response(state: &DeviceState) -> ConfigResponse {
    let set_timer = if let Some((dur, _)) = state.timer {
        let hrs = dur.as_hours();
        let mins = (dur - HalDuration::from_hours(hrs)).as_minutes();
        Some(TimerValue {
            hours: hrs,
            minutes: mins,
        })
    } else {
        None
    };

    ConfigResponse {
        set_temp: state.set_temp.map(degrees_c_to_f),
        set_timer,
        meat_probe_set_temp: [
            state.meat_probe_set_temp[0].map(degrees_c_to_f),
            state.meat_probe_set_temp[1].map(degrees_c_to_f),
            state.meat_probe_set_temp[2].map(degrees_c_to_f),
            state.meat_probe_set_temp[3].map(degrees_c_to_f),
        ],
    }
}

async fn handle_status() -> impl picoserve::response::IntoResponse {
    let mut receiver = device_state::DEVICE_STATE_CHANGE.receiver().unwrap();
    let state = receiver.try_get().unwrap_or(DeviceState::idle());

    picoserve::response::Json(build_status_response(&state))
}

async fn handle_config() -> impl picoserve::response::IntoResponse {
    let mut receiver = device_state::DEVICE_STATE_CHANGE.receiver().unwrap();
    let state = receiver.try_get().unwrap_or(DeviceState::idle());

    picoserve::response::Json(build_config_response(&state))
}

#[embassy_executor::task]
pub async fn l2_network_task(mut controller: WifiController<'static>) {
    info!("[wifi] Starting connection task");

    loop {
        let client_cfg = WifiConfig::Station(
            StationConfig::default()
                .with_ssid(WIFI_SSID)
                .with_password(WIFI_PASSWORD.into()),
        );
        controller.set_config(&client_cfg).unwrap();
        info!("[wifi] started, connecting to '{}'", WIFI_SSID);

        match controller.connect_async().await {
            Ok(_) => {
                info!("[wifi] connected! waiting for disconnect");
                // Block here until the link drops
                controller.wait_for_disconnect_async().await.unwrap();
                info!("[wifi] disconnected, reconnecting in 5 s");
                Timer::after(Duration::from_secs(5)).await;
            }
            Err(e) => {
                info!("[wifi] connect error: {:?} - retry in 5 s", e);
                Timer::after(Duration::from_secs(5)).await;
            }
        }
    }
}

pub static RESOURCES: StaticCell<StackResources<MAX_CONNECTIONS>> = StaticCell::new();
pub static STACK: StaticCell<Stack> = StaticCell::new();

#[embassy_executor::task]
pub async fn l3_network_task(net_stack: &'static Stack<'static>) {
    info!("[server] Starting server task");

    loop {
        info!("[server] Waiting for IP address");
        net_stack.wait_config_up().await;
        if let Some(cfg) = net_stack.config_v4() {
            info!("[server] got IP address: {}", cfg.address);
        } else {
            info!("[server] no IPv4 address configured");
        };

        net_stack.wait_config_down().await;
        info!("[server] network went down, retrying in 5 s");
        Timer::after(Duration::from_secs(5)).await;
    }
}

#[embassy_executor::task]
pub async fn l4_network_task(mut runner: Runner<'static, Interface<'static>>) {
    runner.run().await
}

static CONFIG: picoserve::Config = picoserve::Config::const_default().keep_connection_alive();

#[embassy_executor::task(pool_size = MAX_CONNECTIONS)]
pub async fn l7_network_task(net_stack: &'static Stack<'static>) {
    let app = picoserve::Router::new()
        .route("/", get_service(picoserve::response::File::with_content_type_and_headers(
                picoserve::response::File::MIME_HTML,
                include_bytes!(concat!(env!("OUT_DIR"), "/index.min.html.gz")),
                &[("Content-Encoding", "gzip")],
            )))
        .route("/api/status", get(handle_status))
        .route("/api/config", get(handle_config));

    let mut rx_buf  = [0u8; 1536];
    let mut tx_buf  = [0u8; 4096];
    let mut http_buf = [0u8; 2048];

    loop {
        let mut socket = TcpSocket::new(*net_stack, &mut rx_buf, &mut tx_buf);
        socket.set_timeout(Some(Duration::from_secs(10)));

        info!("[http] waiting for connection");
        match socket.accept(80).await {
            Ok(()) => {
                info!("[http] connection from {:?}", socket.remote_endpoint());

                if let Err(e) = picoserve::Server::custom(
                    &app,
                    picoserve::time::EmbassyTimer,
                    &CONFIG,
                    &mut http_buf,
                )
                .serve(socket)
                .await
                {
                    info!("[http] serve error: {:?}", e);
                }
            }
            Err(e) => {
                info!("[http] accept error: {:?}", e);
            }
        }

        Timer::after(Duration::from_millis(10)).await;
    }
}
