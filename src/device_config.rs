use alloc::string::String;
use alloc::vec::Vec;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex, watch::Watch};
use esp_nvs::Key;
use esp_nvs::error::Error as NvsError;
use esp_radio::wifi::Ssid;
use heapless::Vec as HVec;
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
        Ok(Self { len: bytes.len() as u16, buf })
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

#[derive(Clone, Copy)]
pub struct PIDConfig {
    pub gain_p: f32,
    pub gain_i: f32,
    pub gain_d: f32,
    pub integral_limit: f32,
    pub ff_gain: f32,
    pub ff_offset: f32,
}

#[derive(Clone, Copy)]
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

#[derive(Clone)]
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
                ff_gain: 0.01685,
                ff_offset: 2.4908,
            },

            // Default board NTC calibration values come from calculating thermistor parameters based on the content of
            // lookup table in factory firmware
            board_ntc_cal: ThermistorCalibration { t0_c: 25.0, r0_ohm: 10000.0, beta: 4104.0 },

            // Default probe calibration values come from calculating thermistor parameters based on the content of
            // lookup table in factory firmware
            probe_cal: [ThermistorCalibration { t0_c: 25.0, r0_ohm: 230795.0, beta: 4331.0 }; 4],

            // Default scale calibration value of 0.00390543072717 (deg F/LSB) scaling comes from reverse engineered firmware.
            // Since we are keeping all our temperatures in C, we need to convert this sensitivity to LSB/degree C
            thermocouple_cal: ThermocoupleCalibration {
                scale: 0.003_905_430_7 * 5.0 / 9.0,
                offset: 0.0,
                cal_curve: HVec::from_slice(MODEL_DEFAULTS.tc_cal_curve).unwrap(),
            },

            feedback_source: FeedbackSourceConfig::default(),

            lid_switch_enable: true,
            temp_unit: TemperatureUnit::Fahrenheit,
            wifi_config: match (option_env!("DEFAULT_SSID"), option_env!("DEFAULT_PASSWORD")) {
                (Some(ssid), Some(password)) if !ssid.is_empty() && !password.is_empty() => {
                    WifiConfig {
                        mode: WifiMode::Station,
                        ssid: ssid.into(),
                        password: password.try_into().unwrap(),
                    }
                }
                _ => WifiConfig::default(),
            },
            mdns_hostname: MODEL_DEFAULTS.mdns_hostname.try_into().unwrap(),
        }
    }
}

impl DeviceConfig {
    pub fn initialize(nvs: &mut shared_flash::FlashNvs) {
        let config = if namespace_exists(nvs, NAMESPACE) {
            let (config, rev) = Self::load_config(nvs);

            // Upgrade NVS revision if needed. After writing the new NVS format, clean up any removed entries
            if rev < NVS_CURRENT_REVISION {
                config.save_config(nvs);

                for r in rev..NVS_CURRENT_REVISION {
                    if r == 0 {
                        delete_entries_r0(nvs)
                    }
                }
            }

            config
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
        let mut flags = NvsFlags::new();

        write_f32_packed(
            nvs,
            R1_KEY_GAIN_P_I,
            [self.pid_config.gain_p, self.pid_config.gain_i],
        );
        write_f32_packed(
            nvs,
            R1_KEY_GAIN_D_INT_LIM,
            [self.pid_config.gain_d, self.pid_config.integral_limit],
        );
        write_f32_packed(
            nvs,
            R1_KEY_FF_GAIN_OFFSET,
            [self.pid_config.ff_gain, self.pid_config.ff_offset],
        );

        r1_write_thermistor_cals(
            nvs,
            &[
                self.board_ntc_cal,
                self.probe_cal[0],
                self.probe_cal[1],
                self.probe_cal[2],
                self.probe_cal[3],
            ],
        );

        self.thermocouple_cal.r1_write(nvs);

        flags = flags.set(NvsFlagBit::FeedbackTcEn, self.feedback_source.thermocouple);
        flags = flags.set(NvsFlagBit::FeedbackP0En, self.feedback_source.probe[0]);
        flags = flags.set(NvsFlagBit::FeedbackP1En, self.feedback_source.probe[1]);
        flags = flags.set(NvsFlagBit::FeedbackP2En, self.feedback_source.probe[2]);
        flags = flags.set(NvsFlagBit::FeedbackP3En, self.feedback_source.probe[3]);
        write_u8(
            nvs,
            R1_KEY_FB_COMBINE,
            match self.feedback_source.combine {
                FeedbackCombine::Average => 0,
                FeedbackCombine::Median => 1,
                FeedbackCombine::Midrange => 2,
            },
        );

        flags = flags.set(NvsFlagBit::LidSwitch, self.lid_switch_enable);
        flags = flags.set(
            NvsFlagBit::TempUnit,
            matches!(self.temp_unit, TemperatureUnit::Fahrenheit),
        );

        write_str(nvs, R1_KEY_WIFI_SSID, self.wifi_config.ssid.as_str());
        write_str(nvs, R1_KEY_WIFI_PWD, self.wifi_config.password.as_str());
        flags = flags.set(
            NvsFlagBit::WifiMode,
            matches!(self.wifi_config.mode, WifiMode::AccessPoint),
        );

        write_str(nvs, R1_KEY_MDNS_HOSTNAME, self.mdns_hostname.as_str());

        // Write accumulated flag bits
        flags.write(nvs, R1_KEY_FLAGS);

        // Update the NVS identifiers
        write_u8_packed(
            nvs,
            KEY_IDENTITY,
            [
                NVS_CURRENT_REVISION,
                FW_CURRENT_VERSION_MAJOR,
                FW_CURRENT_VERSION_MINOR,
                FW_CURRENT_VERSION_PATCH,
                0,
                0,
                0,
                0,
            ],
        );
    }

    fn load_config(nvs: &mut shared_flash::FlashNvs) -> (DeviceConfig, u8) {
        let [nvs_rev, _ver_major, _ver_minor, _ver_patch, ..] =
            read_u8_packed(nvs, KEY_IDENTITY, [0; 8]);

        match nvs_rev {
            0 => {
                cleanup_factory_fw_namespaces(nvs); // Since firmware using NVS revision 0 did not clean up any factory firmware namespaces
                (Self::load_config_r0(nvs), 0)
            }
            1 => (Self::load_config_r1(nvs), 1),
            _ => (DeviceConfig::default(), NVS_CURRENT_REVISION),
        }
    }

    fn load_config_r0(nvs: &mut shared_flash::FlashNvs) -> DeviceConfig {
        let defaults = DeviceConfig::default();

        let wifi_mode = try_read_bool(nvs, R0_KEY_WIFI_MODE);
        let wifi_ssid: Option<Ssid> =
            read_str(nvs, R0_KEY_WIFI_SSID).map(|ssid| ssid.as_str().into());
        let wifi_pwd: Option<FixedStr<64>> =
            read_str(nvs, R0_KEY_WIFI_PWD).and_then(|pwd| FixedStr::try_from(pwd.as_str()).ok());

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

        let mdns_hostname = read_str(nvs, R0_KEY_MDNS_HOSTNAME)
            .and_then(|s| FixedStr::try_from(s.as_str()).ok())
            .unwrap_or(defaults.mdns_hostname);

        let mut probe_cal = defaults.probe_cal;
        for (cal, keys) in probe_cal.iter_mut().zip(R0_KEYS_PROBE.iter()) {
            *cal = ThermistorCalibration::r0_load(nvs, keys, *cal);
        }

        DeviceConfig {
            pid_config: PIDConfig {
                gain_p: read_f32(nvs, R0_KEY_GAIN_P, defaults.pid_config.gain_p),
                gain_i: read_f32(nvs, R0_KEY_GAIN_I, defaults.pid_config.gain_i),
                gain_d: read_f32(nvs, R0_KEY_GAIN_D, defaults.pid_config.gain_d),
                integral_limit: read_f32(nvs, R0_KEY_INT_LIM, defaults.pid_config.integral_limit),
                ff_gain: defaults.pid_config.ff_gain,
                ff_offset: defaults.pid_config.ff_offset,
            },
            board_ntc_cal: ThermistorCalibration::r0_load(
                nvs,
                &R0_KEYS_NTC,
                defaults.board_ntc_cal,
            ),
            probe_cal,
            thermocouple_cal: ThermocoupleCalibration {
                scale: read_f32(nvs, R0_KEY_TC_SCALE, defaults.thermocouple_cal.scale),
                offset: read_f32(nvs, R0_KEY_TC_OFFSET, defaults.thermocouple_cal.offset),
                cal_curve: defaults.thermocouple_cal.cal_curve,
            },
            feedback_source: FeedbackSourceConfig {
                thermocouple: read_bool(nvs, R0_KEY_FB_TC, defaults.feedback_source.thermocouple),
                probe: {
                    let mut probe = defaults.feedback_source.probe;
                    for (selected, key) in probe.iter_mut().zip(R0_KEYS_FB_PROBE.iter()) {
                        *selected = read_bool(nvs, key, *selected);
                    }
                    probe
                },
                combine: match read_u8(
                    nvs,
                    R0_KEY_FB_COMBINE,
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
            lid_switch_enable: read_bool(nvs, R0_KEY_LID_SW, defaults.lid_switch_enable),
            temp_unit: if read_bool(
                nvs,
                R0_KEY_TEMP_UNIT,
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

    fn load_config_r1(nvs: &mut shared_flash::FlashNvs) -> DeviceConfig {
        let defaults = DeviceConfig::default();

        let mut default_flags = NvsFlags::new();
        default_flags = default_flags.set(
            NvsFlagBit::FeedbackTcEn,
            defaults.feedback_source.thermocouple,
        );
        default_flags =
            default_flags.set(NvsFlagBit::FeedbackP0En, defaults.feedback_source.probe[0]);
        default_flags =
            default_flags.set(NvsFlagBit::FeedbackP1En, defaults.feedback_source.probe[1]);
        default_flags =
            default_flags.set(NvsFlagBit::FeedbackP2En, defaults.feedback_source.probe[2]);
        default_flags =
            default_flags.set(NvsFlagBit::FeedbackP3En, defaults.feedback_source.probe[3]);
        default_flags = default_flags.set(NvsFlagBit::LidSwitch, defaults.lid_switch_enable);
        default_flags = default_flags.set(
            NvsFlagBit::TempUnit,
            matches!(defaults.temp_unit, TemperatureUnit::Fahrenheit),
        );
        default_flags = default_flags.set(
            NvsFlagBit::WifiMode,
            matches!(defaults.wifi_config.mode, WifiMode::AccessPoint),
        );

        let flags = NvsFlags::read(nvs, R1_KEY_FLAGS, default_flags);

        let wifi_mode = flags.get(NvsFlagBit::WifiMode);
        let wifi_ssid: Option<Ssid> =
            read_str(nvs, R1_KEY_WIFI_SSID).map(|ssid| ssid.as_str().into());
        let wifi_pwd: Option<FixedStr<64>> =
            read_str(nvs, R1_KEY_WIFI_PWD).and_then(|pwd| FixedStr::try_from(pwd.as_str()).ok());

        let wifi_config =
            if let (mode, Some(ssid), Some(password)) = (wifi_mode, wifi_ssid, wifi_pwd) {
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

        let mdns_hostname = read_str(nvs, R1_KEY_MDNS_HOSTNAME)
            .and_then(|s| FixedStr::try_from(s.as_str()).ok())
            .unwrap_or(defaults.mdns_hostname);

        let thermistor_cal = r1_read_thermistor_cals(
            nvs,
            [
                defaults.board_ntc_cal,
                defaults.probe_cal[0],
                defaults.probe_cal[1],
                defaults.probe_cal[2],
                defaults.probe_cal[3],
            ],
        );

        let mut pid_config = PIDConfig {
            gain_p: 0.0,
            gain_i: 0.0,
            gain_d: 0.0,
            integral_limit: 0.0,
            ff_gain: 0.0,
            ff_offset: 0.0,
        };
        [pid_config.gain_p, pid_config.gain_i] = read_f32_packed(
            nvs,
            R1_KEY_GAIN_P_I,
            [defaults.pid_config.gain_p, defaults.pid_config.gain_i],
        );
        [pid_config.gain_d, pid_config.integral_limit] = read_f32_packed(
            nvs,
            R1_KEY_GAIN_D_INT_LIM,
            [
                defaults.pid_config.gain_d,
                defaults.pid_config.integral_limit,
            ],
        );
        [pid_config.ff_gain, pid_config.ff_offset] = read_f32_packed(
            nvs,
            R1_KEY_FF_GAIN_OFFSET,
            [defaults.pid_config.ff_gain, defaults.pid_config.ff_offset],
        );

        DeviceConfig {
            pid_config,
            board_ntc_cal: thermistor_cal[0],
            probe_cal: thermistor_cal[1..5].try_into().unwrap(),
            thermocouple_cal: ThermocoupleCalibration::r1_read(nvs, defaults.thermocouple_cal),
            feedback_source: FeedbackSourceConfig {
                thermocouple: flags.get(NvsFlagBit::FeedbackTcEn),
                probe: [
                    flags.get(NvsFlagBit::FeedbackP0En),
                    flags.get(NvsFlagBit::FeedbackP1En),
                    flags.get(NvsFlagBit::FeedbackP2En),
                    flags.get(NvsFlagBit::FeedbackP3En),
                ],
                combine: match read_u8(
                    nvs,
                    R1_KEY_FB_COMBINE,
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
            lid_switch_enable: flags.get(NvsFlagBit::LidSwitch),
            temp_unit: if flags.get(NvsFlagBit::TempUnit) {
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
            config.wifi_config =
                WifiConfig { mode: WifiMode::Station, ssid: ssid.as_str().into(), password };
        }

        config
    }
}

impl ThermocoupleCalibration {
    fn r1_write(&self, nvs: &mut shared_flash::FlashNvs) {
        write_f32_packed(nvs, R1_KEY_TC_CAL, [self.scale, self.offset]);

        let mut curve_bytes: Vec<u8> =
            Vec::with_capacity(self.cal_curve.len() * 2 * size_of::<f32>());
        for cal in self.cal_curve.iter() {
            curve_bytes.extend_from_slice(&cal.temp_c.to_bits().to_le_bytes());
            curve_bytes.extend_from_slice(&cal.offset_c.to_bits().to_le_bytes());
        }
        if let Err(e) = nvs.set::<&[u8]>(NAMESPACE, R1_KEY_TC_CAL_CURVE, &curve_bytes) {
            error!("Failed to write thermocouple calibration curve to NVS: {e:?}");
        }
    }

    fn r1_read(nvs: &mut shared_flash::FlashNvs, default: ThermocoupleCalibration) -> Self {
        let mut cal = default.clone();
        [cal.scale, cal.offset] =
            read_f32_packed(nvs, R1_KEY_TC_CAL, [default.scale, default.offset]);

        if let Ok(curve_bytes) = nvs.get::<Vec<u8>>(NAMESPACE, R1_KEY_TC_CAL_CURVE)
            && curve_bytes.len() <= (16 * 2 * size_of::<f32>())
            && curve_bytes.len() % (2 * size_of::<f32>()) == 0
        {
            // Check length is a multiple of the entry size
            cal.cal_curve.clear();
            for i in 0..(curve_bytes.len() / (2 * size_of::<f32>())) {
                let offset = i * 2 * size_of::<f32>();
                _ = cal.cal_curve.push(ThermistorCalCurvePoint {
                    temp_c: f32::from_bits(u32::from_le_bytes(
                        curve_bytes[offset..offset + 4].try_into().unwrap(),
                    )),
                    offset_c: f32::from_bits(u32::from_le_bytes(
                        curve_bytes[offset + 4..offset + 8].try_into().unwrap(),
                    )),
                });
            }
        }

        cal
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

const fn parse_u8(s: &str) -> u8 {
    match u8::from_str_radix(s, 10) {
        Ok(v) => v,
        Err(_) => panic!("version component is not a valid u8"),
    }
}

const NVS_CURRENT_REVISION: u8 = 1;
const FW_CURRENT_VERSION_MAJOR: u8 = parse_u8(env!("CARGO_PKG_VERSION_MAJOR"));
const FW_CURRENT_VERSION_MINOR: u8 = parse_u8(env!("CARGO_PKG_VERSION_MINOR"));
const FW_CURRENT_VERSION_PATCH: u8 = parse_u8(env!("CARGO_PKG_VERSION_PATCH"));

#[derive(Clone, Copy)]
struct NvsFlags(u64);

enum NvsFlagBit {
    LidSwitch = 0,
    TempUnit = 1,
    WifiMode = 2,
    FeedbackTcEn = 3,
    FeedbackP0En = 4,
    FeedbackP1En = 5,
    FeedbackP2En = 6,
    FeedbackP3En = 7,
}

// Namespace we will use to hold our configuration parameters
const NAMESPACE: &Key = &Key::from_str("freefall");

// Namespace used when migrating from factory firmware
const MIGRATION_NAMESPACE: &Key = &Key::from_str("storage");

const KEY_IDENTITY: &Key = &Key::from_str("identity");

// Rev0 NVS keys (limited to 15 bytes)
const R0_KEY_GAIN_P: &Key = &Key::from_str("gain_p");
const R0_KEY_GAIN_I: &Key = &Key::from_str("gain_i");
const R0_KEY_GAIN_D: &Key = &Key::from_str("gain_d");
const R0_KEY_INT_LIM: &Key = &Key::from_str("int_lim");
const R0_KEY_TC_SCALE: &Key = &Key::from_str("tc_scale");
const R0_KEY_TC_OFFSET: &Key = &Key::from_str("tc_offset");
const R0_KEY_FB_TC: &Key = &Key::from_str("fb_tc");
const R0_KEY_FB_COMBINE: &Key = &Key::from_str("fb_comb");
const R0_KEYS_FB_PROBE: [&Key; 4] = [
    &Key::from_str("fb_p0"),
    &Key::from_str("fb_p1"),
    &Key::from_str("fb_p2"),
    &Key::from_str("fb_p3"),
];
const R0_KEY_LID_SW: &Key = &Key::from_str("lid_sw");
const R0_KEY_TEMP_UNIT: &Key = &Key::from_str("temp_unit");
const R0_KEY_WIFI_SSID: &Key = &Key::from_str("wifi_ssid");
const R0_KEY_WIFI_PWD: &Key = &Key::from_str("wifi_pwd");
const R0_KEY_WIFI_MODE: &Key = &Key::from_str("wifi_mode");
const R0_KEY_MDNS_HOSTNAME: &Key = &Key::from_str("mdns_host");

// Key triplet for one ThermistorCalibration; the board NTC and each probe get
// their own set so all five calibrations live under distinct keys.
struct ThermistorKeys {
    t0: &'static Key,
    r0: &'static Key,
    beta: &'static Key,
}

const R0_KEYS_NTC: ThermistorKeys = ThermistorKeys {
    t0: &Key::from_str("ntc_t0"),
    r0: &Key::from_str("ntc_r0"),
    beta: &Key::from_str("ntc_beta"),
};
const R0_KEYS_PROBE: [ThermistorKeys; 4] = [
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

impl ThermistorCalibration {
    fn r0_load(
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

fn delete_entries_r0(nvs: &mut shared_flash::FlashNvs) {
    _ = nvs.delete(NAMESPACE, R0_KEY_GAIN_P);
    _ = nvs.delete(NAMESPACE, R0_KEY_GAIN_I);
    _ = nvs.delete(NAMESPACE, R0_KEY_GAIN_D);
    _ = nvs.delete(NAMESPACE, R0_KEY_INT_LIM);
    _ = nvs.delete(NAMESPACE, R0_KEY_TC_SCALE);
    _ = nvs.delete(NAMESPACE, R0_KEY_TC_OFFSET);
    _ = nvs.delete(NAMESPACE, R0_KEY_FB_TC);
    for k in R0_KEYS_FB_PROBE {
        _ = nvs.delete(NAMESPACE, k);
    }
    _ = nvs.delete(NAMESPACE, R0_KEY_LID_SW);
    _ = nvs.delete(NAMESPACE, R0_KEY_TEMP_UNIT);
    _ = nvs.delete(NAMESPACE, R0_KEY_WIFI_MODE);
    _ = nvs.delete(NAMESPACE, R0_KEYS_NTC.t0);
    _ = nvs.delete(NAMESPACE, R0_KEYS_NTC.r0);
    _ = nvs.delete(NAMESPACE, R0_KEYS_NTC.beta);
    for tk in R0_KEYS_PROBE {
        _ = nvs.delete(NAMESPACE, tk.t0);
        _ = nvs.delete(NAMESPACE, tk.r0);
        _ = nvs.delete(NAMESPACE, tk.beta);
    }
}

// Rev1 NVS keys
const R1_KEY_FLAGS: &Key = &Key::from_str("flags");
const R1_KEY_GAIN_P_I: &Key = &Key::from_str("gain_p_i");
const R1_KEY_GAIN_D_INT_LIM: &Key = &Key::from_str("gain_d_int_lim");
const R1_KEY_FF_GAIN_OFFSET: &Key = &Key::from_str("ff_gain_offset");
const R1_KEY_THERMISTOR_CAL: &Key = &Key::from_str("thermistor_cal");
const R1_KEY_TC_CAL: &Key = &Key::from_str("tc_cal");
const R1_KEY_TC_CAL_CURVE: &Key = &Key::from_str("tc_cal_curve");
const R1_KEY_FB_COMBINE: &Key = &Key::from_str("fb_comb");
const R1_KEY_WIFI_SSID: &Key = &Key::from_str("wifi_ssid");
const R1_KEY_WIFI_PWD: &Key = &Key::from_str("wifi_pwd");
const R1_KEY_MDNS_HOSTNAME: &Key = &Key::from_str("mdns_host");

fn r1_read_thermistor_cals(
    nvs: &mut shared_flash::FlashNvs,
    default: [ThermistorCalibration; 5],
) -> [ThermistorCalibration; 5] {
    if let Ok(bytes) = nvs.get::<Vec<u8>>(NAMESPACE, R1_KEY_THERMISTOR_CAL) {
        if bytes.len() < (5 * 3 * size_of::<f32>()) {
            default
        } else {
            let mut cals = [ThermistorCalibration { t0_c: 0.0, r0_ohm: 0.0, beta: 0.0 }; 5];
            for (i, cal) in cals.iter_mut().enumerate() {
                let offset = i * 3 * size_of::<f32>();
                cal.t0_c = f32::from_bits(u32::from_le_bytes(
                    bytes[offset..offset + 4].try_into().unwrap(),
                ));
                cal.r0_ohm = f32::from_bits(u32::from_le_bytes(
                    bytes[offset + 4..offset + 8].try_into().unwrap(),
                ));
                cal.beta = f32::from_bits(u32::from_le_bytes(
                    bytes[offset + 8..offset + 12].try_into().unwrap(),
                ));
            }

            cals
        }
    } else {
        default
    }
}

fn r1_write_thermistor_cals(nvs: &mut shared_flash::FlashNvs, cals: &[ThermistorCalibration; 5]) {
    let mut bytes: Vec<u8> = Vec::with_capacity(5 * 3 * size_of::<f32>());
    for cal in cals.iter() {
        bytes.extend_from_slice(&cal.t0_c.to_bits().to_le_bytes());
        bytes.extend_from_slice(&cal.r0_ohm.to_bits().to_le_bytes());
        bytes.extend_from_slice(&cal.beta.to_bits().to_le_bytes());
    }
    if let Err(e) = nvs.set::<&[u8]>(NAMESPACE, R1_KEY_THERMISTOR_CAL, &bytes) {
        error!("Failed to write thermistor calibration to NVS: {e:?}");
    }
}

fn namespace_exists(nvs: &shared_flash::FlashNvs, namespace: &Key) -> bool {
    nvs.namespaces().any(|ns| *ns == *namespace)
}

impl NvsFlags {
    fn new() -> Self {
        Self(0)
    }

    fn try_read(nvs: &mut shared_flash::FlashNvs, key: &Key) -> Option<Self> {
        nvs.get::<u64>(NAMESPACE, key).map(Self).ok()
    }

    fn read(nvs: &mut shared_flash::FlashNvs, key: &Key, default: Self) -> Self {
        Self::try_read(nvs, key).unwrap_or(default)
    }

    fn write(self, nvs: &mut shared_flash::FlashNvs, key: &Key) {
        if let Err(e) = nvs_set_primitive::<u64>(nvs, NAMESPACE, key, self.0) {
            error!("Failed to write {key:?} to NVS: {e:?}");
        }
    }

    fn get(self, bit: NvsFlagBit) -> bool {
        let mask = 1u64 << (bit as u64);
        (self.0 & mask) != 0
    }

    fn set(self, bit: NvsFlagBit, value: bool) -> Self {
        let mask = 1u64 << (bit as u64);
        Self(if value { self.0 | mask } else { self.0 & !mask })
    }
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

/// Wrapper that writes a primitive type to nvs.
///
/// nvs-esp will panic when overwriting a string/blob type key with a primitive
/// type value. The wrapper handles deleting an existing key if the type is
/// incorrect before writing.
///
/// All paths that write primitive types should use this wrapper instead of nvs.set
fn nvs_set_primitive<'a, R>(
    nvs: &mut shared_flash::FlashNvs<'a>,
    namespace: &Key,
    key: &Key,
    value: R,
) -> Result<(), NvsError>
where
    shared_flash::FlashNvs<'a>: esp_nvs::Set<R> + esp_nvs::Get<R>,
{
    if let Err(NvsError::ItemTypeMismatch(_)) = nvs.get::<R>(namespace, key)
        && let Err(e) = nvs.delete(namespace, key)
    {
        return Err(e);
    }
    nvs.set(NAMESPACE, key, value)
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

fn write_f32_packed(nvs: &mut shared_flash::FlashNvs, key: &Key, value: [f32; 2]) {
    let bits = (value[1].to_bits() as u64) << 32 | (value[0].to_bits() as u64);
    if let Err(e) = nvs_set_primitive::<u64>(nvs, NAMESPACE, key, bits) {
        error!("Failed to write {key:?} to NVS: {e:?}");
    }
}

fn write_u8(nvs: &mut shared_flash::FlashNvs, key: &Key, value: u8) {
    if let Err(e) = nvs_set_primitive::<u8>(nvs, NAMESPACE, key, value) {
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
    if let Err(e) = nvs_set_primitive::<u64>(nvs, NAMESPACE, key, bits) {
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

    ThermistorCalibration { t0_c: t0_new_k - KELVIN, r0_ohm: cal.r0_ohm, beta: 1.0 / b }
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
