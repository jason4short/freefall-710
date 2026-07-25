use alloc::string::String;
use core::net::Ipv4Addr;
use core::pin::pin;

use embassy_futures::select::{Either, Either6, select, select6};
use embassy_net::{Ipv4Cidr, StackResources, StaticConfigV4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_sync::watch::Receiver;
use embassy_time::{Duration, Timer};
use esp_radio::wifi::{
    AuthenticationMethod, Config as WifiConfig, Interfaces, WifiController, ap::AccessPointConfig,
    sta::StationConfig,
};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::device_config;

pub mod dhcp;
pub mod http;
pub mod l3;
pub mod l4;
pub mod mdns;

pub const STATION_CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
pub const STATION_RETRY_DELAY: Duration = Duration::from_secs(5);

// Number of concurrent sockets to support. We need one per supported HTTP connection,
// plus one for the DHCP server and one for the mDNS responder
pub const NUM_SOCKETS: usize = http::MAX_CONNECTIONS + 2;

/// Static IP the device takes on when running as an access point.
pub const AP_IP: Ipv4Addr = Ipv4Addr::new(192, 168, 4, 1);

/// Fires the first time the network stack comes up during this boot, so
/// `ota::boot_check_task` knows it's safe to confirm the running firmware.
pub static NETWORK_READY: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Blocks until a `DEVICE_CONFIG` update arrives whose WiFi configuration
/// differs from the current configuration. Unrelated config edits (mDNS
/// hostname, PID tuning, calibration, etc.) are ignored here
async fn wait_for_wifi_config_change(
    config_rx: &mut Receiver<'_, CriticalSectionRawMutex, device_config::DeviceConfig, 1>,
    wifi_config: device_config::WifiConfig,
) {
    loop {
        let new_config = config_rx.changed().await;
        if (new_config.wifi_config.mode != wifi_config.mode)
            || new_config.wifi_config.ssid != wifi_config.ssid
            || new_config.wifi_config.password != wifi_config.password
        {
            return;
        }
    }
}

/// Try to (re)connect using whatever station credentials are already set on
/// `controller`, retrying with a [`STATION_RETRY_DELAY`] backoff until
/// [`STATION_CONNECT_TIMEOUT`] elapses. Returns whether we ended up connected.
/// Used both for the initial connect at boot and for reconnecting after a
/// disconnect while already running.
async fn wifi_station_connect(controller: &mut WifiController<'static>) -> bool {
    let attempt = async {
        loop {
            match controller.connect_async().await {
                Ok(_) => return,
                Err(e) => {
                    info!("[wifi] connect error: {:?} - retrying", e);
                    Timer::after(STATION_RETRY_DELAY).await;
                }
            }
        }
    };

    match select(attempt, Timer::after(STATION_CONNECT_TIMEOUT)).await {
        Either::First(()) => true,
        Either::Second(_) => false,
    }
}

/// Wifi station connection monitor process. Polls for disconnect and then tries
/// to reconnect until the timeout is reached. When this function returns, it's
/// time to fall back to AP mode
async fn wifi_station_monitor(controller: &mut WifiController<'static>) {
    loop {
        let _ = controller.wait_for_disconnect_async().await;
        info!("[wifi] disconnected, reconnecting");
        if wifi_station_connect(controller).await {
            info!("[wifi] reconnected");
        } else {
            info!(
                "[wifi] couldn't reconnect within {}s, falling back to AP mode",
                STATION_CONNECT_TIMEOUT.as_secs()
            );
            break;
        }
    }
}

/// Owns the WiFi radio and network stack for the device's lifetime.
///
/// Brings networking up per the persisted config: station mode tries to
/// connect, falling back to the device's own access point (locally, without
/// persisting - a later boot will retry station mode fresh) on a connect
/// timeout. Once connected, an ordinary disconnect is not disruptive: we try
/// to reconnect in place for up to `STATION_CONNECT_TIMEOUT` before falling
/// back, without tearing down the running network stack. The stack is only
/// torn down and rebuilt when the WiFi mode/credentials actually change (via
/// `DEVICE_CONFIG`) or when a reconnect attempt is exhausted.
#[embassy_executor::task]
pub async fn network_task(
    mut controller: WifiController<'static>,
    interfaces: Interfaces<'static>,
    seed: u64,
) -> ! {
    let mut config_rx = device_config::DEVICE_CONFIG.receiver().unwrap();
    let mut wifi_config = config_rx.changed().await.wifi_config;

    loop {
        let (device, net_config) = match wifi_config.mode {
            device_config::WifiMode::Station => {
                let client_cfg = WifiConfig::Station(
                    StationConfig::default()
                        .with_ssid(wifi_config.ssid)
                        .with_password(wifi_config.password.into()),
                );
                controller.set_config(&client_cfg).unwrap();
                info!("[wifi] connecting to '{}'", wifi_config.ssid.as_str());

                if !wifi_station_connect(&mut controller).await {
                    info!(
                        "[wifi] couldn't connect within {}s, falling back to AP mode",
                        STATION_CONNECT_TIMEOUT.as_secs()
                    );
                    wifi_config = device_config::WifiConfig::default();
                    continue;
                }
                (
                    interfaces.station,
                    embassy_net::Config::dhcpv4(Default::default()),
                )
            }
            device_config::WifiMode::AccessPoint => {
                let ap_cfg = WifiConfig::AccessPoint(
                    AccessPointConfig::default()
                        .with_ssid(wifi_config.ssid)
                        .with_auth_method(AuthenticationMethod::Wpa2Personal)
                        .with_password(String::from(wifi_config.password)),
                );
                controller.set_config(&ap_cfg).unwrap();
                info!(
                    "[wifi] access point '{}' started on {}",
                    wifi_config.ssid.as_str(),
                    AP_IP
                );
                (
                    interfaces.access_point,
                    embassy_net::Config::ipv4_static(StaticConfigV4 {
                        address: Ipv4Cidr::new(AP_IP, 24),
                        gateway: None,
                        dns_servers: heapless::Vec::new(),
                    }),
                )
            }
        };

        let mut resources = StackResources::<NUM_SOCKETS>::new();
        let (net_stack, runner) = embassy_net::new(device, net_config, &mut resources, seed);

        let result = select6(
            pin!(l3::run(net_stack, &NETWORK_READY)),
            pin!(l4::run(runner)),
            pin!(http::run(net_stack)),
            pin!(async {
                match wifi_config.mode {
                    device_config::WifiMode::AccessPoint => dhcp::run(net_stack, AP_IP).await,
                    device_config::WifiMode::Station => wifi_station_monitor(&mut controller).await,
                };
            }),
            pin!(wait_for_wifi_config_change(&mut config_rx, wifi_config)),
            pin!(mdns::run(net_stack)),
        )
        .await;

        wifi_config = match result {
            // Only reachable via the Station arm's `break` above (AccessPoint's
            // dhcp::run never returns), i.e. a reconnect attempt was exhausted.
            Either6::Fourth(()) => device_config::WifiConfig::default(),
            _ => config_rx.try_get().unwrap().wifi_config,
        };

        info!("[network] Restarting network processes");
    }
}
