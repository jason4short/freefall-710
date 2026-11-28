use embassy_net::Stack;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Timer};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

/// Logs IP-up/IP-down transitions, and signals `ready` the first time this
/// stack gets an address so the boot-time OTA health check can proceed.
pub async fn run(net_stack: Stack<'_>, ready: &'static Signal<CriticalSectionRawMutex, ()>) {
    loop {
        info!("[server] Waiting for IP address");
        net_stack.wait_config_up().await;
        ready.signal(());
        super::diag::IP_UPS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        if let Some(cfg) = net_stack.config_v4() {
            info!("[server] got IP address: {}", cfg.address);
        } else {
            info!("[server] no IPv4 address configured");
        };

        net_stack.wait_config_down().await;
        super::diag::IP_DOWNS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        info!("[server] network went down, retrying in 5 s");
        Timer::after(Duration::from_secs(5)).await;
    }
}
