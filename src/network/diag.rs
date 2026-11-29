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
/// Access point the station is on: BSSID and channel ("" until first sampled).
pub static AP: Text = Mutex::new(RefCell::new(heapless::String::new()));
/// Times the station moved to a different access point since boot.
pub static AP_CHANGES: AtomicU32 = AtomicU32::new(0);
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
    log_event(false, format_args!("disc {reason:?} {rssi}dBm"));
}

pub fn record_mqtt_end(why: impl core::fmt::Debug) {
    note(&LAST_MQTT_END, format_args!("{why:?} @{}s", uptime_s()));
    log_event(false, format_args!("mqtt {why:?}"));
}

/// A station connect attempt that timed out.
pub fn record_connect_fail() {
    CONNECT_FAILS.fetch_add(1, Relaxed);
    log_event(false, format_args!("connfail"));
}

// ---------------------------------------------------------------------------
// Event log kept in flash (NVS "netlog"), so a dropout explains itself even
// after the smoker is unplugged to recover it. Published on MQTT `netlog`.

/// Entries kept, oldest dropped first.
pub const NETLOG_LEN: usize = 8;
pub type NetlogEntry = heapless::String<48>;
pub static NETLOG: Mutex<CriticalSectionRawMutex, RefCell<heapless::Deque<NetlogEntry, NETLOG_LEN>>> =
    Mutex::new(RefCell::new(heapless::Deque::new()));
/// Boots since the log began (NVS "boots"), so entries from different boots can
/// be told apart.
pub static BOOT_COUNT: AtomicU32 = AtomicU32::new(0);
/// Asks the flash writer to save the log; `true` = now (about to reboot),
/// `false` = soon (writes are coalesced to save the flash).
pub static NETLOG_SAVE: embassy_sync::signal::Signal<CriticalSectionRawMutex, bool> =
    embassy_sync::signal::Signal::new();

/// Adds "b<boot> <uptime>s <what>" to the log and asks for it to be saved.
pub fn log_event(urgent: bool, what: core::fmt::Arguments) {
    let mut entry = NetlogEntry::new();
    let _ = write!(entry, "b{} {}s ", BOOT_COUNT.load(Relaxed), uptime_s());
    let mut rest = heapless::String::<64>::new();
    let _ = rest.write_fmt(what);
    for c in rest.chars().filter(|c| *c != '"' && *c != '|' && *c != '\\') {
        if entry.push(c).is_err() {
            break;
        }
    }
    NETLOG.lock(|log| {
        let mut log = log.borrow_mut();
        if log.is_full() {
            log.pop_front();
        }
        let _ = log.push_back(entry);
    });
    NETLOG_SAVE.signal(urgent);
}

/// The log as stored: entries joined with '|'.
pub fn netlog_text() -> String {
    NETLOG.lock(|log| {
        let log = log.borrow();
        let mut out = String::new();
        for (i, e) in log.iter().enumerate() {
            if i > 0 {
                out.push('|');
            }
            out.push_str(e);
        }
        out
    })
}

/// Restores the log from its stored text.
pub fn load_netlog(text: &str) {
    NETLOG.lock(|log| {
        let mut log = log.borrow_mut();
        log.clear();
        for part in text.split('|').filter(|p| !p.is_empty()) {
            let mut e = NetlogEntry::new();
            for c in part.chars() {
                if e.push(c).is_err() {
                    break;
                }
            }
            if log.is_full() {
                log.pop_front();
            }
            let _ = log.push_back(e);
        }
    });
}

/// JSON array for the `netlog` topic, oldest first.
pub fn netlog_json() -> String {
    NETLOG.lock(|log| {
        let log = log.borrow();
        let mut out = String::from("[");
        for (i, e) in log.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push('"');
            out.push_str(e);
            out.push('"');
        }
        out.push(']');
        out
    })
}

/// JSON for the `net` topic. Uptime is in minutes so the payload changes
/// slowly (telemetry is published on change).
/// Records the current access point, counting a change of BSSID or channel.
pub fn record_ap(bssid: [u8; 6], channel: u8) {
    let mut now: heapless::String<48> = heapless::String::new();
    let b = bssid;
    let _ = write!(now, "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} ch{}", b[0], b[1], b[2], b[3], b[4], b[5], channel);
    AP.lock(|s| {
        let mut s = s.borrow_mut();
        if *s != now {
            if !s.is_empty() {
                AP_CHANGES.fetch_add(1, Relaxed);
            }
            *s = now;
        }
    });
}

pub fn json() -> String {
    // Heap shared with the Wi-Fi/BLE driver: free now and the lowest since boot,
    // rounded to 256 B so the payload doesn't change every second.
    #[cfg(not(freefall_sim))]
    let (heap_free, heap_min) = {
        let st = esp_alloc::HEAP.stats();
        ((st.size - st.current_usage) & !0xff, (st.size - st.max_usage) & !0xff)
    };
    #[cfg(freefall_sim)]
    let (heap_free, heap_min) = (0usize, 0usize);
    let text = |slot: &Text| slot.lock(|s| String::from(s.borrow().as_str()));
    format!(
        "{{\"upMin\":{},\"reset\":\"{}\",\"disc\":{},\"lastDisc\":\"{}\",\"connFail\":{},\"restarts\":{},\"wd\":{},\"ipUp\":{},\"ipDown\":{},\"mqtt\":{},\"lastMqttEnd\":\"{}\",\"heapFree\":{},\"heapMin\":{},\"ap\":\"{}\",\"apChg\":{},\"rssi\":{}}}",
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
        heap_free,
        heap_min,
        text(&AP),
        AP_CHANGES.load(Relaxed),
        crate::network::l1::WIFI_RSSI.load(Relaxed),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[freefall_test::test]
    fn netlog_keeps_the_last_entries_and_round_trips() {
        BOOT_COUNT.store(7, Relaxed);
        for i in 0..(NETLOG_LEN + 3) {
            log_event(false, format_args!("disc Reason{i} -70dBm"));
        }
        let text = netlog_text();
        let parts: alloc::vec::Vec<&str> = text.split('|').collect();
        assert_eq!(parts.len(), NETLOG_LEN);
        assert!(parts[0].starts_with("b7 ") && parts[0].ends_with("disc Reason3 -70dBm"), "{}", parts[0]);
        assert!(parts[NETLOG_LEN - 1].ends_with("Reason10 -70dBm"));
        // Restored from flash text, it reads back the same.
        load_netlog(&text);
        assert_eq!(netlog_text(), text);
        assert!(NETLOG_SAVE.try_take().is_some(), "no save requested");
    }

    #[freefall_test::test]
    fn netlog_entries_stay_valid_json_and_fit() {
        BOOT_COUNT.store(1, Relaxed);
        log_event(true, format_args!("mqtt \"quoted\"|pipe\\ and a very long tail that will not fit in the entry"));
        let json = netlog_json();
        assert!(json.starts_with("[\"b1 ") && json.ends_with("\"]"), "{json}");
        assert!(!json[2..json.len() - 2].contains(['"', '|', '\\']), "{json}");
        assert_eq!(NETLOG_SAVE.try_take(), Some(true));
        NETLOG.lock(|l| assert!(l.borrow().iter().all(|e| e.len() <= 48)));
    }
}
