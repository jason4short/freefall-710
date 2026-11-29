use alloc::sync::Arc;
use alloc::task::Wake;
use core::future::poll_fn;
use core::pin::pin;
use core::sync::atomic::{AtomicU32, Ordering};
use core::task::Poll;
use core::task::{Context, Waker};

use embassy_futures::select::select;
use embassy_net::StackResources;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_sync::waitqueue::AtomicWaker;
use esp_radio::wifi::{Interfaces, WifiController};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::{error, info};

use crate::device_config;
//use select_woken::ArmWakers;

pub mod dhcp;
pub mod diag;
pub mod http;
pub mod l1;
pub mod l3;
pub mod l4;
pub mod mdns;
#[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
pub mod mqtt;
//pub mod select_woken;

// Number of concurrent sockets to support. We need one per supported HTTP connection,
// plus one for the DHCP server, one for the mDNS responder and one for MQTT
pub const NUM_SOCKETS: usize = http::MAX_CONNECTIONS + 4; // + the gateway probe

/// NETWORK_READY signal is triggered when the network successfully connects.
/// Used as part of OTA boot check following firmware update.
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
    let mut wifi_config = config_rx.get().await.wifi_config;

    let l1_waker = FutureWaker::new();
    let l3_mdns_waker = FutureWaker::new();
    let l4_waker = FutureWaker::new();
    let http_waker = FutureWaker::new();
    let dhcp_waker = FutureWaker::new();
    let mqtt_waker = FutureWaker::new();

    // 710: consecutive failed connects. Each one resets the WiFi driver; after
    // REBOOT_AFTER_FAILS (~5 min) with the smoker off, reboot, which always brings the
    // network back. While cooking, keep retrying: the cook doesn't need the network.
    #[cfg(all(model = "electric_710", feature = "ble"))]
    const REBOOT_AFTER_FAILS: u32 = 5;
    #[cfg(all(model = "electric_710", feature = "ble"))]
    let mut connect_fails = 0u32;
    loop {
        let (device, net_config) =
            match l1::init(&mut controller, &interfaces, &mut wifi_config).await {
                Ok((device, net_config)) => {
                    #[cfg(all(model = "electric_710", feature = "ble"))]
                    {
                        connect_fails = 0;
                    }
                    (device, net_config)
                }
                Err(_) => {
                    #[cfg(all(model = "electric_710", feature = "ble"))]
                    {
                        connect_fails += 1;
                        let powered = crate::device_state::DEVICE_STATE_CHANGE
                            .anon_receiver()
                            .try_get()
                            .is_some_and(|s| s.power_on);
                        if connect_fails >= REBOOT_AFTER_FAILS && !powered {
                            log::error!("[wifi] {connect_fails} failed connects in a row, rebooting");
                            diag::log_event(true, format_args!("reboot: {connect_fails} connfails"));
                            embassy_time::Timer::after(embassy_time::Duration::from_secs(2)).await; // let the log reach flash
                            esp_hal::system::software_reset();
                        }
                        l1::cycle_driver(&mut controller);
                    }
                    continue;
                }
            };
        let mut resources = StackResources::<NUM_SOCKETS>::new();
        let (net_stack, runner) = embassy_net::new(device, net_config, &mut resources, seed);

        wifi_config = {
            // All network thread futures
            let mut l1 = pin!(l1::run(&mut controller, &mut config_rx, wifi_config));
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
            let mut dhcp = pin!(async {
                // Only run DHCP in AP mode, in station mode we can assume the network already has a DHCP server.
                if wifi_config.mode == device_config::WifiMode::AccessPoint {
                    dhcp::run(net_stack, l1::AP_IP).await;
                } else {
                    core::future::pending::<()>().await;
                }
            });
            // MQTT telemetry and commands (710 only for now), station mode only.
            let mut mqtt = pin!(async {
                #[cfg(model = "electric_710")]
                if wifi_config.mode == device_config::WifiMode::Station {
                    select(mqtt::run(net_stack), mqtt::probe_gateway(net_stack)).await;
                }
                core::future::pending::<()>().await;
            });

            // Mark all futures for waking the first time around
            l1_waker.set_woken();
            l3_mdns_waker.set_woken();
            l4_waker.set_woken();
            http_waker.set_woken();
            dhcp_waker.set_woken();
            mqtt_waker.set_woken();

            // Custom future poll function to await on
            poll_fn(|cx| {
                TASK_WAKER.register(cx.waker());
                macro_rules! poll_arm {
                    ($waker:ident, $future:ident) => {
                        if $waker.is_woken() {
                            $future
                                .as_mut()
                                .poll(&mut Context::from_waker(&$waker.waker))
                        } else {
                            Poll::Pending
                        }
                    };
                }
                // Only `l1::run` ever returns - everything else here loops
                // forever - so it's the sole source of the next `wifi_config`.
                if let Poll::Ready(new_wifi_config) = poll_arm!(l1_waker, l1) {
                    return Poll::Ready(new_wifi_config);
                }
                if poll_arm!(l3_mdns_waker, l3_mdns).is_ready()
                    | poll_arm!(l4_waker, l4).is_ready()
                    | poll_arm!(http_waker, http).is_ready()
                    | poll_arm!(dhcp_waker, dhcp).is_ready()
                    | poll_arm!(mqtt_waker, mqtt).is_ready()
                {
                    unreachable!("only l1::run ever returns");
                }
                Poll::Pending
            })
            .await
        };

        info!("[network] Restarting network processes");
        diag::NET_RESTARTS.fetch_add(1, Ordering::Relaxed);
    }
}
