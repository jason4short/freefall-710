//! BLE setup for the 710: WiFi provisioning from the phone.
//!
//! One GATT service ("FreeFall setup"). The phone writes the network name and
//! password, then writes 1 to `apply`. The settings are only applied within
//! [`SETUP_WINDOW`] of a press of the Connect key on the smoker, so nobody in
//! Bluetooth range can repoint it unseen. `status` (read, notify) reports what
//! happened as short text.
//!
//! UUIDs: service `f00df710-0000-4c6f-9e1e-6d6173746572`, characteristics
//! `...0001` ssid, `...0002` password (write only), `...0003` apply, `...0004` status,
//! `...0005` MQTT broker `a.b.c.d[:port]`, `...0006` MQTT user, `...0007` MQTT
//! password (write only). Apply changes WiFi if an ssid was written and the broker
//! if a host was written; either can be sent alone.

use core::sync::atomic::{AtomicU32, Ordering};

use bt_hci::controller::ExternalController;
// trouble-host 0.6 and its macros use embassy-sync 0.7 by the name `embassy_sync`;
// shadow the crate's own 0.8 here so the generated code resolves to 0.7.
use embassy_sync_07 as embassy_sync;
use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Instant, Timer};
use esp_radio::ble::controller::BleConnector;
use log::{info, warn};
use trouble_host::prelude::*;

use crate::device_config::{self, MqttBroker, WifiConfig, WifiMode};

/// How long after a Connect key press the phone may apply new settings.
pub const SETUP_WINDOW: Duration = Duration::from_secs(5 * 60);

/// When the Connect key was last pressed (seconds since boot), 0 = never.
pub static CONNECT_PRESSED_S: AtomicU32 = AtomicU32::new(0);

const CONNECTIONS_MAX: usize = 1;
const L2CAP_CHANNELS_MAX: usize = 2;

#[gatt_server(mutex_type = embassy_sync::blocking_mutex::raw::NoopRawMutex)]
struct Server {
    setup: SetupService,
}

#[gatt_service(uuid = "f00df710-0000-4c6f-9e1e-6d6173746572")]
struct SetupService {
    #[characteristic(uuid = "f00df710-0001-4c6f-9e1e-6d6173746572", read, write)]
    ssid: heapless::Vec<u8, 32>,
    #[characteristic(uuid = "f00df710-0002-4c6f-9e1e-6d6173746572", write)]
    password: heapless::Vec<u8, 64>,
    #[characteristic(uuid = "f00df710-0003-4c6f-9e1e-6d6173746572", write)]
    apply: u8,
    #[characteristic(uuid = "f00df710-0004-4c6f-9e1e-6d6173746572", read, notify)]
    status: heapless::Vec<u8, 64>,
    #[characteristic(uuid = "f00df710-0005-4c6f-9e1e-6d6173746572", read, write)]
    mqtt_host: heapless::Vec<u8, 32>,
    #[characteristic(uuid = "f00df710-0006-4c6f-9e1e-6d6173746572", read, write)]
    mqtt_user: heapless::Vec<u8, 32>,
    #[characteristic(uuid = "f00df710-0007-4c6f-9e1e-6d6173746572", write)]
    mqtt_password: heapless::Vec<u8, 64>,
}

fn text<const N: usize>(s: &str) -> heapless::Vec<u8, N> {
    heapless::Vec::from_slice(&s.as_bytes()[..s.len().min(N)]).unwrap_or_default()
}

/// Whether the Connect key was pressed recently enough to allow setup.
pub fn setup_allowed(now_s: u32, pressed_s: u32) -> bool {
    pressed_s != 0 && now_s.saturating_sub(pressed_s) as u64 <= SETUP_WINDOW.as_secs()
}

/// Checks the written values and builds the new WiFi settings, or says why not.
pub fn new_wifi(ssid: &[u8], password: &[u8]) -> Result<WifiConfig, &'static str> {
    let ssid = core::str::from_utf8(ssid).map_err(|_| "ssid not utf-8")?;
    let password = core::str::from_utf8(password).map_err(|_| "password not utf-8")?;
    WifiConfig::new(WifiMode::Station, ssid, password)
}

/// Parses `a.b.c.d[:port]` plus user and password into broker settings.
pub fn new_broker(host: &[u8], user: &[u8], password: &[u8]) -> Result<MqttBroker, &'static str> {
    let host = core::str::from_utf8(host).map_err(|_| "broker not utf-8")?;
    let (addr, port) = match host.split_once(':') {
        Some((a, p)) => (a, p.parse().map_err(|_| "bad broker port")?),
        None => (host, 1883),
    };
    let user = core::str::from_utf8(user).map_err(|_| "user not utf-8")?;
    let password = core::str::from_utf8(password).map_err(|_| "password not utf-8")?;
    MqttBroker::new(addr, port, user, password)
}

async fn apply(server: &Server<'_>) -> &'static str {
    if !setup_allowed(Instant::now().as_secs() as u32, CONNECT_PRESSED_S.load(Ordering::Relaxed)) {
        return "press Connect on the smoker, then apply";
    }
    let ssid = server.get(&server.setup.ssid).unwrap_or_default();
    let password = server.get(&server.setup.password).unwrap_or_default();
    let host = server.get(&server.setup.mqtt_host).unwrap_or_default();
    let Some(mut config) = device_config::DEVICE_CONFIG.anon_receiver().try_get() else {
        return "config not ready";
    };
    if ssid.is_empty() && host.is_empty() {
        return "nothing to apply: write ssid and/or broker first";
    }
    if !ssid.is_empty() {
        config.wifi_config = match new_wifi(&ssid, &password) {
            Ok(w) => w,
            Err(e) => return e,
        };
    }
    if !host.is_empty() {
        let user = server.get(&server.setup.mqtt_user).unwrap_or_default();
        let mqtt_password = server.get(&server.setup.mqtt_password).unwrap_or_default();
        config.mqtt = match new_broker(&host, &user, &mqtt_password) {
            Ok(b) => b,
            Err(e) => return e,
        };
    }
    crate::network::http::config::DEVICE_CONFIG_UPDATE.dyn_sender().send(config).await;
    // Don't keep passwords readable in the GATT table.
    let _ = server.set(&server.setup.password, &heapless::Vec::new());
    let _ = server.set(&server.setup.mqtt_password, &heapless::Vec::new());
    info!("[ble] new settings applied");
    "applied; joining network"
}

async fn serve(server: &Server<'_>, conn: &GattConnection<'_, '_, DefaultPacketPool>) {
    loop {
        match conn.next().await {
            GattConnectionEvent::Disconnected { reason } => {
                info!("[ble] disconnected: {:?}", reason);
                return;
            }
            GattConnectionEvent::Gatt { event } => {
                let applied = matches!(&event, GattEvent::Write(w) if w.handle() == server.setup.apply.handle);
                match event.accept() {
                    Ok(reply) => reply.send().await,
                    Err(e) => warn!("[ble] reply failed: {:?}", e),
                }
                if applied && server.get(&server.setup.apply).unwrap_or(0) == 2 {
                    // Reconnect: rebuild the network with the current settings.
                    crate::network::l1::NETWORK_KICK.signal(());
                    let status = text("reconnecting");
                    let _ = server.set(&server.setup.status, &status);
                    let _ = server.setup.status.notify(conn, &status).await;
                }
                if applied && server.get(&server.setup.apply).unwrap_or(0) == 1 {
                    let result = apply(server).await;
                    let status = text(result);
                    let _ = server.set(&server.setup.status, &status);
                    let _ = server.setup.status.notify(conn, &status).await;
                }
            }
            _ => {}
        }
    }
}

#[embassy_executor::task]
pub async fn ble_task(connector: BleConnector<'static>) {
    let controller: ExternalController<_, 20> = ExternalController::new(connector);
    // On the heap: static RAM is full on the ESP32 once WiFi and BLE are both in.
    let resources: &'static mut HostResources<DefaultPacketPool, CONNECTIONS_MAX, L2CAP_CHANNELS_MAX> =
        alloc::boxed::Box::leak(alloc::boxed::Box::new(HostResources::new()));
    let mac = esp_hal::efuse::base_mac_address();
    let m = mac.as_bytes();
    let address = Address::random([m[5], m[4], m[3], m[2], m[1], m[0] | 0xc0]);
    let stack = trouble_host::new(controller, resources).set_random_address(address);
    let Host { mut peripheral, mut runner, .. } = stack.build();

    let mut name: heapless::String<20> = heapless::String::new();
    let _ = core::fmt::write(&mut name, format_args!("FreeFall710-{:02X}{:02X}", m[4], m[5]));
    let server = match Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name: &name,
        appearance: &appearance::UNKNOWN,
    })) {
        Ok(s) => s,
        Err(e) => {
            warn!("[ble] GATT setup failed: {:?}", e);
            return;
        }
    };
    let _ = server.set(&server.setup.status, &text("ready; hold Connect on the smoker"));
    let window_open = || setup_allowed(Instant::now().as_secs() as u32, CONNECT_PRESSED_S.load(Ordering::Relaxed));

    let _ = select(
        async {
            loop {
                if let Err(e) = runner.run().await {
                    warn!("[ble] host stopped: {:?}", e);
                    Timer::after(Duration::from_secs(1)).await;
                }
            }
        },
        async {
            let mut adv = [0u8; 31];
            let len = AdStructure::encode_slice(
                &[
                    AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
                    AdStructure::CompleteLocalName(name.as_bytes()),
                ],
                &mut adv,
            )
            .unwrap_or(0);
            loop {
                // Advertise only during the setup window (5 min after a 3 s Connect
                // hold): BLE shares the radio with WiFi, and constant advertising
                // costs WiFi airtime; it also hides the setup service otherwise.
                while !window_open() {
                    Timer::after(Duration::from_secs(1)).await;
                }
                info!("[ble] setup window open, advertising");
                let advertiser = match peripheral
                    .advertise(
                        &Default::default(),
                        Advertisement::ConnectableScannableUndirected { adv_data: &adv[..len], scan_data: &[] },
                    )
                    .await
                {
                    Ok(a) => a,
                    Err(e) => {
                        warn!("[ble] advertise failed: {:?}", e);
                        Timer::after(Duration::from_secs(5)).await;
                        continue;
                    }
                };
                let closed = async {
                    while window_open() {
                        Timer::after(Duration::from_secs(1)).await;
                    }
                };
                match select(advertiser.accept(), closed).await {
                    Either::First(accepted) => match accepted.and_then(|c| c.with_attribute_server(&server)) {
                        Ok(conn) => {
                            info!("[ble] connected");
                            serve(&server, &conn).await;
                        }
                        Err(e) => warn!("[ble] accept failed: {:?}", e),
                    },
                    // Dropping the advertiser stops advertising.
                    Either::Second(()) => info!("[ble] setup window closed, advertising stopped"),
                }
            }
        },
    )
    .await;
}
