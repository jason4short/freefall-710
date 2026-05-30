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
pub struct DeviceConfig {
    pub gain_p: f32,
    pub gain_i: f32,
    pub gain_d: f32,
    pub integral_limit: f32,
    pub lid_switch_enable: bool,
    pub wifi_config: Option<WifiConfig>,
}

impl DeviceConfig {
    pub fn default() -> Self {
        DeviceConfig {
            gain_p: 1.0,
            gain_i: 0.5,
            gain_d: 3.0,
            integral_limit: 100.0,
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
        write_f32(nvs, KEY_GAIN_P, self.gain_p);
        write_f32(nvs, KEY_GAIN_I, self.gain_i);
        write_f32(nvs, KEY_GAIN_D, self.gain_d);
        write_f32(nvs, KEY_INT_LIM, self.integral_limit);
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

        DeviceConfig {
            gain_p: read_f32(nvs, KEY_GAIN_P, defaults.gain_p),
            gain_i: read_f32(nvs, KEY_GAIN_I, defaults.gain_i),
            gain_d: read_f32(nvs, KEY_GAIN_D, defaults.gain_d),
            integral_limit: read_f32(nvs, KEY_INT_LIM, defaults.integral_limit),
            lid_switch_enable: read_bool(nvs, KEY_LID_SW, defaults.lid_switch_enable),
            wifi_config,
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
const KEY_LID_SW: &str = "lid_sw";
const KEY_WIFI_SSID: &str = "wifi_ssid";
const KEY_WIFI_PWD: &str = "wifi_pwd";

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
