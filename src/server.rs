extern crate alloc;
use alloc::string::String;
use embassy_net::{IpListenEndpoint, Runner, Stack, StackResources, tcp::TcpSocket};
use embassy_time::{Duration, Timer};
use esp_radio::wifi::{
    Config as WifiConfig, Interface, WifiController, sta::StationConfig
};
use esp_hal::time::{
    Instant as HalInstant,
    Duration as HalDuration
};
use embedded_io_async::Write;

#[allow(unused_imports)] // Allow unused log::info import we don't need to add every time for debugging
use log::info;
use static_cell::StaticCell;

use crate::{device_state::{self, DeviceState}, thermistor::degrees_c_to_f};

pub const WIFI_SSID:     &str = env!("DEFAULT_SSID");
pub const WIFI_PASSWORD: &str = env!("DEFAULT_PASSWORD");
pub const MAX_CONNECTIONS: usize = 4;
const RX_BUF: usize = 1536;
const TX_BUF: usize = 4096;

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

const HTML_TEMPLATE: &str = include_str!("html/index.html");

#[embassy_executor::task(pool_size = MAX_CONNECTIONS)]
pub async fn l7_network_task(net_stack: &'static Stack<'static>) {
    let mut rx_buf  = [0u8; RX_BUF];
    let mut tx_buf  = [0u8; TX_BUF];
    let mut req_buf = [0u8; 1024];
    let mut state_reciever = device_state::DEVICE_STATE_CHANGE.receiver().unwrap();

    loop {
        let mut socket = TcpSocket::new(*net_stack, &mut rx_buf, &mut tx_buf);
        socket.set_timeout(Some(Duration::from_secs(10)));

        info!("[http] waiting for connection");
        if let Err(e) = socket
            .accept(IpListenEndpoint { addr: None, port: 80 })
            .await
        {
            info!("[http] accept error: {:?}", e);
            continue;
        }
        info!("[http] connection from {:?}", socket.remote_endpoint());

        handle_request(&mut socket, &mut req_buf, &state_reciever.try_get().unwrap_or(DeviceState::idle())).await;

        socket.close();
        Timer::after(Duration::from_millis(10)).await;
    }
}

async fn handle_request(socket:  &mut TcpSocket<'_>, req_buf: &mut [u8], state: &DeviceState) {
    // Read until we see the end of HTTP headers
    let mut total = 0usize;
    loop {
        match socket.read(&mut req_buf[total..]).await {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                total += n;
                if req_buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
                if total == req_buf.len() {
                    break;
                }
            }
        }
    }

    let request = core::str::from_utf8(&req_buf[..total]).unwrap_or("");
    let path    = request
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/");

    match path {
        "/" | "/index.html" => {
            let body        = build_html(state);
            let header      = alloc::format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(header.as_bytes()).await;
            let _ = socket.write_all(body.as_bytes()).await;
        }
        "/favicon.ico" => {
            let _ = socket
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .await;
        }
        _ => {
            let body   = "<h1>404 Not Found</h1>";
            let header = alloc::format!(
                "HTTP/1.1 404 Not Found\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(header.as_bytes()).await;
            let _ = socket.write_all(body.as_bytes()).await;
        }
    }
}

fn build_html(state: &DeviceState) -> String {
    let temp = if let Some(cur_temp) = state.current_temp { &alloc::format!("{:02.2}", degrees_c_to_f(cur_temp)) } else { "N/A" };
    let timer = if let Some((dur, start)) = state.timer {
        let time_elapsed = HalInstant::now() - start;
        if time_elapsed < dur {
            let time_remaining = dur - time_elapsed;
            &alloc::format!("{:02}:{:02}",
                time_remaining.as_hours(),
                (time_remaining - HalDuration::from_hours(time_remaining.as_hours())).as_minutes()
            )
        } else { "00:00" }
    } else { "--:--" };
    let fan = if state.fan_speed > 0 { &alloc::format!("{}%", state.fan_speed) } else { "Off" };
    let probe_temp = [
        if let Some(cur_temp) = state.meat_probe_temp[0] { &alloc::format!("{:02.2}", degrees_c_to_f(cur_temp)) } else { "--" },
        if let Some(cur_temp) = state.meat_probe_temp[1] { &alloc::format!("{:02.2}", degrees_c_to_f(cur_temp)) } else { "--" },
        if let Some(cur_temp) = state.meat_probe_temp[2] { &alloc::format!("{:02.2}", degrees_c_to_f(cur_temp)) } else { "--" },
        if let Some(cur_temp) = state.meat_probe_temp[3] { &alloc::format!("{:02.2}", degrees_c_to_f(cur_temp)) } else { "--" },
    ];
    let set_temp = if let Some(set_temp) = state.set_temp { &alloc::format!("{:02.2}", degrees_c_to_f(set_temp)) } else { "--" };
    let set_timer = if let Some((dur, _)) = state.timer {
        &alloc::format!("{:02}:{:02}",
            dur.as_hours(),
            (dur - HalDuration::from_hours(dur.as_hours())).as_minutes()
        )
    } else { "--:--" };
    let probe_set_temp = [
        if let Some(set_temp) = state.meat_probe_set_temp[0] { &alloc::format!("{:02.2}", degrees_c_to_f(set_temp)) } else { "--" },
        if let Some(set_temp) = state.meat_probe_set_temp[1] { &alloc::format!("{:02.2}", degrees_c_to_f(set_temp)) } else { "--" },
        if let Some(set_temp) = state.meat_probe_set_temp[2] { &alloc::format!("{:02.2}", degrees_c_to_f(set_temp)) } else { "--" },
        if let Some(set_temp) = state.meat_probe_set_temp[3] { &alloc::format!("{:02.2}", degrees_c_to_f(set_temp)) } else { "--" },
    ];

    let mut cursor = 0;
    let mut output = String::with_capacity(HTML_TEMPLATE.len() + 512);
    let template = HTML_TEMPLATE;

    // A small helper to append parts of the template and the new value
    let mut push_replacement = |tag: &str, value: &str| {
        if let Some(pos) = template[cursor..].find(tag) {
            output.push_str(&template[cursor..cursor + pos]);
            output.push_str(value);
            cursor += pos + tag.len();
        }
    };

    push_replacement("{{TEMP}}", temp);
    push_replacement("{{TIMER}}", timer);
    push_replacement("{{FAN}}", fan);
    push_replacement("{{PROBE0_TEMP}}", probe_temp[0]);
    push_replacement("{{PROBE1_TEMP}}", probe_temp[1]);
    push_replacement("{{PROBE2_TEMP}}", probe_temp[2]);
    push_replacement("{{PROBE3_TEMP}}", probe_temp[3]);
    push_replacement("{{SET_TEMP}}", set_temp);
    push_replacement("{{SET_TIMER}}", set_timer);
    push_replacement("{{PROBE0_SET_TEMP}}", probe_set_temp[0]);
    push_replacement("{{PROBE1_SET_TEMP}}", probe_set_temp[1]);
    push_replacement("{{PROBE2_SET_TEMP}}", probe_set_temp[2]);
    push_replacement("{{PROBE3_SET_TEMP}}", probe_set_temp[3]);
    output.push_str(&template[cursor..]);
    output
}
