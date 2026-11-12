use alloc::string::String;
use alloc::sync::Arc;
use alloc::task::Wake;
use core::future::poll_fn;
use core::net::Ipv4Addr;
use core::pin::pin;
use core::sync::atomic::{AtomicU32, Ordering};
use core::task::Poll;
use core::task::{Context, Waker};

use embassy_futures::select::{Either, select};
use embassy_net::{Ipv4Cidr, StackResources, StaticConfigV4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_sync::waitqueue::AtomicWaker;
use embassy_sync::watch::Receiver;
use embassy_time::{Duration, Timer};
use esp_radio::wifi::{
    AuthenticationMethod, Config as WifiConfig, Interfaces, WifiController, ap::AccessPointConfig,
    sta::StationConfig,
};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::{error, info};

use crate::device_config;
//use select_woken::ArmWakers;

pub mod dhcp;
pub mod http;
pub mod l3;
pub mod l4;
pub mod mdns;
//pub mod select_woken;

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

static TASK_WAKER: AtomicWaker = AtomicWaker::new();

struct FutureWake {
    woken: AtomicU32,
}

impl Wake for FutureWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(1, Ordering::Release);
        TASK_WAKER.wake();
    }
}

struct FutureWaker {
    wake: Arc<FutureWake>,
    waker: Waker,
}

impl FutureWaker {
    fn new() -> Self {
        let wake = Arc::new(FutureWake { woken: AtomicU32::new(0) });
        FutureWaker { wake: wake.clone(), waker: Waker::from(wake) }
    }

    fn set_woken(&self) {
        self.wake.woken.store(1, Ordering::Release);
    }

    fn is_woken(&self) -> bool {
        self.wake.woken.swap(0, Ordering::AcqRel) != 0
    }
}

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

    let l3_mdns_waker = FutureWaker::new();
    let l4_waker = FutureWaker::new();
    let http_waker = FutureWaker::new();
    let mode_specific_waker = FutureWaker::new();
    let config_change_waker = FutureWaker::new();

    loop {
        let (device, net_config) = match wifi_config.mode {
            device_config::WifiMode::Station => {
                let client_cfg = WifiConfig::Station(
                    StationConfig::default()
                        .with_ssid(wifi_config.ssid)
                        .with_password(wifi_config.password.into()),
                );
                if controller.set_config(&client_cfg).is_err() {
                    error!("[wifi] Invalid WiFi configuration, falling back to default");
                    wifi_config = device_config::WifiConfig::default(); // Fall back to default network parameters
                    continue;
                }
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
                if controller.set_config(&ap_cfg).is_err() {
                    error!("[wifi] Invalid WiFi configuration, falling back to default");
                    wifi_config = device_config::WifiConfig::default(); // Fall back to default network parameters
                    continue;
                }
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

        let revert_to_default = {
            // All network thread futures
            // l3 and mdns are one arm because they must share a waker: both
            // wait for the stack to get an address, embassy-net keeps a single
            // waker for that, and two different ones would wake each other
            // endlessly.
            let mut l3_mdns = pin!(select(
                l3::run(net_stack, &NETWORK_READY),
                mdns::run(net_stack)
            ));
            let mut l4 = pin!(l4::run(runner));
            let mut http = pin!(http::run(net_stack));
            let mut mode_specific = pin!(async {
                match wifi_config.mode {
                    device_config::WifiMode::AccessPoint => dhcp::run(net_stack, AP_IP).await,
                    device_config::WifiMode::Station => wifi_station_monitor(&mut controller).await,
                };
            });
            let mut config_change = pin!(wait_for_wifi_config_change(&mut config_rx, wifi_config));

            // Mark all futures for waking the first time around
            l3_mdns_waker.set_woken();
            l4_waker.set_woken();
            http_waker.set_woken();
            mode_specific_waker.set_woken();
            config_change_waker.set_woken();

            // Custom future poll function to await on
            poll_fn(|cx| {
                TASK_WAKER.register(cx.waker());
                macro_rules! poll_arm {
                    ($waker:ident, $future:ident, $result:ident) => {
                        if $waker.is_woken()
                            && let Poll::Ready(_) = $future
                                .as_mut()
                                .poll(&mut Context::from_waker(&$waker.waker))
                        {
                            return Poll::Ready($result);
                        }
                    };
                }
                poll_arm!(l3_mdns_waker, l3_mdns, false);
                poll_arm!(l4_waker, l4, false);
                poll_arm!(http_waker, http, false);
                poll_arm!(mode_specific_waker, mode_specific, true);
                poll_arm!(config_change_waker, config_change, false);
                Poll::Pending
            })
            .await
        };

        wifi_config = if revert_to_default {
            // Only reachable via the Station arm's `break` above (AccessPoint's
            // dhcp::run never returns), i.e. a reconnect attempt was exhausted.
            device_config::WifiConfig::default()
        } else {
            config_rx.try_get().unwrap().wifi_config
        };

        info!("[network] Restarting network processes");
    }
}
