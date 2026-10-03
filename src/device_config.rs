use alloc::string::String;
use alloc::vec::Vec;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex, watch::Watch};
use esp_nvs::Key;
use esp_radio::wifi::Ssid;
use libm::{expf, logf};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::{error, info};

use crate::network::http::config as http_config;
use crate::shared_flash;
use crate::shared_flash::SharedFlash;
use crate::thermistor;

pub static DEVICE_CONFIG: Watch<CriticalSectionRawMutex, DeviceConfig, 1> = Watch::new();

#[derive(Clone, Copy)]
pub struct FixedStr<const N: usize> {
    len: u16,
    buf: [u8; N],
}

impl<const N: usize> PartialEq for FixedStr<N> {
    fn eq(&self, other: &Self) -> bool {
        self.buf[..self.len as usize] == other.buf[..other.len as usize]
    }
}

impl<const N: usize> Eq for FixedStr<N> {}

impl<const N: usize> From<FixedStr<N>> for String {
    fn from(s: FixedStr<N>) -> Self {
        let valid = &s.buf[..s.len as usize];
        String::from_utf8_lossy(valid).into_owned()
    }
}

#[derive(Debug)]
pub struct StrTooLongError;

impl<const N: usize> FixedStr<N> {
    pub fn as_str(&self) -> &str {
        // Safety/invariant: only ever constructed via `TryFrom<&str>`, which
        // copies bytes from a valid `&str`, so this slice is always valid UTF-8.
        core::str::from_utf8(&self.buf[..self.len as usize]).unwrap()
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
        Ok(Self {
            len: bytes.len() as u16,
            buf,
        })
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
    pub password: FixedStr<64>,
}

const DEFAULT_WIFI_PASSWORD: &str = "Gravity800";

impl Default for WifiConfig {
    fn default() -> Self {
        WifiConfig {
            mode: WifiMode::AccessPoint,
            ssid: default_ssid().as_str().into(),
            password: DEFAULT_WIFI_PASSWORD.try_into().unwrap(),
        }
    }
}

fn default_ssid() -> String {
    let mac = esp_hal::efuse::base_mac_address();
    let bytes = mac.as_bytes();
    alloc::format!(
        "freefall_800_{:02X}{:02X}{:02X}",
        bytes[3],
        bytes[4],
        bytes[5]
    )
}

#[derive(Clone, Copy)]
pub struct PIDConfig {
    pub gain_p: f32,
    pub gain_i: f32,
    pub gain_d: f32,
    pub integral_limit: f32,
}

#[derive(Clone, Copy)]
pub struct ThermistorCalibration {
    pub t0_c: f32,
    pub r0_ohm: f32,
    pub beta: f32,
}

#[derive(Clone, Copy)]
pub struct ThermocoupleCalibration {
    pub scale: f32,
    pub offset: f32,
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

#[derive(Clone, Copy)]
pub struct DeviceConfig {
    pub pid_config: PIDConfig,
    pub board_ntc_cal: ThermistorCalibration,
    pub probe_cal: [ThermistorCalibration; 4],
    pub thermocouple_cal: ThermocoupleCalibration,
    pub feedback_source: FeedbackSourceConfig,
    pub lid_switch_enable: bool,
    pub temp_unit: TemperatureUnit,
    pub wifi_config: WifiConfig,
    pub mdns_hostname: FixedStr<63>,
}

impl Default for DeviceConfig {
    fn default() -> Self {
        DeviceConfig {
            pid_config: PIDConfig {
                gain_p: 5.0,
                gain_i: 0.5,
                gain_d: 1.0,
                integral_limit: 100.0,
            },

            // Default board NTC calibration values come from calculating thermistor parameters based on the content of
            // lookup table in factory firmware
            board_ntc_cal: ThermistorCalibration {
                t0_c: 25.0,
                r0_ohm: 10000.0,
                beta: 4104.0,
            },

            // Default probe calibration values come from calculating thermistor parameters based on the content of
            // lookup table in factory firmware
            probe_cal: [ThermistorCalibration {
                t0_c: 25.0,
                r0_ohm: 230795.0,
                beta: 4331.0,
            }; 4],

            // Default scale calibration value of 0.00390543072717 (deg F/LSB) scaling comes from reverse engineered firmware.
            // Since we are keeping all our temperatures in C, we need to convert this sensitivity to LSB/degree C
            thermocouple_cal: ThermocoupleCalibration {
                scale: 0.003_905_430_7 * 5.0 / 9.0,
                offset: 0.0,
            },

            feedback_source: FeedbackSourceConfig::default(),

            lid_switch_enable: true,
            temp_unit: TemperatureUnit::Fahrenheit,
            wifi_config: match (option_env!("DEFAULT_SSID"), option_env!("DEFAULT_PASSWORD")) {
                (Some(ssid), Some(password)) => WifiConfig {
                    mode: WifiMode::Station,
                    ssid: ssid.into(),
                    password: password.try_into().unwrap(),
                },
                _ => WifiConfig::default(),
            },
            mdns_hostname: "freefall800".try_into().unwrap(),
        }
    }
}

impl DeviceConfig {
    pub fn initialize(nvs: &mut shared_flash::FlashNvs) {
        let config = if namespace_exists(nvs, NAMESPACE) {
            Self::load_config(nvs)
        } else {
            // Our DeviceConfig namespace doesn't exist, try to load from factory firmware,
            // if that's not available, then initialize from defaults.
            let config = if namespace_exists(nvs, MIGRATION_NAMESPACE) {
                Self::migrate_config(nvs)
            } else {
                Self::default()
            };
            cleanup_factory_fw_namespaces(nvs);
            config.save_config(nvs);
            config
        };
        DEVICE_CONFIG.sender().send(config);
    }

    pub fn save_config(&self, nvs: &mut shared_flash::FlashNvs) {
        write_f32(nvs, KEY_GAIN_P, self.pid_config.gain_p);
        write_f32(nvs, KEY_GAIN_I, self.pid_config.gain_i);
        write_f32(nvs, KEY_GAIN_D, self.pid_config.gain_d);
        write_f32(nvs, KEY_INT_LIM, self.pid_config.integral_limit);

        self.board_ntc_cal.save(nvs, &NTC_KEYS);
        for (cal, keys) in self.probe_cal.iter().zip(PROBE_KEYS.iter()) {
            cal.save(nvs, keys);
        }

        write_f32(nvs, KEY_TC_SCALE, self.thermocouple_cal.scale);
        write_f32(nvs, KEY_TC_OFFSET, self.thermocouple_cal.offset);

        write_bool(nvs, KEY_FB_TC, self.feedback_source.thermocouple);
        for (selected, key) in self.feedback_source.probe.iter().zip(FB_PROBE_KEYS.iter()) {
            write_bool(nvs, key, *selected);
        }
        write_u8(
            nvs,
            KEY_FB_COMBINE,
            match self.feedback_source.combine {
                FeedbackCombine::Average => 0,
                FeedbackCombine::Median => 1,
                FeedbackCombine::Midrange => 2,
            },
        );

        write_bool(nvs, KEY_LID_SW, self.lid_switch_enable);
        write_bool(
            nvs,
            KEY_TEMP_UNIT,
            matches!(self.temp_unit, TemperatureUnit::Fahrenheit),
        );

        write_str(nvs, KEY_WIFI_SSID, self.wifi_config.ssid.as_str());
        write_str(nvs, KEY_WIFI_PWD, self.wifi_config.password.as_str());
        write_bool(
            nvs,
            KEY_WIFI_MODE,
            matches!(self.wifi_config.mode, WifiMode::AccessPoint),
        );

        write_str(nvs, KEY_MDNS_HOSTNAME, self.mdns_hostname.as_str());
    }

    fn load_config(nvs: &mut shared_flash::FlashNvs) -> DeviceConfig {
        let defaults = DeviceConfig::default();

        let wifi_mode = try_read_bool(nvs, KEY_WIFI_MODE);
        let wifi_ssid: Option<Ssid> = read_str(nvs, KEY_WIFI_SSID).map(|ssid| ssid.as_str().into());
        let wifi_pwd: Option<FixedStr<64>> =
            read_str(nvs, KEY_WIFI_PWD).and_then(|pwd| FixedStr::try_from(pwd.as_str()).ok());

        let wifi_config =
            if let (Some(mode), Some(ssid), Some(password)) = (wifi_mode, wifi_ssid, wifi_pwd) {
                WifiConfig {
                    mode: match mode {
                        true => WifiMode::AccessPoint,
                        false => WifiMode::Station,
                    },
                    ssid,
                    password,
                }
            } else {
                WifiConfig::default()
            };

        let mdns_hostname = read_str(nvs, KEY_MDNS_HOSTNAME)
            .and_then(|s| FixedStr::try_from(s.as_str()).ok())
            .unwrap_or(defaults.mdns_hostname);

        let mut probe_cal = defaults.probe_cal;
        for (cal, keys) in probe_cal.iter_mut().zip(PROBE_KEYS.iter()) {
            *cal = ThermistorCalibration::load(nvs, keys, *cal);
        }

        DeviceConfig {
            pid_config: PIDConfig {
                gain_p: read_f32(nvs, KEY_GAIN_P, defaults.pid_config.gain_p),
                gain_i: read_f32(nvs, KEY_GAIN_I, defaults.pid_config.gain_i),
                gain_d: read_f32(nvs, KEY_GAIN_D, defaults.pid_config.gain_d),
                integral_limit: read_f32(nvs, KEY_INT_LIM, defaults.pid_config.integral_limit),
            },
            board_ntc_cal: ThermistorCalibration::load(nvs, &NTC_KEYS, defaults.board_ntc_cal),
            probe_cal,
            thermocouple_cal: ThermocoupleCalibration {
                scale: read_f32(nvs, KEY_TC_SCALE, defaults.thermocouple_cal.scale),
                offset: read_f32(nvs, KEY_TC_OFFSET, defaults.thermocouple_cal.offset),
            },
            feedback_source: FeedbackSourceConfig {
                thermocouple: read_bool(nvs, KEY_FB_TC, defaults.feedback_source.thermocouple),
                probe: {
                    let mut probe = defaults.feedback_source.probe;
                    for (selected, key) in probe.iter_mut().zip(FB_PROBE_KEYS.iter()) {
                        *selected = read_bool(nvs, key, *selected);
                    }
                    probe
                },
                combine: match read_u8(
                    nvs,
                    KEY_FB_COMBINE,
                    match defaults.feedback_source.combine {
                        FeedbackCombine::Average => 0,
                        FeedbackCombine::Median => 1,
                        FeedbackCombine::Midrange => 2,
                    },
                ) {
                    1 => FeedbackCombine::Median,
                    2 => FeedbackCombine::Midrange,
                    _ => FeedbackCombine::Average,
                },
            },
            lid_switch_enable: read_bool(nvs, KEY_LID_SW, defaults.lid_switch_enable),
            temp_unit: if read_bool(
                nvs,
                KEY_TEMP_UNIT,
                matches!(defaults.temp_unit, TemperatureUnit::Fahrenheit),
            ) {
                TemperatureUnit::Fahrenheit
            } else {
                TemperatureUnit::Celsius
            },
            wifi_config,
            mdns_hostname,
        }
    }

    /// Build a config by importing values from factory firmware
    pub fn migrate_config(nvs: &mut shared_flash::FlashNvs) -> DeviceConfig {
        let mut config = DeviceConfig::default();

        // Seset: thermocouple offset stored as a whole-degree-F offset.
        if let Ok(seset) = nvs.get::<i16>(MIGRATION_NAMESPACE, &Key::from_str("Seset")) {
            config.thermocouple_cal.offset = thermistor::f_offset_to_c(seset as f32);
        }

        // ofet1..ofet4: per-probe offset in degrees F. The old firmware applied
        // it as a flat temperature offset.
        for (i, cal) in config.probe_cal.iter_mut().enumerate() {
            if let Ok(ofet) = nvs.get::<i16>(
                MIGRATION_NAMESPACE,
                &Key::from_str(&alloc::format!("ofet{}", i + 1)),
            ) {
                let offset_c = thermistor::f_offset_to_c(ofet as f32);
                *cal = apply_temp_offset_to_thermistor_cal(*cal, offset_c);
            }
        }

        // xssid/xpwd: wifi credentials stored as blobs. Only adopt them if both
        // are present and non-empty (and the password fits).
        if let (Some(ssid), Some(pwd)) = (
            read_old_blob_string(nvs, MIGRATION_NAMESPACE, "xssid"),
            read_old_blob_string(nvs, MIGRATION_NAMESPACE, "xpwd"),
        ) && !ssid.is_empty()
            && !pwd.is_empty()
            && let Ok(password) = FixedStr::try_from(pwd.as_str())
        {
            config.wifi_config = WifiConfig {
                mode: WifiMode::Station,
                ssid: ssid.as_str().into(),
                password,
            };
        }

        config
    }
}

impl ThermistorCalibration {
    fn save(&self, nvs: &mut shared_flash::FlashNvs, keys: &ThermistorKeys) {
        write_f32(nvs, keys.t0, self.t0_c);
        write_f32(nvs, keys.r0, self.r0_ohm);
        write_f32(nvs, keys.beta, self.beta);
    }

    fn load(
        nvs: &mut shared_flash::FlashNvs,
        keys: &ThermistorKeys,
        default: ThermistorCalibration,
    ) -> Self {
        ThermistorCalibration {
            t0_c: read_f32(nvs, keys.t0, default.t0_c),
            r0_ohm: read_f32(nvs, keys.r0, default.r0_ohm),
            beta: read_f32(nvs, keys.beta, default.beta),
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
        let config = new_config_rcvr.receive().await;
        {
            let mut f = flash.lock().await;
            config.save_config(f.nvs());
        }
        DEVICE_CONFIG.sender().send(config);
    }
}

//---------------------------------
// Private code for managing storage keys
// --------------------------------

type NvsFlags = u64;
enum NvsFlagBit {
    LID_SWITCH = 0,
    TEMP_UNIT = 1,
    WIFI_MODE = 2,
    FEEDBACK_TC_EN = 3,
    FEEDBACK_P0_EN = 4,
    FEEDBACK_P1_EN = 5,
    FEEDBACK_P2_EN = 6,
    FEEDBACK_P3_EN = 7,
}

// Namespace we will use to hold our configuration parameters
const NAMESPACE: &Key = &Key::from_str("freefall");

// Namespace used when migrating from factory firmware
const MIGRATION_NAMESPACE: &Key = &Key::from_str("storage");

// NVS keys are limited to 15 bytes.
const KEY_GAIN_P: &Key = &Key::from_str("gain_p");
const KEY_GAIN_I: &Key = &Key::from_str("gain_i");
const KEY_GAIN_D: &Key = &Key::from_str("gain_d");
const KEY_INT_LIM: &Key = &Key::from_str("int_lim");
const KEY_TC_SCALE: &Key = &Key::from_str("tc_scale");
const KEY_TC_OFFSET: &Key = &Key::from_str("tc_offset");
const KEY_FB_TC: &Key = &Key::from_str("fb_tc");
const KEY_FB_COMBINE: &Key = &Key::from_str("fb_comb");
const FB_PROBE_KEYS: [&Key; 4] = [
    &Key::from_str("fb_p0"),
    &Key::from_str("fb_p1"),
    &Key::from_str("fb_p2"),
    &Key::from_str("fb_p3"),
];
const KEY_LID_SW: &Key = &Key::from_str("lid_sw");
const KEY_TEMP_UNIT: &Key = &Key::from_str("temp_unit");
const KEY_WIFI_SSID: &Key = &Key::from_str("wifi_ssid");
const KEY_WIFI_PWD: &Key = &Key::from_str("wifi_pwd");
const KEY_WIFI_MODE: &Key = &Key::from_str("wifi_mode");
const KEY_MDNS_HOSTNAME: &Key = &Key::from_str("mdns_host");

// Key triplet for one ThermistorCalibration; the board NTC and each probe get
// their own set so all five calibrations live under distinct keys.
struct ThermistorKeys {
    t0: &'static Key,
    r0: &'static Key,
    beta: &'static Key,
}

const NTC_KEYS: ThermistorKeys = ThermistorKeys {
    t0: &Key::from_str("ntc_t0"),
    r0: &Key::from_str("ntc_r0"),
    beta: &Key::from_str("ntc_beta"),
};
const PROBE_KEYS: [ThermistorKeys; 4] = [
    ThermistorKeys {
        t0: &Key::from_str("p0_t0"),
        r0: &Key::from_str("p0_r0"),
        beta: &Key::from_str("p0_beta"),
    },
    ThermistorKeys {
        t0: &Key::from_str("p1_t0"),
        r0: &Key::from_str("p1_r0"),
        beta: &Key::from_str("p1_beta"),
    },
    ThermistorKeys {
        t0: &Key::from_str("p2_t0"),
        r0: &Key::from_str("p2_r0"),
        beta: &Key::from_str("p2_beta"),
    },
    ThermistorKeys {
        t0: &Key::from_str("p3_t0"),
        r0: &Key::from_str("p3_r0"),
        beta: &Key::from_str("p3_beta"),
    },
];

fn namespace_exists(nvs: &shared_flash::FlashNvs, namespace: &Key) -> bool {
    nvs.namespaces().any(|ns| *ns == *namespace)
}

fn nvs_flag_get(flags: NvsFlags, bit: NvsFlagBit) -> bool {
    let mask = 1 << (bit as u64);
    (flags & mask) != 0
}

fn nvs_flag_set(flags: NvsFlags, bit: NvsFlagBit, value: bool) -> NvsFlags {
    let mask = 1 << (bit as u64);
    if value { flags | mask } else { flags & !mask }
}

fn try_read_nvs_flags(nvs: &mut shared_flash::FlashNvs, key: &Key) -> Option<NvsFlags> {
    nvs.get::<NvsFlags>(NAMESPACE, key).ok()
}

fn read_nvs_flags(nvs: &mut shared_flash::FlashNvs, key: &Key, default: NvsFlags) -> NvsFlags {
    try_read_nvs_flags(nvs, key).unwrap_or(default)
}

// NVS has no native float type, so f32 is stored as its raw u32 bit pattern.
fn read_f32(nvs: &mut shared_flash::FlashNvs, key: &Key, default: f32) -> f32 {
    match nvs.get::<u32>(NAMESPACE, key) {
        Ok(bits) => f32::from_bits(bits),
        Err(_) => default,
    }
}

fn read_f32_packed(nvs: &mut shared_flash::FlashNvs, key: &Key, default: [f32; 2]) -> [f32; 2] {
    match nvs.get::<u64>(NAMESPACE, key) {
        Ok(bits) => {
            let low = (bits & 0xFFFF_FFFF) as u32;
            let high = (bits >> 32) as u32;
            [f32::from_bits(low), f32::from_bits(high)]
        }
        Err(_) => default,
    }
}

fn try_read_bool(nvs: &mut shared_flash::FlashNvs, key: &Key) -> Option<bool> {
    nvs.get::<bool>(NAMESPACE, key).ok()
}

fn read_bool(nvs: &mut shared_flash::FlashNvs, key: &Key, default: bool) -> bool {
    try_read_bool(nvs, key).unwrap_or(default)
}

fn read_u8(nvs: &mut shared_flash::FlashNvs, key: &Key, default: u8) -> u8 {
    nvs.get::<u8>(NAMESPACE, key).unwrap_or(default)
}

fn read_u8_packed(nvs: &mut shared_flash::FlashNvs, key: &Key, default: [u8; 8]) -> [u8; 8] {
    match nvs.get::<u64>(NAMESPACE, key) {
        Ok(bits) => [
            (bits & 0xFF) as u8,
            ((bits >> 8) & 0xFF) as u8,
            ((bits >> 16) & 0xFF) as u8,
            ((bits >> 24) & 0xFF) as u8,
            ((bits >> 32) & 0xFF) as u8,
            ((bits >> 40) & 0xFF) as u8,
            ((bits >> 48) & 0xFF) as u8,
            ((bits >> 56) & 0xFF) as u8,
        ],
        Err(_) => default,
    }
}

fn read_str(nvs: &mut shared_flash::FlashNvs, key: &Key) -> Option<String> {
    nvs.get::<String>(NAMESPACE, key).ok()
}

fn nvs_flags_write(nvs: &mut shared_flash::FlashNvs, key: &Key, flags: NvsFlags) {
    if let Err(e) = nvs.set(NAMESPACE, key, flags) {
        error!("Failed to write {key:?} to NVS: {e:?}");
    }
}

fn write_f32(nvs: &mut shared_flash::FlashNvs, key: &Key, value: f32) {
    if let Err(e) = nvs.set(NAMESPACE, key, value.to_bits()) {
        error!("Failed to write {key:?} to NVS: {e:?}");
    }
}

fn write_f32_packed(nvs: &mut shared_flash::FlashNvs, key: &Key, value: [f32; 2]) {
    let bits = (value[1].to_bits() as u64) << 32 | (value[0].to_bits() as u64);
    if let Err(e) = nvs.set(NAMESPACE, key, bits) {
        error!("Failed to write {key:?} to NVS: {e:?}");
    }
}

fn write_bool(nvs: &mut shared_flash::FlashNvs, key: &Key, value: bool) {
    if let Err(e) = nvs.set(NAMESPACE, key, value) {
        error!("Failed to write {key:?} to NVS: {e:?}");
    }
}

fn write_u8(nvs: &mut shared_flash::FlashNvs, key: &Key, value: u8) {
    if let Err(e) = nvs.set(NAMESPACE, key, value) {
        error!("Failed to write {key:?} to NVS: {e:?}");
    }
}

fn write_u8_packed(nvs: &mut shared_flash::FlashNvs, key: &Key, value: [u8; 8]) {
    let bits = (value[7] as u64) << 56
        | (value[6] as u64) << 48
        | (value[5] as u64) << 40
        | (value[4] as u64) << 32
        | (value[3] as u64) << 24
        | (value[2] as u64) << 16
        | (value[1] as u64) << 8
        | (value[0] as u64);
    if let Err(e) = nvs.set(NAMESPACE, key, bits) {
        error!("Failed to write {key:?} to NVS: {e:?}");
    }
}

fn write_str(nvs: &mut shared_flash::FlashNvs, key: &Key, value: &str) {
    if let Err(e) = nvs.set(NAMESPACE, key, value) {
        error!("Failed to write {key:?} to NVS: {e:?}");
    }
}

// Read a string the old firmware stored as a NUL-padded blob. Returns None if
// the key is missing/unreadable or the bytes aren't valid UTF-8.
fn read_old_blob_string(
    nvs: &mut shared_flash::FlashNvs,
    namespace: &Key,
    key: &str,
) -> Option<String> {
    let bytes = nvs.get::<Vec<u8>>(namespace, &Key::from_str(key)).ok()?;
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    core::str::from_utf8(&bytes[..end]).ok().map(String::from)
}

// Fold a flat temperature offset into a thermistor's Beta-model parameters.
//
// A constant temperature offset can't be represented exactly by the Beta model
// (R = R0*exp(beta*(1/T - 1/T0))), so we do a two-point recalibration: take two
// points on the current calibration curve at 25C and 100C, shift both
// by the offset, and solve the linearized model 1/T = A + B*ln(R) exactly
// through them. beta = 1/B and T0 are recovered from the fit; R0 is held fixed
// because the Beta model has only two independent degrees of freedom (R0 is
// just the reference anchor).
fn apply_temp_offset_to_thermistor_cal(
    cal: ThermistorCalibration,
    offset_c: f32,
) -> ThermistorCalibration {
    if offset_c == 0.0 {
        return cal;
    }

    const KELVIN: f32 = 273.15;
    const T1_C: f32 = 25.0;
    const T2_C: f32 = 100.0;

    let t0_k = cal.t0_c + KELVIN;
    let r_at = |t_c: f32| cal.r0_ohm * expf(cal.beta * (1.0 / (t_c + KELVIN) - 1.0 / t0_k));
    let (x1, x2) = (logf(r_at(T1_C)), logf(r_at(T2_C)));
    let (y1, y2) = (
        1.0 / (T1_C + KELVIN + offset_c),
        1.0 / (T2_C + KELVIN + offset_c),
    );

    // y = A + B*x, where B = 1/beta and A = 1/T0 - B*ln(R0).
    let b = (y1 - y2) / (x1 - x2);
    let a = y1 - b * x1;

    let t0_new_k = 1.0 / (a + b * logf(cal.r0_ohm));

    ThermistorCalibration {
        t0_c: t0_new_k - KELVIN,
        r0_ohm: cal.r0_ohm,
        beta: 1.0 / b,
    }
}

/// Iterate over the existing NVS namespaces and delete any values from the old factory firmware namespaces that
/// will be automatically recreated if the device is reset back to factory firmware. We do this before writing any
/// of our NVS keys to make sure space is freed up.
/// These namespaces store "temporary" values and have no need to be persisted:
/// - "phy"          - RF PHY calibration values, recreated by ESP-IDF calibration on boot if missing
/// - "nvs.net80211" - WiFi connection parameters, reinitialized by factory firmware on boot if missing
/// - "misc"         - Appears to store some kind of firmware log information. Only key is a "log" blob.
///
/// The remaining namespaces are kept in case someone wants to roll back to factory firmware and didn't back up their
/// NVS partition.
fn cleanup_factory_fw_namespaces(nvs: &mut shared_flash::FlashNvs) {
    const CLEANUP_NAMESPACES: [Key; 3] = [
        Key::from_str("phy"),
        Key::from_str("nvs.net80211"),
        Key::from_str("misc"),
    ];

    let del_keys: Vec<(Key, Key)> = nvs
        .keys()
        .filter_map(|ns_key| {
            ns_key
                .ok()
                .filter(|(ns, _)| CLEANUP_NAMESPACES.contains(ns))
        })
        .collect();

    for (ns, key) in del_keys {
        _ = nvs.delete(&ns, &key);
    }
}
