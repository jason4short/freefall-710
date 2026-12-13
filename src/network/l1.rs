use alloc::string::String as AllocString;
use alloc::vec::Vec as AllocVec;

use heapless::Vec as HeaplessVec;

use core::net::Ipv4Addr;

use embassy_futures::select::{Either, Either4, select, select4};
use embassy_net::{Config as NetConfig, Ipv4Cidr, StaticConfigV4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex as AsyncMutex;
use embassy_sync::signal::Signal;
use embassy_sync::watch::Receiver;
use embassy_time::{Duration, Timer};
use esp_radio::wifi::{
    AuthenticationMethod, Config as WifiConfig, Interface, Interfaces, WifiController, WifiError,
    ap::{AccessPointConfig, AccessPointInfo},
    scan::ScanConfig,
    scan::ScanTypeConfig,
    sta::StationConfig,
};

use esp_hal::time::Duration as HalDuration;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::{error, info};

use crate::device_config;

/// Static IP the device takes on when running as an access point.
pub const AP_IP: Ipv4Addr = Ipv4Addr::new(192, 168, 4, 1);

/// Station connection timeouts
pub const STATION_CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
pub const STATION_RETRY_DELAY: Duration = Duration::from_secs(5);

/// Maximum number of access points to return from WiFi scan.
pub const WIFI_SCAN_MAX_RESULTS: usize = 10;

/// One access point result found by a WiFi scan.
#[derive(Clone)]
pub struct WifiScanResult {
    pub ssid: device_config::FixedStr<32>,
    pub password_protected: bool,
    pub signal_strength: i8,
}

/// Mutex and bidirectional signals to implement "RPC" call API between HTTP
/// wifi scan endpoint and wifi/l1 management thread.
/// Endpoint needs to:
/// 1. Grab the WIFI_SCAN_LOCK mutex
/// 2. Signal WIFI_SCAN_REQUEST
/// 3. Wait for WIFI_SCAN_RESULT
/// 4. Release the WIFI_SCAN_LOCK mutex
pub static WIFI_SCAN_LOCK: AsyncMutex<CriticalSectionRawMutex, ()> = AsyncMutex::new(());
pub static WIFI_SCAN_REQUEST: Signal<CriticalSectionRawMutex, ()> = Signal::new();
pub static WIFI_SCAN_RESULT: Signal<
    CriticalSectionRawMutex,
    Result<HeaplessVec<WifiScanResult, WIFI_SCAN_MAX_RESULTS>, ()>,
> = Signal::new();

/// Filter access can results from esp-radio to the top WIFI_SCAN_MAX_RESULTS strongest results.
fn filter_scan_results(
    ap_result: Result<AllocVec<AccessPointInfo>, WifiError>,
) -> Result<HeaplessVec<WifiScanResult, WIFI_SCAN_MAX_RESULTS>, ()> {
    match ap_result {
        Ok(aps) => {
            let mut scan_results: HeaplessVec<WifiScanResult, WIFI_SCAN_MAX_RESULTS> =
                HeaplessVec::new();
            for ap in &aps {
                let result = WifiScanResult {
                    // `Ssid` is internally limited to 32 bytes, so try_from will never fail
                    ssid: device_config::FixedStr::try_from(ap.ssid.as_str()).unwrap(),
                    password_protected: !matches!(
                        ap.auth_method,
                        None | Some(AuthenticationMethod::None)
                    ),
                    signal_strength: ap.signal_strength,
                };

                // Try to push the result into the scan_results vec, if it fails, replace the
                // weakest existing entry with the new result.
                // Because the scan_results list will always be small, it's fine to fully iterate the
                // whole list each time.
                if let Err(r) = scan_results.push(result) {
                    let mut weakest = 0;
                    for i in 1..scan_results.len() {
                        if scan_results[i].signal_strength < scan_results[weakest].signal_strength {
                            weakest = i;
                        }
                    }

                    if scan_results[weakest].signal_strength < r.signal_strength {
                        scan_results[weakest] = r;
                    }
                }
            }

            Ok(scan_results)
        }
        Err(e) => {
            info!("[wifi] scan error: {}", e);
            Err(())
        }
    }
}

/// Reconnect to the configured WiFi station network. Not used in AP mode
async fn station_connect(controller: &mut WifiController<'static>) -> bool {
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

/// Sub-thread to wait the connected station to disconnect.
/// This task is a no-op in AP mode, and will never return.
async fn wait_for_station_disconnect(
    controller: &WifiController<'static>,
    wifi_mode: device_config::WifiMode,
) {
    if wifi_mode == device_config::WifiMode::AccessPoint {
        // In AP mode we never need to reconnect, put thread to sleep forever.
        core::future::pending::<()>().await;
    } else {
        #[cfg(not(freefall_sim))]
        if let Ok(info) = controller.wait_for_disconnect_async().await {
            super::diag::record_disconnect(info.reason, info.rssi);
        }
        #[cfg(freefall_sim)]
        if controller.wait_for_disconnect_async().await.is_ok() {
            super::diag::record_disconnect("sim", 0);
        }
    }
}

/// Sub-thread to wait for a WiFi configuration change. Returns new configuraiton.
async fn wait_for_config_change(
    config_rx: &mut Receiver<'_, CriticalSectionRawMutex, device_config::DeviceConfig, 1>,
    wifi_config: device_config::WifiConfig,
) -> device_config::WifiConfig {
    loop {
        let new_config = config_rx.changed().await;
        if (new_config.wifi_config.mode != wifi_config.mode)
            || new_config.wifi_config.ssid != wifi_config.ssid
            || new_config.wifi_config.password != wifi_config.password
        {
            return new_config.wifi_config;
        }
    }
}

/// Forces the WiFi driver through a full stop/start on the next `init`. `set_config`
/// only restarts the driver when the mode changes, so a stuck station would stay
/// stuck across network rebuilds; switching briefly to a hidden, locked access
/// point makes the next station config a mode change. The AP exists only until
/// `init` runs again, moments later.
#[cfg(all(model = "electric_710", feature = "ble"))]
pub fn cycle_driver(controller: &mut WifiController<'static>) {
    let cfg = WifiConfig::AccessPoint(
        AccessPointConfig::default()
            .with_ssid("ff710-reset")
            .with_ssid_hidden(true)
            .with_auth_method(AuthenticationMethod::Wpa2Personal)
            .with_password(AllocString::from("q7Vx2mKp9LrT4wZs8NcB"))
            .with_max_connections(1),
    );
    if let Err(e) = controller.set_config(&cfg) {
        info!("[wifi] driver cycle failed: {:?}", e);
    }
}

/// Initialize or reinitialize L1 WiFi network stack
/// Returns network interface structures used to start upper layer threads
pub async fn init(
    controller: &mut WifiController<'static>,
    interfaces: &Interfaces<'static>,
    wifi_config: &mut device_config::WifiConfig,
) -> Result<(Interface<'static>, NetConfig), ()> {
    // Leave the current network before reconfiguring.
    if controller.is_connected()
        && let Err(e) = controller.disconnect_async().await
    {
        info!("[wifi] disconnect error: {:?}", e);
    }

    match wifi_config.mode {
        device_config::WifiMode::Station => {
            // Scan every channel and join the strongest AP. The default fast scan
            // joins the first one it hears, so with a mesh the smoker could stick to a
            // distant satellite (the driver never roams afterwards). The simulator's
            // driver mock has no scan method.
            #[cfg(not(freefall_sim))]
            let sta = StationConfig::default().with_scan_method(esp_radio::wifi::sta::ScanMethod::AllChannels);
            #[cfg(freefall_sim)]
            let sta = StationConfig::default();
            let client_cfg = WifiConfig::Station(
                sta
                    .with_ssid(wifi_config.ssid)
                    .with_auth_method(if wifi_config.password.as_str().is_empty() {
                        AuthenticationMethod::None
                    } else {
                        AuthenticationMethod::Wpa2Personal
                    })
                    .with_password(wifi_config.password.into()),
            );
            if controller.set_config(&client_cfg).is_err() {
                error!("[wifi] Invalid WiFi configuration, falling back to default");
                *wifi_config = device_config::WifiConfig::default(); // Fall back to default network parameters
                return Err(());
            }
            info!("[wifi] connecting to '{}'", wifi_config.ssid.as_str());

            if !station_connect(controller).await {
                super::diag::record_connect_fail();
                // A 710 with BLE setup retries its network instead of opening the AP.
                #[cfg(all(model = "electric_710", feature = "ble"))]
                info!(
                    "[wifi] couldn't connect within {}s, retrying",
                    STATION_CONNECT_TIMEOUT.as_secs()
                );
                #[cfg(not(all(model = "electric_710", feature = "ble")))]
                {
                    info!(
                        "[wifi] couldn't connect within {}s, falling back to AP mode",
                        STATION_CONNECT_TIMEOUT.as_secs()
                    );
                    *wifi_config = device_config::WifiConfig::default();
                }
                return Err(());
            }
            let mut dhcp_cfg = embassy_net::DhcpConfig::default();
            if let Some(cfg) = device_config::DEVICE_CONFIG.anon_receiver().try_get() {
                let name = cfg.mdns_hostname.as_str();
                if let Ok(h) = heapless::String::try_from(&name[..name.len().min(32)]) {
                    dhcp_cfg.hostname = Some(h);
                }
            }
            Ok((
                interfaces.station,
                embassy_net::Config::dhcpv4(dhcp_cfg),
            ))
        }
        device_config::WifiMode::AccessPoint => {
            let ap_cfg = WifiConfig::AccessPointStation(
                StationConfig::default(),
                AccessPointConfig::default()
                    .with_ssid(wifi_config.ssid)
                    .with_auth_method(if wifi_config.password.as_str().is_empty() {
                        AuthenticationMethod::None
                    } else {
                        AuthenticationMethod::Wpa2Personal
                    })
                    .with_password(AllocString::from(wifi_config.password)),
            );
            if controller.set_config(&ap_cfg).is_err() {
                error!("[wifi] Invalid WiFi configuration, falling back to default");
                *wifi_config = device_config::WifiConfig::default(); // Fall back to default network parameters
                return Err(());
            }
            info!(
                "[wifi] access point '{}' started on {}",
                wifi_config.ssid.as_str(),
                AP_IP
            );
            Ok((
                interfaces.access_point,
                embassy_net::Config::ipv4_static(StaticConfigV4 {
                    address: Ipv4Cidr::new(AP_IP, 24),
                    gateway: None,
                    dns_servers: HeaplessVec::new(),
                }),
            ))
        }
    }
}

/// Forces the network stack to restart now (BLE "reconnect" command).
pub static NETWORK_KICK: embassy_sync::signal::Signal<CriticalSectionRawMutex, ()> =
    embassy_sync::signal::Signal::new();

/// Link watchdog (710 with BLE): with a broker configured, this long without a
/// packet from it restarts the network stack; after `WATCHDOG_REBOOT_AFTER`
/// restarts in a row with no recovery, and only while the smoker is off, the
/// chip reboots (a reboot always comes up with the heater off).
#[cfg(all(model = "electric_710", feature = "ble"))]
const WATCHDOG_SILENCE_S: u32 = 180;
#[cfg(all(model = "electric_710", feature = "ble"))]
const WATCHDOG_REBOOT_AFTER: u32 = 3;
#[cfg(all(model = "electric_710", feature = "ble"))]
static WATCHDOG_RESTARTS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Last station RSSI in dBm, sampled every 10 s while connected; 0 = unknown.
pub static WIFI_RSSI: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);

/// L1 maintance task
/// Returns when the whole network stack needs to be restarted due to a configuration change
/// The new network configuration is returned to the parent thread.
pub async fn run(
    controller: &mut WifiController<'static>,
    config_rx: &mut Receiver<'_, CriticalSectionRawMutex, device_config::DeviceConfig, 1>,
    wifi_config: device_config::WifiConfig,
) -> device_config::WifiConfig {
    #[allow(unused_variables)]
    let started_s = embassy_time::Instant::now().as_secs() as u32;
    // A kick that arrived while the stack was (re)starting is already served.
    NETWORK_KICK.reset();
    loop {
        // Wait for a wifi event
        let event = select4(
            wait_for_station_disconnect(controller, wifi_config.mode),
            wait_for_config_change(config_rx, wifi_config),
            WIFI_SCAN_REQUEST.wait(),
            select(Timer::after(Duration::from_secs(10)), NETWORK_KICK.wait()),
        )
        .await;

        match event {
            // Disconnect Event:
            // When we disconnected from the configured station, initially try to reconnect.
            // If we cannot reconnect withtin the STATION_CONNECT_TIMEOUT, return a default WiFi configuration
            // to trigger a full reinitialization of the network stack in fallback AP mode.
            Either4::First(()) => {
                info!("[wifi] disconnected, reconnecting");
                if station_connect(controller).await {
                    info!("[wifi] reconnected");
                } else {
                    WIFI_RSSI.store(0, core::sync::atomic::Ordering::Relaxed);
                    super::diag::record_connect_fail();
                    // A 710 with BLE setup keeps retrying its network (a smoker in a weak
                    // spot drops out now and then); wrong credentials are fixed over BLE.
                    #[cfg(all(model = "electric_710", feature = "ble"))]
                    {
                        info!(
                            "[wifi] couldn't reconnect within {}s, restarting the network to retry",
                            STATION_CONNECT_TIMEOUT.as_secs()
                        );
                        return wifi_config;
                    }
                    #[cfg(not(all(model = "electric_710", feature = "ble")))]
                    {
                        info!(
                            "[wifi] couldn't reconnect within {}s, falling back to AP mode",
                            STATION_CONNECT_TIMEOUT.as_secs()
                        );
                        return device_config::WifiConfig::default();
                    }
                }
            }

            // WiFi Config Change Event:
            // When the WiFi configuration changes, return from the l1 maintenance task with
            // the new configuration to trigger a fully reinit of the network stack.
            Either4::Second(new_wifi_config) => {
                return new_wifi_config;
            }

            // WiFi Scan Request Event:
            // The wifi_scan endpoint has requested a network scan. Trigger the scan and return the top
            // WIFI_SCAN_MAX_RESULTS results through the WIFI_SCAN_RESULT signal.
            Either4::Third(()) => {
                info!("[wifi] Starting WiFi netowrk scan");
                WIFI_SCAN_RESULT.signal(filter_scan_results(
                    controller
                        .scan_async(
                            &ScanConfig::default().with_scan_type(ScanTypeConfig::Active {
                                min: HalDuration::from_millis(50),
                                max: HalDuration::from_millis(100),
                            }),
                        )
                        .await,
                ));
            }

            // Reconnect requested (BLE): rebuild the network stack.
            // Reconnect requested (Connect hold on the panel, or BLE "reconnect"):
            // rebuild the network now, with a full driver restart.
            Either4::Fourth(Either::Second(())) => {
                info!("[wifi] reconnect requested");
                super::diag::log_event(false, format_args!("kick"));
                #[cfg(all(model = "electric_710", feature = "ble"))]
                cycle_driver(controller);
                return wifi_config;
            }

            // Periodic RSSI sample for telemetry, and the link watchdog.
            Either4::Fourth(Either::First(())) => {
                if wifi_config.mode == device_config::WifiMode::Station && controller.is_connected() {
                    if let Ok(rssi) = controller.rssi() {
                        WIFI_RSSI.store(rssi, core::sync::atomic::Ordering::Relaxed);
                    }
                    #[cfg(not(freefall_sim))]
                    if let Ok(ap) = controller.ap_info() {
                        super::diag::record_ap(ap.bssid, ap.channel);
                    }
                }
                #[cfg(all(model = "electric_710", feature = "ble"))]
                if wifi_config.mode == device_config::WifiMode::Station {
                    use core::sync::atomic::Ordering::Relaxed;
                    let now = embassy_time::Instant::now().as_secs() as u32;
                    // Contact = the broker or the router answered, so a broker that's
                    // away (laptop asleep) doesn't make the smoker rebuild or reboot.
                    let heard = crate::network::mqtt::LAST_RX_S
                        .load(Relaxed)
                        .max(crate::network::mqtt::GATEWAY_OK_S.load(Relaxed));
                    // Silence counts from this rebuild at the earliest, but only real
                    // contact resets the restart count (a rebuild used to reset it, so
                    // the reboot below could never trigger).
                    let last_rx = heard.max(started_s);
                    if heard != 0 && now.saturating_sub(heard) < 60 {
                        WATCHDOG_RESTARTS.store(0, Relaxed);
                    } else if now.saturating_sub(last_rx) > WATCHDOG_SILENCE_S {
                        let restarts = WATCHDOG_RESTARTS.fetch_add(1, Relaxed) + 1;
                        super::diag::WATCHDOG_RESTARTS.fetch_add(1, Relaxed);
                        let powered = crate::device_state::DEVICE_STATE_CHANGE
                            .anon_receiver()
                            .try_get()
                            .is_some_and(|s| s.power_on);
                        if restarts > WATCHDOG_REBOOT_AFTER && !powered {
                            error!("[wifi] network dead after {} restarts, rebooting", restarts - 1);
                            super::diag::log_event(true, format_args!("reboot: no broker/gw, {} restarts", restarts - 1));
                            Timer::after(Duration::from_secs(2)).await; // let the log reach flash
                            esp_hal::system::software_reset();
                        }
                        info!("[wifi] no broker or gateway contact for {}s, restarting the network (#{restarts})", now - last_rx);
                        super::diag::log_event(false, format_args!("wd restart #{restarts}"));
                        // The driver may believe it is connected while nothing gets
                        // through: make the rebuild restart it too.
                        cycle_driver(controller);
                        return wifi_config;
                    }
                }
            }
        }
    }
}
