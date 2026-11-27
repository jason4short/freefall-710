use core::fmt::{self, Debug, Write as _};
use core::marker::PhantomData;
use core::task::Context;

use embassy_net_driver::{Capabilities, Driver, HardwareAddress, LinkState};
use embassy_time::{Duration, Timer};
use esp_hal::peripherals::WIFI;

use crate::sim::{Iface, RADIO};

/// How long joining a visible network takes.
const CONNECT_TIME: Duration = Duration::from_millis(1500);
/// How long the radio searches before giving up on a network it cannot see.
const CONNECT_FAIL_TIME: Duration = Duration::from_millis(3000);
/// Channels a scan visits, as in the ESP32's default (world safe) country.
const SCAN_CHANNELS: u32 = 13;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Ssid {
    ssid: [u8; 32],
    len: u8,
}

impl Ssid {
    fn new(ssid: &str) -> Self {
        Self::from_raw(ssid.as_bytes(), ssid.len().min(32) as u8)
    }

    fn from_raw(ssid: &[u8], len: u8) -> Self {
        let mut bytes = [0u8; 32];
        let len = usize::min(32, len as usize);
        bytes[..len].copy_from_slice(&ssid[..len]);
        Self { ssid: bytes, len: len as u8 }
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_str(&self) -> &str {
        let part = &self.ssid[..self.len as usize];
        match str::from_utf8(part) {
            Ok(s) => s,
            Err(e) => str::from_utf8(&part[..e.valid_up_to()]).unwrap(),
        }
    }
}

impl Debug for Ssid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_char('"')?;
        f.write_str(self.as_str())?;
        f.write_char('"')
    }
}

impl From<String> for Ssid {
    fn from(ssid: String) -> Self {
        Self::new(&ssid)
    }
}

impl From<&str> for Ssid {
    fn from(ssid: &str) -> Self {
        Self::new(ssid)
    }
}

impl From<&[u8]> for Ssid {
    fn from(ssid: &[u8]) -> Self {
        Self::from_raw(ssid, ssid.len() as u8)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum AuthenticationMethod {
    None,
    Wep,
    Wpa,
    #[default]
    Wpa2Personal,
    WpaWpa2Personal,
    Wpa2Enterprise,
    Wpa3Personal,
    Wpa2Wpa3Personal,
}

impl AuthenticationMethod {
    /// Position in ESP-IDF's `wifi_auth_mode_t`, which orders methods from
    /// weakest to strongest.
    pub(crate) fn strength(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Wep => 1,
            Self::Wpa => 2,
            Self::Wpa2Personal => 3,
            Self::WpaWpa2Personal => 4,
            Self::Wpa2Enterprise => 5,
            Self::Wpa3Personal => 6,
            Self::Wpa2Wpa3Personal => 7,
        }
    }
}

pub mod sta {
    use super::{AuthenticationMethod, Ssid};

    #[derive(Debug, Clone, PartialEq, Eq, Default)]
    #[non_exhaustive]
    pub struct StationConfig {
        pub(crate) ssid: Ssid,
        /// The weakest security the station will join: `None` allows open
        /// networks, the default WPA2 does not.
        pub(crate) auth_method: AuthenticationMethod,
        pub(crate) password: String,
    }

    impl StationConfig {
        pub fn with_ssid(mut self, ssid: impl Into<Ssid>) -> Self {
            self.ssid = ssid.into();
            self
        }

        pub fn with_auth_method(mut self, auth_method: AuthenticationMethod) -> Self {
            self.auth_method = auth_method;
            self
        }

        pub fn with_password(mut self, password: String) -> Self {
            self.password = password;
            self
        }
    }
}

pub mod ap {
    use super::{AuthenticationMethod, Ssid};

    /// A network found by [`super::WifiController::scan_async`].
    #[derive(Debug, Clone, PartialEq, Eq)]
    #[non_exhaustive]
    pub struct AccessPointInfo {
        pub ssid: Ssid,
        /// RSSI in dBm.
        pub signal_strength: i8,
        pub auth_method: Option<AuthenticationMethod>,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    #[non_exhaustive]
    pub struct AccessPointConfig {
        pub(crate) ssid: Ssid,
        pub(crate) auth_method: AuthenticationMethod,
        pub(crate) password: String,
    }

    impl Default for AccessPointConfig {
        fn default() -> Self {
            Self {
                ssid: "iot-device".into(),
                auth_method: AuthenticationMethod::None,
                password: String::new(),
            }
        }
    }

    impl AccessPointConfig {
        pub fn with_ssid(mut self, ssid: impl Into<Ssid>) -> Self {
            self.ssid = ssid.into();
            self
        }

        pub fn with_auth_method(mut self, auth_method: AuthenticationMethod) -> Self {
            self.auth_method = auth_method;
            self
        }

        pub fn with_password(mut self, password: String) -> Self {
            self.password = password;
            self
        }
    }
}

pub mod scan {
    use esp_hal::time::Duration;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[non_exhaustive]
    pub enum ScanTypeConfig {
        /// Probes each channel, listening for between `min` and `max`.
        Active { min: Duration, max: Duration },
        /// Listens on each channel for the given time.
        Passive(Duration),
    }

    impl Default for ScanTypeConfig {
        fn default() -> Self {
            Self::Active { min: Duration::from_millis(10), max: Duration::from_millis(20) }
        }
    }

    impl ScanTypeConfig {
        /// The longest the radio stays on one channel.
        pub(crate) fn dwell(&self) -> Duration {
            match *self {
                Self::Active { max, .. } => max,
                Self::Passive(time) => time,
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    #[non_exhaustive]
    pub struct ScanConfig {
        pub(crate) scan_type: ScanTypeConfig,
        pub(crate) max: Option<usize>,
    }

    impl ScanConfig {
        pub fn with_scan_type(mut self, scan_type: ScanTypeConfig) -> Self {
            self.scan_type = scan_type;
            self
        }

        pub fn with_max(mut self, max: usize) -> Self {
            self.max = Some(max);
            self
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Config {
    Station(sta::StationConfig),
    AccessPoint(ap::AccessPointConfig),
    AccessPointStation(sta::StationConfig, ap::AccessPointConfig),
}

impl Config {
    pub(crate) fn station(&self) -> Option<&sta::StationConfig> {
        match self {
            Config::Station(sta) | Config::AccessPointStation(sta, _) => Some(sta),
            Config::AccessPoint(_) => None,
        }
    }

    pub(crate) fn access_point(&self) -> Option<&ap::AccessPointConfig> {
        match self {
            Config::AccessPoint(ap) | Config::AccessPointStation(_, ap) => Some(ap),
            Config::Station(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct ControllerConfig {}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConnectedStationInfo {
    pub ssid: Ssid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DisconnectedStationInfo {
    pub ssid: Ssid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum WifiError {
    Disconnected(DisconnectedStationInfo),
    Unsupported,
    InvalidArguments,
    Failed,
    OutOfMemory,
    InvalidSsid,
    InvalidPassword,
    NotConnected,
}

// The real crate derives `Display` to print the variant name.
impl fmt::Display for WifiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Debug::fmt(self, f)
    }
}

pub struct Interfaces<'d> {
    pub station: Interface<'d>,
    pub access_point: Interface<'d>,
}

pub fn new<'d>(
    _device: WIFI<'d>,
    _config: ControllerConfig,
) -> Result<(WifiController<'d>, Interfaces<'d>), WifiError> {
    Ok((
        WifiController { _lifetime: PhantomData },
        Interfaces {
            station: Interface { iface: Iface::Station, _lifetime: PhantomData },
            access_point: Interface { iface: Iface::AccessPoint, _lifetime: PhantomData },
        },
    ))
}

pub struct WifiController<'d> {
    _lifetime: PhantomData<&'d mut ()>,
}

impl WifiController<'_> {
    /// Applies a configuration. An access point is up as soon as this
    /// returns; a station still has to connect.
    pub fn set_config(&mut self, conf: &Config) -> Result<(), WifiError> {
        // Alongside an access point, the station may have no network yet:
        // it can still scan.
        if let Config::Station(sta) = conf
            && sta.ssid.is_empty()
        {
            return Err(WifiError::InvalidSsid);
        }
        if let Some(sta) = conf.station()
            && sta.auth_method == AuthenticationMethod::None
            && !sta.password.is_empty()
        {
            return Err(WifiError::InvalidArguments);
        }
        if let Some(ap) = conf.access_point() {
            if ap.ssid.is_empty() {
                return Err(WifiError::InvalidSsid);
            }
            if ap.auth_method == AuthenticationMethod::None && !ap.password.is_empty() {
                return Err(WifiError::InvalidArguments);
            }
            if ap.auth_method != AuthenticationMethod::None && ap.password.len() < 8 {
                return Err(WifiError::InvalidPassword);
            }
        }
        let mut radio = RADIO.lock().unwrap();
        radio.config = Some(conf.clone());
        let ap_up = conf.access_point().is_some();
        radio.set_link(Iface::Station, false);
        radio.set_link(Iface::AccessPoint, ap_up);
        Ok(())
    }

    pub fn is_connected(&self) -> bool {
        RADIO.lock().unwrap().link(Iface::Station).up
    }

    /// Signal strength of the station link (fixed in the simulator).
    pub fn rssi(&self) -> Result<i32, WifiError> {
        if self.is_connected() { Ok(-55) } else { Err(WifiError::NotConnected) }
    }

    /// Leaves the station's network, failing like the driver when not on one.
    pub async fn disconnect_async(&mut self) -> Result<DisconnectedStationInfo, WifiError> {
        let mut radio = RADIO.lock().unwrap();
        if !radio.link(Iface::Station).up {
            return Err(WifiError::NotConnected);
        }
        let ssid = radio.station().map(|sta| sta.ssid).unwrap_or_default();
        radio.set_link(Iface::Station, false);
        Ok(DisconnectedStationInfo { ssid })
    }

    /// Joins the configured network, if the testbench made one with that
    /// name and password visible.
    pub async fn connect_async(&mut self) -> Result<ConnectedStationInfo, WifiError> {
        let (ssid, visible) = {
            let radio = RADIO.lock().unwrap();
            let Some(sta) = radio.station() else {
                return Err(WifiError::Unsupported);
            };
            (sta.ssid, radio.can_join(sta))
        };
        if !visible {
            Timer::after(CONNECT_FAIL_TIME).await;
            return Err(WifiError::Disconnected(DisconnectedStationInfo { ssid }));
        }
        Timer::after(CONNECT_TIME).await;
        let mut radio = RADIO.lock().unwrap();
        // The network may have gone away while associating.
        let still_visible = radio
            .station()
            .is_some_and(|sta| sta.ssid == ssid && radio.can_join(sta));
        if !still_visible {
            return Err(WifiError::Disconnected(DisconnectedStationInfo { ssid }));
        }
        radio.set_link(Iface::Station, true);
        Ok(ConnectedStationInfo { ssid })
    }

    /// Resolves when the station loses its network.
    pub async fn wait_for_disconnect_async(&self) -> Result<DisconnectedStationInfo, WifiError> {
        if !self.is_connected() {
            return Err(WifiError::NotConnected);
        }
        core::future::poll_fn(|cx| {
            let mut radio = RADIO.lock().unwrap();
            if radio.link(Iface::Station).up {
                radio.controller_wakers.push(cx.waker().clone());
                return core::task::Poll::Pending;
            }
            let ssid = radio.station().map(|sta| sta.ssid).unwrap_or_default();
            core::task::Poll::Ready(Ok(DisconnectedStationInfo { ssid }))
        })
        .await
    }

    /// Lists the networks the testbench put in range, after the time the
    /// radio takes to visit every channel. Needs the station enabled, as on
    /// the ESP32: an access point alone cannot scan.
    pub async fn scan_async(
        &mut self,
        config: &scan::ScanConfig,
    ) -> Result<Vec<ap::AccessPointInfo>, WifiError> {
        if RADIO.lock().unwrap().station().is_none() {
            return Err(WifiError::Unsupported);
        }
        let dwell = config.scan_type.dwell().as_micros() * u64::from(SCAN_CHANNELS);
        Timer::after(Duration::from_micros(dwell)).await;

        let radio = RADIO.lock().unwrap();
        // Networks heard on any channel count, even if they came into range
        // partway through.
        Ok(radio
            .networks
            .iter()
            .take(config.max.unwrap_or(usize::MAX))
            .map(|network| ap::AccessPointInfo {
                ssid: network.ssid.as_str().into(),
                signal_strength: network.signal_strength,
                auth_method: Some(network.auth_method()),
            })
            .collect())
    }
}

/// One of the radio's network interfaces, as an `embassy-net` driver.
#[derive(Debug, Clone, Copy)]
pub struct Interface<'d> {
    iface: Iface,
    _lifetime: PhantomData<&'d mut ()>,
}

impl Interface<'_> {
    pub fn mac_address(&self) -> [u8; 6] {
        crate::sim::mac_address(self.iface)
    }
}

pub struct RxToken(Vec<u8>);
pub struct TxToken(Iface);

impl embassy_net_driver::RxToken for RxToken {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(mut self, f: F) -> R {
        f(&mut self.0)
    }
}

impl embassy_net_driver::TxToken for TxToken {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = vec![0; len];
        let result = f(&mut frame);
        RADIO.lock().unwrap().transmit(self.0, frame);
        result
    }
}

impl Driver for Interface<'_> {
    type RxToken<'a>
        = RxToken
    where
        Self: 'a;
    type TxToken<'a>
        = TxToken
    where
        Self: 'a;

    fn receive(&mut self, cx: &mut Context) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        let mut radio = RADIO.lock().unwrap();
        let link = radio.link_mut(self.iface);
        match link.to_firmware.pop_front() {
            Some(frame) => Some((RxToken(frame), TxToken(self.iface))),
            None => {
                link.driver_waker = Some(cx.waker().clone());
                None
            }
        }
    }

    fn transmit(&mut self, _cx: &mut Context) -> Option<Self::TxToken<'_>> {
        // The queue to the testbench is unbounded, so there is always room.
        Some(TxToken(self.iface))
    }

    fn link_state(&mut self, cx: &mut Context) -> LinkState {
        let mut radio = RADIO.lock().unwrap();
        let link = radio.link_mut(self.iface);
        link.driver_waker = Some(cx.waker().clone());
        if link.up {
            LinkState::Up
        } else {
            LinkState::Down
        }
    }

    fn capabilities(&self) -> Capabilities {
        let mut caps = Capabilities::default();
        caps.max_transmission_unit = 1514;
        caps.max_burst_size = Some(1);
        caps
    }

    fn hardware_address(&self) -> HardwareAddress {
        HardwareAddress::Ethernet(self.mac_address())
    }
}
