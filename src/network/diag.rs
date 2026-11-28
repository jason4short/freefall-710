//! Network diagnostics, published on MQTT `net` so a dropout explains itself
//! (the serial log is out of reach once the board is installed).

use alloc::format;
use alloc::string::String;
use core::cell::RefCell;
use core::fmt::Write;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;

/// Station disconnects reported by the WiFi driver.
pub static WIFI_DISCONNECTS: AtomicU32 = AtomicU32::new(0);
/// Station connect attempts that timed out.
pub static CONNECT_FAILS: AtomicU32 = AtomicU32::new(0);
/// Full network stack rebuilds (any cause).
pub static NET_RESTARTS: AtomicU32 = AtomicU32::new(0);
/// Link watchdog rebuilds since boot.
pub static WATCHDOG_RESTARTS: AtomicU32 = AtomicU32::new(0);
/// Times the stack got an IPv4 address (DHCP).
pub static IP_UPS: AtomicU32 = AtomicU32::new(0);
/// Times the address went away.
pub static IP_DOWNS: AtomicU32 = AtomicU32::new(0);
/// MQTT sessions opened (CONNACK accepted).
pub static MQTT_SESSIONS: AtomicU32 = AtomicU32::new(0);

type Text = Mutex<CriticalSectionRawMutex, RefCell<heapless::String<48>>>;
/// Last disconnect: driver reason, RSSI and uptime at the time.
pub static LAST_DISCONNECT: Text = Mutex::new(RefCell::new(heapless::String::new()));
/// How the last MQTT session ended, and when.
pub static LAST_MQTT_END: Text = Mutex::new(RefCell::new(heapless::String::new()));
/// Why the chip last reset.
pub static RESET_REASON: Text = Mutex::new(RefCell::new(heapless::String::new()));

fn uptime_s() -> u64 {
    embassy_time::Instant::now().as_secs()
}

/// Stores `args` in `slot`, truncated to fit.
pub fn note(slot: &Text, args: core::fmt::Arguments) {
    slot.lock(|s| {
        let mut s = s.borrow_mut();
        s.clear();
        let _ = s.write_fmt(args);
    });
}

pub fn record_disconnect(reason: impl core::fmt::Debug, rssi: i8) {
    WIFI_DISCONNECTS.fetch_add(1, Relaxed);
    note(&LAST_DISCONNECT, format_args!("{reason:?} {rssi}dBm @{}s", uptime_s()));
}

pub fn record_mqtt_end(why: impl core::fmt::Debug) {
    note(&LAST_MQTT_END, format_args!("{why:?} @{}s", uptime_s()));
}

/// JSON for the `net` topic. Uptime is in minutes so the payload changes
/// slowly (telemetry is published on change).
pub fn json() -> String {
    let text = |slot: &Text| slot.lock(|s| String::from(s.borrow().as_str()));
    format!(
        "{{\"upMin\":{},\"reset\":\"{}\",\"disc\":{},\"lastDisc\":\"{}\",\"connFail\":{},\"restarts\":{},\"wd\":{},\"ipUp\":{},\"ipDown\":{},\"mqtt\":{},\"lastMqttEnd\":\"{}\"}}",
        uptime_s() / 60,
        text(&RESET_REASON),
        WIFI_DISCONNECTS.load(Relaxed),
        text(&LAST_DISCONNECT),
        CONNECT_FAILS.load(Relaxed),
        NET_RESTARTS.load(Relaxed),
        WATCHDOG_RESTARTS.load(Relaxed),
        IP_UPS.load(Relaxed),
        IP_DOWNS.load(Relaxed),
        MQTT_SESSIONS.load(Relaxed),
        text(&LAST_MQTT_END),
    )
}
