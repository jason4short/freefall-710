//! 710 diagnostic mode on the LCD, for bring-up without a laptop.
//!
//! Press the same key three times within 2 s to enter or leave. The knob pages
//! through live readings; each page shows its name for a moment, then its value.
//! Leaves by itself after 2 minutes without input.

use core::cell::RefCell;
use core::sync::atomic::Ordering;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Duration, Instant, Timer};
use log::info;

use crate::electric_710::{PanelKeys, chamber_channel, decode_keys, probe_channels, probe_raw_to_c, raw_to_c};
use crate::device_config::DEVICE_CONFIG;

/// When a key or the knob was last used (seconds since boot). The fire screen
/// shows whenever the panel has been left alone for [`WAKE_TIME_S`].
pub static LAST_INPUT_S: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
pub const WAKE_TIME_S: u32 = 10;

/// True while the fire screen is showing (no input for a while).
pub fn display_asleep() -> bool {
    let now = Instant::now().as_secs() as u32;
    now.saturating_sub(LAST_INPUT_S.load(Ordering::Relaxed)) > WAKE_TIME_S
}

/// Marks panel input: the normal display comes back for [`WAKE_TIME_S`].
pub fn wake() {
    LAST_INPUT_S.store((Instant::now().as_secs() as u32).max(1), Ordering::Relaxed);
}

/// Text the display shows instead of the normal UI while diagnostics are on.
pub static DIAG_TEXT: Mutex<CriticalSectionRawMutex, RefCell<Option<[char; 4]>>> =
    Mutex::new(RefCell::new(None));

const PAGES: [&str; 9] = ["KEY ", "CHMB", "PRB1", "PRB2", "PRB3", "PRB4", "DOOR", "KNOB", "VER "];
const PRESSES: u8 = 3;
const PRESS_WINDOW: Duration = Duration::from_secs(2);
const LABEL_TIME: Duration = Duration::from_millis(800);
const IDLE_EXIT: Duration = Duration::from_secs(120);

/// Right-aligns a number in four cells (negative numbers get a leading '-').
fn number(n: i32) -> [char; 4] {
    let mut out = [' '; 4];
    let neg = n < 0;
    let mut v = n.unsigned_abs().min(if neg { 999 } else { 9999 });
    let mut i = 4;
    loop {
        i -= 1;
        out[i] = char::from(b'0' + (v % 10) as u8);
        v /= 10;
        if v == 0 || i == 0 {
            break;
        }
    }
    if neg && i > 0 {
        out[i - 1] = '-';
    }
    out
}

fn word(s: &str) -> [char; 4] {
    let mut out = [' '; 4];
    for (o, c) in out.iter_mut().zip(s.chars()) {
        *o = c;
    }
    out
}

/// A thermistor reading as whole degrees F, or why there is none.
fn temp_f(raw: u16) -> [char; 4] {
    match raw_to_c(raw) {
        Some(c) => number((c * 1.8 + 32.0 + 0.5) as i32),
        None if raw > crate::electric_710::OPEN_CIRCUIT => word("OPEN"),
        None => word("SHRT"),
    }
}

fn key_code(k: PanelKeys) -> Option<u8> {
    match k {
        PanelKeys::None => None,
        PanelKeys::Key01 => Some(0x01),
        PanelKeys::Key02 => Some(0x02),
        PanelKeys::Key04 => Some(0x04),
        PanelKeys::Key08 => Some(0x08),
        PanelKeys::Key10 => Some(0x10),
        PanelKeys::Combo06 => Some(0x06),
        PanelKeys::Combo11 => Some(0x11),
    }
}

fn page_value(page: usize, ch: Option<[u16; 7]>, detents: i32) -> [char; 4] {
    let Some(ch) = ch else {
        return if page == 6 || page == 7 || page == 8 { page_local(page, detents) } else { word("NO P") };
    };
    match page {
        0 => match key_code(decode_keys(ch[0])) {
            Some(code) => {
                // Codes are hex in the stock firmware; show them as hex digits.
                let mut w = word("K   ");
                w[2] = core::char::from_digit((code >> 4) as u32, 16).unwrap_or('0').to_ascii_uppercase();
                w[3] = core::char::from_digit((code & 0xf) as u32, 16).unwrap_or('0').to_ascii_uppercase();
                w
            }
            None => number(ch[0] as i32),
        },
        1 => temp_f(chamber_channel(&ch)),
        2..=5 => {
            let raw = probe_channels(&ch)[page - 2];
            let cal = DEVICE_CONFIG
                .anon_receiver()
                .try_get()
                .map_or(crate::electric_710::DEFAULT_PROBE_CAL, |c| c.probe_cal[page - 2]);
            match probe_raw_to_c(raw, &cal) {
                Some(c) => number((c * 1.8 + 32.0 + 0.5) as i32),
                None if raw > crate::electric_710::PROBE_OPEN_CIRCUIT => word("----"),
                None => word("SHRT"),
            }
        }
        _ => page_local(page, detents),
    }
}

fn page_local(page: usize, detents: i32) -> [char; 4] {
    match page {
        6 => {
            if crate::lid_switch::DOOR_PIN_HIGH.load(Ordering::Relaxed) { word("HIGH") } else { word("LOW ") }
        }
        7 => number(detents),
        _ => {
            // "0.3.2" -> "0 32" style: major, then minor and patch.
            let mut v = env!("CARGO_PKG_VERSION").split('.');
            let major = v.next().and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let minor = v.next().and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let patch = v.next().and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let mut w = number(minor * 10 + patch);
            w[0] = char::from(b'0' + (major % 10) as u8);
            w
        }
    }
}

#[embassy_executor::task]
pub async fn diag_task() {
    let detents = || crate::encoder::ENCODER_DETENTS.load(Ordering::Relaxed);
    let mut active = false;
    let mut page = 0usize;
    let mut page_since = Instant::now();
    let mut last_input = Instant::now();
    let mut last_detents = detents();
    let mut last_keys = PanelKeys::None;
    let mut streak: (PanelKeys, u8, Instant) = (PanelKeys::None, 0, Instant::now());

    loop {
        Timer::after_millis(50).await;
        let ch = crate::adc::RAW_CHANNELS.lock(|r| *r.borrow());
        let now = Instant::now();

        // Count presses of one key; three within the window toggles the mode.
        let keys = ch.map(|c| decode_keys(c[0])).unwrap_or(PanelKeys::None);
        if keys != last_keys && keys != PanelKeys::None {
            last_input = now;
            if keys == streak.0 && now - streak.2 <= PRESS_WINDOW {
                streak.1 += 1;
            } else {
                streak = (keys, 1, now);
            }
            if streak.1 >= PRESSES {
                active = !active;
                streak = (PanelKeys::None, 0, now);
                page = 0;
                page_since = now;
                crate::buzzer::beep_once(Duration::from_millis(if active { 150 } else { 60 }));
                info!("[diag] {}", if active { "on" } else { "off" });
            }
        }
        last_keys = keys;

        let d = detents();
        if d != last_detents {
            last_input = now;
            wake();
            if active {
                // One page per detent, so a quick spin moves several pages.
                page = (page as i32 + (d - last_detents)).rem_euclid(PAGES.len() as i32) as usize;
                page_since = now;
            }
            last_detents = d;
        }

        if active && now - last_input > IDLE_EXIT {
            active = false;
            info!("[diag] off (idle)");
        }

        let text = if !active {
            None
        } else if now - page_since < LABEL_TIME {
            Some(word(PAGES[page]))
        } else {
            Some(page_value(page, ch, d))
        };
        DIAG_TEXT.lock(|t| t.replace(text));
    }
}
