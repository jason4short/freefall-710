use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, watch::Watch};
use embedded_storage::{ReadStorage, Storage};
use esp_bootloader_esp_idf::partitions::FlashRegion;
use esp_radio::wifi::Ssid;
use esp_storage::FlashStorage;
use alloc::string::String;
use core::mem;

#[allow(unused_imports)] // Allow unused log::info import we don't need to add every time for debugging
use log::{info, error};

use crate::server;

pub static DEVICE_CONFIG: Watch<CriticalSectionRawMutex, DeviceConfig, 1> = Watch::new();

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
            gain_p: 5.0,
            gain_i: 0.5,
            gain_d: 1.0,
            integral_limit: 100.0,
            lid_switch_enable: true,
            wifi_config: Some(WifiConfig {
                ssid: env!("DEFAULT_SSID").into(),
                password: env!("DEFAULT_PASSWORD").try_into().unwrap(),
            })
        }
    }

    pub fn initialize<S: Storage>(nvs_storage: &mut S) {
        let flash_config = Self::load_config(nvs_storage);
        match flash_config {
            Some(config) => {
                DEVICE_CONFIG.sender().send(config);
            }
            None => {
                let default_config = Self::default();
                default_config.save_config(nvs_storage);
                DEVICE_CONFIG.sender().send(default_config);
            }
        }
    }

    pub fn save_config<S: Storage>(&self, storage: &mut S) {
        let buf = self.serialize();
        match storage.write(0, &buf) {
            Ok(_) => {}
            Err(_) => {
                log::error!("Failed to write config to flash");
            }
        }
    }

    fn load_config<S: ReadStorage>(storage: &mut S) -> Option<DeviceConfig> {
        let mut buf = [0u8; TOTAL_SIZE];
        match storage.read(0, &mut buf) {
            Ok(_) => DeviceConfig::deserialize(&buf),
            Err(_) => None,
        }
    }

}

#[embassy_executor::task]
pub async fn device_config_task(mut nvs_storage: FlashRegion<'static, FlashStorage<'static>>) {
    // Update flash on each config update
    let new_config_rcvr = server::DEVICE_CONFIG_UPDATE.receiver();
    loop {
        let config = new_config_rcvr.receive().await;
        config.save_config(&mut nvs_storage);
        DEVICE_CONFIG.sender().send(config);
    }
}


//---------------------------------
// Private code for managing low level flash layout below
// --------------------------------


const MAGIC_WORD_CODE: u32 = 0x1234_4567;
const MAGIC_WORD_SIZE: usize = mem::size_of::<u32>();
const CONFIG_SIZE: usize = mem::size_of::<DeviceConfig>();
const TOTAL_SIZE: usize = MAGIC_WORD_SIZE + CONFIG_SIZE;

impl DeviceConfig {
    fn serialize(&self) -> [u8; TOTAL_SIZE] {
        let mut buf = [0u8; TOTAL_SIZE];

        // Magic word is located before config data
        buf[..MAGIC_WORD_SIZE].copy_from_slice(&MAGIC_WORD_CODE.to_le_bytes());

        let config_bytes: &[u8] = unsafe {
            core::slice::from_raw_parts(
                self as *const DeviceConfig as *const u8,
                CONFIG_SIZE,
            )
        };
        buf[MAGIC_WORD_SIZE..].copy_from_slice(config_bytes);
        buf
    }

    fn deserialize(buf: &[u8; TOTAL_SIZE]) -> Option<Self> {
        let magic = u32::from_le_bytes(buf[..MAGIC_WORD_SIZE].try_into().unwrap());
        if magic != MAGIC_WORD_CODE {
            return None;
        }
        let config: DeviceConfig = unsafe {
            core::ptr::read_unaligned(buf[MAGIC_WORD_SIZE..].as_ptr() as *const DeviceConfig)
        };
        Some(config)
    }
}