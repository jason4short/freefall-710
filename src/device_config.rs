use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, watch::Watch};
use esp_nvs::{Key, Nvs};
use esp_radio::wifi::Ssid;
use esp_storage::FlashStorage;
use alloc::string::String;

#[allow(unused_imports)] // Allow unused log::info import we don't need to add every time for debugging
use log::{info, error};

use crate::server;

pub static DEVICE_CONFIG: Watch<CriticalSectionRawMutex, DeviceConfig, 1> = Watch::new();

// Create alias for specifc NVS type for convenience
pub type ConfigNvs = Nvs<&'static mut FlashStorage<'static>>;

#[derive(Clone, Copy)]
pub struct FixedStr<const N: usize> {
    len: u16,
    buf: [u8; N],
}

impl<const N: usize> From<FixedStr<N>> for String {
    fn from(s: FixedStr<N>) -> Self {
        let valid = &s.buf[..s.len as usize];
        String::from_utf8_lossy(valid).into_owned()
    }
}

#[derive(Debug)]
pub struct StrTooLongError;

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

#[derive(Clone, Copy)]
pub struct WifiConfig {
    pub ssid: Ssid,
    pub password: FixedStr<256>,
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

#[derive(Clone, Copy)]
pub struct DeviceConfig {
    pub pid_config: PIDConfig,
    pub board_ntc_cal: ThermistorCalibration,
    pub probe_cal: [ThermistorCalibration; 4],
    pub thermocouple_cal: ThermocoupleCalibration,
    pub lid_switch_enable: bool,
    pub wifi_config: Option<WifiConfig>,
}

impl DeviceConfig {
    pub fn default() -> Self {
        DeviceConfig {
            pid_config: PIDConfig {gain_p: 1.0, gain_i: 0.5, gain_d: 3.0, integral_limit: 100.0},

            // Default board NTC calibration values come from calculating thermistor parameters based on the content of
            // lookup table in factory firmware
            board_ntc_cal: ThermistorCalibration {t0_c: 25.0, r0_ohm: 10000.0, beta: 4104.0 },

            // Default probe calibration values come from calculating thermistor parameters based on the content of
            // lookup table in factory firmware
            probe_cal: [ThermistorCalibration {t0_c: 25.0, r0_ohm: 230795.0, beta: 4331.0}; 4],

            // Default scale calibration value of 0.00390543072717 (deg F/LSB) scaling comes from reverse engineered firmware.
            // Since we are keeping all our temperatures in C, we need to convert this sensitivity to LSB/degree C
            thermocouple_cal: ThermocoupleCalibration { scale: 0.00390543072717 * 5.0 / 9.0, offset: 0.0 },

            lid_switch_enable: true,
            wifi_config: Some(WifiConfig {
                ssid: env!("DEFAULT_SSID").into(),
                password: env!("DEFAULT_PASSWORD").try_into().unwrap(),
            })
        }
    }

    pub fn initialize(nvs: &mut ConfigNvs) {
        let config = if namespace_exists(nvs) {
            Self::load_config(nvs)
        } else {
            let default_config = Self::default();
            default_config.save_config(nvs);
            default_config
        };
        DEVICE_CONFIG.sender().send(config);
    }

    pub fn save_config(&self, nvs: &mut ConfigNvs) {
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

        write_bool(nvs, KEY_LID_SW, self.lid_switch_enable);

        match &self.wifi_config {
            Some(wifi) => {
                write_str(nvs, KEY_WIFI_SSID, wifi.ssid.as_str());
                write_str(nvs, KEY_WIFI_PWD, String::from(wifi.password).as_str());
            }
            None => {
                delete_key(nvs, KEY_WIFI_SSID);
                delete_key(nvs, KEY_WIFI_PWD);
            }
        }
    }

    fn load_config(nvs: &mut ConfigNvs) -> DeviceConfig {
        let defaults = DeviceConfig::default();

        let wifi_config = match read_str(nvs, KEY_WIFI_SSID) {
            Some(ssid) => {
                let password = read_str(nvs, KEY_WIFI_PWD)
                    .and_then(|pwd| FixedStr::try_from(pwd.as_str()).ok())
                    .unwrap_or(EMPTY_PASSWORD);
                Some(WifiConfig {
                    ssid: ssid.as_str().into(),
                    password,
                })
            }
            // No SSID key means wifi was explicitly cleared
            None => None,
        };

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
            lid_switch_enable: read_bool(nvs, KEY_LID_SW, defaults.lid_switch_enable),
            wifi_config,
        }
    }
}

impl ThermistorCalibration {
    fn save(&self, nvs: &mut ConfigNvs, keys: &ThermistorKeys) {
        write_f32(nvs, keys.t0, self.t0_c);
        write_f32(nvs, keys.r0, self.r0_ohm);
        write_f32(nvs, keys.beta, self.beta);
    }

    fn load(nvs: &mut ConfigNvs, keys: &ThermistorKeys, default: ThermistorCalibration) -> Self {
        ThermistorCalibration {
            t0_c: read_f32(nvs, keys.t0, default.t0_c),
            r0_ohm: read_f32(nvs, keys.r0, default.r0_ohm),
            beta: read_f32(nvs, keys.beta, default.beta),
        }
    }
}

#[embassy_executor::task]
pub async fn device_config_task(mut nvs: ConfigNvs) {
    // Update flash on each config update
    let new_config_rcvr = server::DEVICE_CONFIG_UPDATE.receiver();
    loop {
        let config = new_config_rcvr.receive().await;
        config.save_config(&mut nvs);
        DEVICE_CONFIG.sender().send(config);
    }
}


//---------------------------------
// Private code for managing storage keys
// --------------------------------

const NAMESPACE: &str = "freefall";

// NVS keys are limited to 15 bytes.
const KEY_GAIN_P: &str = "gain_p";
const KEY_GAIN_I: &str = "gain_i";
const KEY_GAIN_D: &str = "gain_d";
const KEY_INT_LIM: &str = "int_lim";
const KEY_TC_SCALE: &str = "tc_scale";
const KEY_TC_OFFSET: &str = "tc_offset";
const KEY_LID_SW: &str = "lid_sw";
const KEY_WIFI_SSID: &str = "wifi_ssid";
const KEY_WIFI_PWD: &str = "wifi_pwd";

// Key triplet for one ThermistorCalibration; the board NTC and each probe get
// their own set so all five calibrations live under distinct keys.
struct ThermistorKeys {
    t0: &'static str,
    r0: &'static str,
    beta: &'static str,
}

const NTC_KEYS: ThermistorKeys = ThermistorKeys { t0: "ntc_t0", r0: "ntc_r0", beta: "ntc_beta" };
const PROBE_KEYS: [ThermistorKeys; 4] = [
    ThermistorKeys { t0: "p0_t0", r0: "p0_r0", beta: "p0_beta" },
    ThermistorKeys { t0: "p1_t0", r0: "p1_r0", beta: "p1_beta" },
    ThermistorKeys { t0: "p2_t0", r0: "p2_r0", beta: "p2_beta" },
    ThermistorKeys { t0: "p3_t0", r0: "p3_r0", beta: "p3_beta" },
];

const EMPTY_PASSWORD: FixedStr<256> = FixedStr { len: 0, buf: [0u8; 256] };

fn namespace_exists(nvs: &ConfigNvs) -> bool {
    nvs.namespaces().any(|ns| *ns == Key::from_str(NAMESPACE))
}

// NVS has no native float type, so f32 is stored as its raw u32 bit pattern.
fn read_f32(nvs: &mut ConfigNvs, key: &str, default: f32) -> f32 {
    match nvs.get::<u32>(&Key::from_str(NAMESPACE), &Key::from_str(key)) {
        Ok(bits) => f32::from_bits(bits),
        Err(_) => default,
    }
}

fn read_bool(nvs: &mut ConfigNvs, key: &str, default: bool) -> bool {
    nvs.get::<bool>(&Key::from_str(NAMESPACE), &Key::from_str(key))
        .unwrap_or(default)
}

fn read_str(nvs: &mut ConfigNvs, key: &str) -> Option<String> {
    nvs.get::<String>(&Key::from_str(NAMESPACE), &Key::from_str(key)).ok()
}

fn write_f32(nvs: &mut ConfigNvs, key: &str, value: f32) {
    if let Err(e) = nvs.set(&Key::from_str(NAMESPACE), &Key::from_str(key), value.to_bits()) {
        error!("Failed to write {key} to NVS: {e:?}");
    }
}

fn write_bool(nvs: &mut ConfigNvs, key: &str, value: bool) {
    if let Err(e) = nvs.set(&Key::from_str(NAMESPACE), &Key::from_str(key), value) {
        error!("Failed to write {key} to NVS: {e:?}");
    }
}

fn write_str(nvs: &mut ConfigNvs, key: &str, value: &str) {
    if let Err(e) = nvs.set(&Key::from_str(NAMESPACE), &Key::from_str(key), value) {
        error!("Failed to write {key} to NVS: {e:?}");
    }
}

fn delete_key(nvs: &mut ConfigNvs, key: &str) {
    if let Err(e) = nvs.delete(&Key::from_str(NAMESPACE), &Key::from_str(key)) {
        error!("Failed to delete {key} from NVS: {e:?}");
    }
}
