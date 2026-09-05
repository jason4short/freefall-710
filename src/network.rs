use core::pin::pin;

use embassy_futures::select::{Either6, select6};
use embassy_net::StackResources;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use esp_radio::wifi::{Interfaces, WifiController};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::device_config;

pub mod dhcp;
pub mod http;
pub mod l1;
pub mod l3;
pub mod l4;
pub mod mdns;

// Number of concurrent sockets to support. We need one per supported HTTP connection,
// plus one for the DHCP server and one for the mDNS responder
pub const NUM_SOCKETS: usize = http::MAX_CONNECTIONS + 2;

/// NETWORK_READY signal is triggered when the network successfully connects.
/// Used as part of OTA boot check following firmware update.
pub static NETWORK_READY: Signal<CriticalSectionRawMutex, ()> = Signal::new();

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

    loop {
        let (device, net_config) =
            match l1::init(&mut controller, &interfaces, &mut wifi_config).await {
                Ok((device, net_config)) => (device, net_config),
                Err(_) => {
                    continue;
                }
            };
        let mut resources = StackResources::<NUM_SOCKETS>::new();
        let (net_stack, runner) = embassy_net::new(device, net_config, &mut resources, seed);

        // Only `wifi_monitor` ever returns - everything else here loops
        // forever - so it's the sole source of the next `wifi_config`.
        let result = select6(
            pin!(l1::run(&mut controller, &mut config_rx, wifi_config)),
            pin!(l3::run(net_stack, &NETWORK_READY)),
            pin!(l4::run(runner)),
            pin!(http::run(net_stack)),
            pin!(mdns::run(net_stack)),
            pin!(async {
                // Only run DHCP in AP mode, in station mode we can assume the network already has a DHCP server.
                if wifi_config.mode == device_config::WifiMode::AccessPoint {
                    dhcp::run(net_stack, l1::AP_IP).await;
                } else {
                    core::future::pending::<()>().await;
                }
            }),
        )
        .await;

        wifi_config = match result {
            Either6::First(new_wifi_config) => new_wifi_config,
            _ => unreachable!("only wifi_monitor ever returns"),
        };

        info!("[network] Restarting network processes");
    }
}
