use alloc::string::String;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex, watch::Watch};
use esp_radio::wifi::Ssid;
use heapless::Vec as HVec;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::{error, info};

use crate::network::http::config as http_config;
use crate::shared_flash::SharedFlash;

pub static DEVICE_CONFIG: Watch<CriticalSectionRawMutex, DeviceConfig, 1> = Watch::new();

#[derive(Clone, Copy)]
pub struct FixedStr<const N: usize> {
    length: u16,
    buf: [u8; N],
}

impl<const N: usize> PartialEq for FixedStr<N> {
    fn eq(&self, other: &Self) -> bool {
        self.buf[..self.length as usize] == other.buf[..other.length as usize]
    }
}

impl<const N: usize> Eq for FixedStr<N> {}

impl<const N: usize> From<FixedStr<N>> for String {
    fn from(s: FixedStr<N>) -> Self {
        let valid = &s.buf[..s.length as usize];
        String::from_utf8_lossy(valid).into_owned()
    }
}

impl<const N: usize> FixedStr<N> {
    fn len(&self) -> usize {
        self.length as usize
    }
}

impl<const N: usize> serde::Serialize for FixedStr<N> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Debug)]
pub struct StrTooLongError;

impl<const N: usize> FixedStr<N> {
    pub fn as_str(&self) -> &str {
        // Safety/invariant: only ever constructed via `TryFrom<&str>`, which
        // copies bytes from a valid `&str`, so this slice is always valid UTF-8.
        core::str::from_utf8(&self.buf[..self.length as usize]).unwrap()
    }
}

impl<const N: usize> TryFrom<&str> for FixedStr<N> {
    type Error = StrTooLongError;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        let bytes = s.as_bytes();
        if bytes.len() > N {
            return Err(StrTooLongError);
        }
        let mut buf = [0u8; N];
        buf[..bytes.len()].copy_from_slice(bytes);
        Ok(Self { length: bytes.len() as u16, buf })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WifiMode {
    Station,
    AccessPoint,
}

#[derive(Clone, Copy)]
pub struct WifiConfig {
    pub mode: WifiMode,
    pub ssid: Ssid,
    pub password: FixedStr<63>,
}

impl Default for WifiConfig {
    fn default() -> Self {
        WifiConfig {
            mode: WifiMode::AccessPoint,
            ssid: default_ssid().as_str().into(),
            password: MODEL_DEFAULTS.password.try_into().unwrap(),
        }
    }
}

fn default_ssid() -> String {
    let mac = esp_hal::efuse::base_mac_address();
    let bytes = mac.as_bytes();
    alloc::format!(
        "{}_{:02X}{:02X}{:02X}",
        MODEL_DEFAULTS.ssid_prefix,
        bytes[3],
        bytes[4],
        bytes[5]
    )
}

/// Defaults that depend on which grill model the firmware was built for (see `FREEFALL_MODEL` in build.rs).
struct ModelDefaults {
    ssid_prefix: &'static str,
    password: &'static str,
    mdns_hostname: &'static str,
    tc_cal_curve: &'static [ThermistorCalCurvePoint],
}

#[cfg(model = "gravity_560")]
const MODEL_DEFAULTS: ModelDefaults = ModelDefaults {
    ssid_prefix: "freefall_560",
    password: "Gravity560",
    mdns_hostname: "freefall560",
    tc_cal_curve: &[
        ThermistorCalCurvePoint { temp_c: 10.0, offset_c: 0.0 },
        ThermistorCalCurvePoint { temp_c: 107.0, offset_c: 16.667 },
        ThermistorCalCurvePoint { temp_c: 204.0, offset_c: 16.667 },
        ThermistorCalCurvePoint { temp_c: 316.0, offset_c: 0.0 },
    ],
};

#[cfg(model = "gravity_800")]
const MODEL_DEFAULTS: ModelDefaults = ModelDefaults {
    ssid_prefix: "freefall_800",
    password: "Gravity800",
    mdns_hostname: "freefall800",
    tc_cal_curve: &[
        ThermistorCalCurvePoint { temp_c: 10.0, offset_c: 0.0 },
        ThermistorCalCurvePoint { temp_c: 107.0, offset_c: 16.667 },
        ThermistorCalCurvePoint { temp_c: 204.0, offset_c: 16.667 },
        ThermistorCalCurvePoint { temp_c: 316.0, offset_c: 22.778 },
    ],
};

// The 710's chamber sensor goes through the stock firmware's own NTC table
// (electric_710::raw_to_c), so no correction curve by default.
#[cfg(model = "electric_710")]
const MODEL_DEFAULTS: ModelDefaults = ModelDefaults {
    ssid_prefix: "freefall_710",
    password: "Electric710",
    mdns_hostname: "freefall710",
    tc_cal_curve: &[
        ThermistorCalCurvePoint { temp_c: 0.0, offset_c: 0.0 },
        ThermistorCalCurvePoint { temp_c: 200.0, offset_c: 0.0 },
    ],
};

#[cfg(model = "gravity_1150")]
const MODEL_DEFAULTS: ModelDefaults = ModelDefaults {
    ssid_prefix: "freefall_1150",
    password: "Gravity1150",
    mdns_hostname: "freefall1150",
    tc_cal_curve: &[
        ThermistorCalCurvePoint { temp_c: 37.7778, offset_c: -3.8889 },
        ThermistorCalCurvePoint { temp_c: 54.4444, offset_c: -5.5556 },
        ThermistorCalCurvePoint { temp_c: 107.2222, offset_c: -13.8889 },
        ThermistorCalCurvePoint { temp_c: 135.0, offset_c: -19.4444 },
        ThermistorCalCurvePoint { temp_c: 162.7778, offset_c: -27.7778 },
        ThermistorCalCurvePoint { temp_c: 190.5556, offset_c: -33.3333 },
        ThermistorCalCurvePoint { temp_c: 329.4444, offset_c: -33.3333 },
        ThermistorCalCurvePoint { temp_c: 357.2222, offset_c: -41.6667 },
        ThermistorCalCurvePoint { temp_c: 371.1111, offset_c: -33.3333 },
    ],
};

#[cfg(model = "gravity_xt")]
const MODEL_DEFAULTS: ModelDefaults = ModelDefaults {
    ssid_prefix: "freefall_xt",
    password: "GravityXT",
    mdns_hostname: "freefallxt",
    tc_cal_curve: &[
        ThermistorCalCurvePoint { temp_c: 37.7778, offset_c: -3.8889 },
        ThermistorCalCurvePoint { temp_c: 54.4444, offset_c: -5.5556 },
        ThermistorCalCurvePoint { temp_c: 107.2222, offset_c: -13.8889 },
        ThermistorCalCurvePoint { temp_c: 135.0, offset_c: -19.4444 },
        ThermistorCalCurvePoint { temp_c: 162.7778, offset_c: -27.7778 },
        ThermistorCalCurvePoint { temp_c: 190.5556, offset_c: -33.3333 },
        ThermistorCalCurvePoint { temp_c: 329.4444, offset_c: -33.3333 },
        ThermistorCalCurvePoint { temp_c: 357.2222, offset_c: -41.6667 },
        ThermistorCalCurvePoint { temp_c: 371.1111, offset_c: 33.3333 },
    ],
};

#[derive(Clone, Copy)]
pub struct PIDConfig {
    pub gain_p: f32,
    pub gain_i: f32,
    pub gain_d: f32,
    pub integral_limit: f32,
    pub ff_gain: f32,
    pub ff_offset: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThermistorCalibration {
    pub t0_c: f32,
    pub r0_ohm: f32,
    pub beta: f32,
}

#[derive(Clone, Copy)]
pub struct ThermistorCalCurvePoint {
    pub temp_c: f32,
    pub offset_c: f32,
}

#[derive(Clone)]
pub struct ThermocoupleCalibration {
    pub scale: f32,
    pub offset: f32,
    pub cal_curve: HVec<ThermistorCalCurvePoint, 16>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TemperatureUnit {
    Celsius,
    Fahrenheit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FeedbackCombine {
    Average,
    Median,
    Midrange,
}

#[derive(Clone, Copy)]
pub struct FeedbackSourceConfig {
    pub thermocouple: bool,
    pub probe: [bool; 4],
    pub combine: FeedbackCombine,
}

impl Default for FeedbackSourceConfig {
    fn default() -> Self {
        FeedbackSourceConfig {
            thermocouple: true,
            probe: [false; 4],
            combine: FeedbackCombine::Average,
        }
    }
}

// Checked constructors
//
// Every part of a configuration that came from outside the firmware (an HTTP
// request, or flash) is built through one of these. They take plain values,
// so each source only has to decode its own format into those, and they
// refuse anything the firmware cannot use as entered. The HTTP API reports
// the error; loading from flash uses that part's default instead.
pub type ConfigError = &'static str;

fn all_finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite())
}

impl PIDConfig {
    /// PID Gains are only checked against finite values to give user full flexibility.
    /// Integral limit cannot be negative, as this fails a range check in the PID loop.
    pub fn new(
        gain_p: f32,
        gain_i: f32,
        gain_d: f32,
        integral_limit: f32,
        ff_gain: f32,
        ff_offset: f32,
    ) -> Result<Self, ConfigError> {
        if !all_finite(&[gain_p, gain_i, gain_d, integral_limit, ff_gain, ff_offset]) {
            return Err("PID and feed-forward values must be finite numbers");
        }
        if integral_limit < 0.0 {
            return Err("integral_limit must not be negative");
        }
        Ok(Self { gain_p, gain_i, gain_d, integral_limit, ff_gain, ff_offset })
    }
}

impl ThermistorCalibration {
    /// The Beta model divides by `beta` and by the absolute temperature `t0`,
    /// and takes the log of the resistance, so those cannot be zero to prevent
    /// divide by zero.
    /// A negative beta (a PTC thermistor) is allowed.
    pub fn new(t0_c: f32, r0_ohm: f32, beta: f32) -> Result<Self, ConfigError> {
        if !all_finite(&[t0_c, r0_ohm, beta]) {
            return Err("Thermistor calibration values must be finite numbers");
        }
        if t0_c <= -273.15 {
            return Err("Thermistor t0_c must be above absolute zero");
        }
        if r0_ohm <= 0.0 {
            return Err("Thermistor r0_ohm must be greater than zero");
        }
        if beta == 0.0 {
            return Err("Thermistor beta must not be zero");
        }
        Ok(Self { t0_c, r0_ohm, beta })
    }
}

impl ThermocoupleCalibration {
    pub fn new(
        scale: f32,
        offset: f32,
        curve: &[ThermistorCalCurvePoint],
    ) -> Result<Self, ConfigError> {
        if !all_finite(&[scale, offset]) {
            return Err("Thermocouple scale and offset must be finite numbers");
        }
        if !curve
            .iter()
            .all(|point| all_finite(&[point.temp_c, point.offset_c]))
        {
            return Err("Thermocouple calibration curve values must be finite numbers");
        }
        if !curve.windows(2).all(|pair| pair[0].temp_c < pair[1].temp_c) {
            return Err(
                "Thermocouple calibration curve points must be in strictly increasing order of temperature",
            );
        }
        let cal_curve = HVec::from_slice(curve)
            .map_err(|_| "Thermocouple calibration curve cannot have more than 16 points")?;
        Ok(Self { scale, offset, cal_curve })
    }
}

impl FeedbackSourceConfig {
    pub fn new(
        thermocouple: bool,
        probe: [bool; 4],
        combine: FeedbackCombine,
    ) -> Result<Self, ConfigError> {
        if !thermocouple && !probe.iter().any(|selected| *selected) {
            return Err("At least one temperature feedback source must be selected");
        }
        Ok(Self { thermocouple, probe, combine })
    }
}

impl WifiConfig {
    pub fn new(mode: WifiMode, ssid: &str, password: &str) -> Result<Self, ConfigError> {
        // Checked before converting: `Ssid` would silently truncate.
        if !matches!(ssid.len(), 1..=32) {
            return Err("Invalid SSID length, must be between 1 and 32 characters");
        }
        // A WPA2 passphrase.
        let password_checked = match FixedStr::<63>::try_from(password) {
            Ok(p) if matches!(p.len(), 0 | 8..=63) => p,
            _ => {
                return Err("Invalid password length, must be 0 or between 8 and 63 characters");
            }
        };

        Ok(Self { mode, ssid: ssid.into(), password: password_checked })
    }
}

/// The mDNS hostname becomes the single label `<hostname>.local`.
pub fn mdns_hostname(name: &str) -> Result<FixedStr<63>, ConfigError> {
    let hostname = match FixedStr::<63>::try_from(name) {
        Ok(p) if !name.is_empty() => p,
        _ => {
            return Err("Invalid mDNS host name length, must be between 1 and 63 characters");
        }
    };
    if !hostname
        .as_str()
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || hostname.as_str().starts_with('-')
    {
        return Err(
            "Invalid mDNS characters, only alphanumeric and '-' are allowed, and may not start with '-'",
        );
    }
    Ok(hostname)
}

/// MQTT broker the smoker reports to (doc/contract.md). An empty host means "use the
/// broker compiled into the firmware, if any".
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MqttBroker {
    /// IPv4 address (no DNS on the device yet).
    pub host: FixedStr<64>,
    pub port: u16,
    pub user: FixedStr<32>,
    pub password: FixedStr<64>,
}

impl Default for MqttBroker {
    fn default() -> Self {
        MqttBroker {
            host: FixedStr::try_from("").unwrap(),
            port: 1883,
            user: FixedStr::try_from("").unwrap(),
            password: FixedStr::try_from("").unwrap(),
        }
    }
}

impl MqttBroker {
    /// Checked constructor: host must be empty, a dotted IPv4 address, or a `.local`
    /// mDNS hostname (like `homeassistant.local`).
    pub fn new(host: &str, port: u16, user: &str, password: &str) -> Result<Self, ConfigError> {
        let host = host.trim().trim_end_matches('.');
        if !host.is_empty() && parse_ipv4(host).is_none() && !is_local_hostname(host) {
            return Err("MQTT host must be an IPv4 address or a .local name (e.g. homeassistant.local)");
        }
        if port == 0 {
            return Err("MQTT port must not be 0");
        }
        Ok(MqttBroker {
            host: FixedStr::try_from(host).map_err(|_| "MQTT host too long")?,
            port,
            user: FixedStr::try_from(user).map_err(|_| "MQTT user too long (32 max)")?,
            password: FixedStr::try_from(password).map_err(|_| "MQTT password too long (64 max)")?,
        })
    }
}

/// Parses `a.b.c.d`.
pub fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let mut out = [0u8; 4];
    let mut parts = s.split('.');
    for o in out.iter_mut() {
        *o = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// Whether `s` is a valid `.local` mDNS hostname (e.g. `homeassistant.local`).
pub fn is_local_hostname(s: &str) -> bool {
    let s = s.trim_end_matches('.');
    if s.len() > 64 || s.len() <= ".local".len() {
        return false;
    }
    let Some(prefix) = s.get(..s.len() - ".local".len()) else {
        return false;
    };
    if !s[s.len() - ".local".len()..].eq_ignore_ascii_case(".local") {
        return false;
    }
    prefix.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

#[derive(Clone)]
pub struct DeviceConfig {
    pub pid_config: PIDConfig,
    pub board_ntc_cal: ThermistorCalibration,
    pub probe_cal: [ThermistorCalibration; 4],
    pub thermocouple_cal: ThermocoupleCalibration,
    pub feedback_source: FeedbackSourceConfig,
    pub lid_switch_enable: bool,
    pub display_auto_cycle: bool,
    pub temp_unit: TemperatureUnit,
    pub wifi_config: WifiConfig,
    pub mdns_hostname: FixedStr<63>,
    pub mqtt: MqttBroker,
}

impl Default for DeviceConfig {
    fn default() -> Self {
        DeviceConfig {
            pid_config: PIDConfig {
                gain_p: 5.0,
                gain_i: 0.5,
                gain_d: 1.0,
                integral_limit: 100.0,
                ff_gain: 0.01685,
                ff_offset: 2.4908,
            },

            // Default board NTC calibration values come from calculating thermistor parameters based on the content of
            // lookup table in factory firmware
            board_ntc_cal: ThermistorCalibration { t0_c: 25.0, r0_ohm: 10000.0, beta: 4104.0 },

            // Default probe calibration values come from calculating thermistor parameters based on the content of
            // lookup table in factory firmware
            #[cfg(not(model = "electric_710"))]
            probe_cal: [ThermistorCalibration { t0_c: 25.0, r0_ohm: 230795.0, beta: 4331.0 }; 4],
            #[cfg(model = "electric_710")]
            probe_cal: [crate::electric_710::DEFAULT_PROBE_CAL; 4],

            // Default scale calibration value of 0.00390543072717 (deg F/LSB) scaling comes from reverse engineered firmware.
            // Since we are keeping all our temperatures in C, we need to convert this sensitivity to LSB/degree C
            thermocouple_cal: ThermocoupleCalibration {
                scale: 0.003_905_430_7 * 5.0 / 9.0,
                offset: 0.0,
                cal_curve: HVec::from_slice(MODEL_DEFAULTS.tc_cal_curve).unwrap(),
            },

            feedback_source: FeedbackSourceConfig::default(),

            lid_switch_enable: true,
            display_auto_cycle: !cfg!(model = "electric_710"),
            temp_unit: TemperatureUnit::Fahrenheit,
            wifi_config: match (option_env!("DEFAULT_SSID"), option_env!("DEFAULT_PASSWORD")) {
                (Some(ssid), Some(password)) if !ssid.is_empty() && !password.is_empty() => {
                    WifiConfig::new(WifiMode::Station, ssid, password).unwrap_or_else(|e| {
                        error!("Build-time WiFi network is unusable ({e}), using the default");
                        WifiConfig::default()
                    })
                }
                _ => WifiConfig::default(),
            },
            mdns_hostname: MODEL_DEFAULTS.mdns_hostname.try_into().unwrap(),
            mqtt: MqttBroker::default(),
        }
    }
}

#[embassy_executor::task]
pub async fn device_config_task(
    flash: &'static Mutex<CriticalSectionRawMutex, SharedFlash<'static>>,
) -> ! {
    // Update flash on each config update.
    // Requires locking shared flash object if OTA write is writing image
    let new_config_rcvr = http_config::DEVICE_CONFIG_UPDATE.receiver();
    loop {
        // The 710 also stores its last setpoint here, one small entry at a time.
        #[cfg(model = "electric_710")]
        let config = match embassy_futures::select::select(
            new_config_rcvr.receive(),
            crate::device_state::LAST_SET_SAVE.wait(),
        )
        .await
        {
            embassy_futures::select::Either::First(config) => config,
            embassy_futures::select::Either::Second(c) => {
                crate::nvs::write_last_set_c(flash.lock().await.nvs(), c);
                continue;
            }
        };
        #[cfg(not(model = "electric_710"))]
        let config = new_config_rcvr.receive().await;
        {
            let mut f = flash.lock().await;
            config.save_config(f.nvs());
        }
        DEVICE_CONFIG.sender().send(config);
    }
}

/// Saves the network event log to flash. Writes are coalesced to one per 10
/// minutes unless one is urgent (about to reboot), to spare the flash.
#[cfg(model = "electric_710")]
#[embassy_executor::task]
pub async fn netlog_task(flash: &'static Mutex<CriticalSectionRawMutex, SharedFlash<'static>>) -> ! {
    use crate::network::diag::{NETLOG_SAVE, netlog_text};
    use embassy_futures::select::{Either, select};
    use embassy_time::{Duration, Instant, Timer};
    const SPACING: Duration = Duration::from_secs(10 * 60);
    let mut last_write: Option<Instant> = None;
    loop {
        let mut urgent = NETLOG_SAVE.wait().await;
        if let Some(t) = last_write {
            while !urgent && Instant::now() < t + SPACING {
                match select(Timer::at(t + SPACING), NETLOG_SAVE.wait()).await {
                    Either::First(()) => break,
                    Either::Second(u) => urgent |= u,
                }
            }
        }
        let text = netlog_text();
        crate::nvs::write_netlog(flash.lock().await.nvs(), &text);
        last_write = Some(Instant::now());
    }
}

#[cfg(test)]
mod tests;
