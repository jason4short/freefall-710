//! Testbench side of the radio: which networks are in range, and the frames
//! going to and from the firmware's interfaces.

use core::task::{Context, Poll, Waker};
use std::collections::VecDeque;
use std::sync::Mutex;

use crate::wifi::{AuthenticationMethod, Config, ap::AccessPointConfig, sta::StationConfig};

/// Signal strength a network is seen with until the testbench sets another.
pub const DEFAULT_SIGNAL_STRENGTH: i8 = -50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Iface {
    Station = 0,
    AccessPoint = 1,
}

/// What the radio is currently doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RadioState {
    /// No configuration applied yet.
    Idle,
    Station {
        ssid: String,
        connected: bool,
    },
    AccessPoint {
        ssid: String,
        password: String,
    },
}

pub(crate) struct Link {
    pub up: bool,
    pub to_firmware: VecDeque<Vec<u8>>,
    pub from_firmware: VecDeque<Vec<u8>>,
    pub driver_waker: Option<Waker>,
    pub testbench_wakers: Vec<Waker>,
}

impl Link {
    fn wait(&mut self, waker: &Waker) {
        if !self.testbench_wakers.iter().any(|w| w.will_wake(waker)) {
            self.testbench_wakers.push(waker.clone());
        }
    }

    const fn new() -> Self {
        Self {
            up: false,
            to_firmware: VecDeque::new(),
            from_firmware: VecDeque::new(),
            driver_waker: None,
            testbench_wakers: Vec::new(),
        }
    }
}

/// A network in range of the station.
pub(crate) struct Network {
    pub ssid: String,
    /// Empty for an open network.
    pub password: String,
    /// RSSI in dBm.
    pub signal_strength: i8,
}

impl Network {
    pub fn auth_method(&self) -> AuthenticationMethod {
        if self.password.is_empty() {
            AuthenticationMethod::None
        } else {
            AuthenticationMethod::Wpa2Personal
        }
    }
}

pub(crate) struct Radio {
    pub config: Option<Config>,
    links: [Link; 2],
    pub networks: Vec<Network>,
    pub controller_wakers: Vec<Waker>,
}

impl Radio {
    pub fn link(&self, iface: Iface) -> &Link {
        &self.links[iface as usize]
    }

    pub fn link_mut(&mut self, iface: Iface) -> &mut Link {
        &mut self.links[iface as usize]
    }

    /// The station half of the configuration, if the station is enabled.
    pub fn station(&self) -> Option<&StationConfig> {
        self.config.as_ref()?.station()
    }

    /// The access point half of the configuration, if the access point is
    /// enabled.
    pub fn access_point(&self) -> Option<&AccessPointConfig> {
        self.config.as_ref()?.access_point()
    }

    /// Whether a network in range matches the station's name and password,
    /// and is at least as secure as its `auth_method` threshold demands.
    pub fn can_join(&self, sta: &StationConfig) -> bool {
        self.networks.iter().any(|n| {
            n.ssid == sta.ssid.as_str()
                && n.password == sta.password
                && n.auth_method().strength() >= sta.auth_method.strength()
        })
    }

    /// Changes a link's state. Frames queued in either direction belong to the
    /// old association and are dropped.
    pub fn set_link(&mut self, iface: Iface, up: bool) {
        let link = &mut self.links[iface as usize];
        if link.up == up {
            return;
        }
        link.up = up;
        link.to_firmware.clear();
        link.from_firmware.clear();
        let wakers = link.driver_waker.take().into_iter();
        for waker in wakers
            .chain(link.testbench_wakers.drain(..))
            .chain(self.controller_wakers.drain(..))
        {
            waker.wake();
        }
    }

    pub fn transmit(&mut self, iface: Iface, frame: Vec<u8>) {
        let link = &mut self.links[iface as usize];
        if !link.up {
            return;
        }
        link.from_firmware.push_back(frame);
        for waker in link.testbench_wakers.drain(..) {
            waker.wake();
        }
    }
}

pub(crate) static RADIO: Mutex<Radio> = Mutex::new(Radio {
    config: None,
    links: [Link::new(), Link::new()],
    networks: Vec::new(),
    controller_wakers: Vec::new(),
});

/// MAC address of an interface: the station uses the factory address, the
/// access point the next one, as on the ESP32.
pub fn mac_address(iface: Iface) -> [u8; 6] {
    let mut mac = esp_hal::efuse::base_mac_address().as_bytes();
    mac[5] = mac[5].wrapping_add(iface as u8);
    mac
}

/// Puts a network in range of the station, seen at `signal_strength` dBm:
/// WPA2 with `password`, or open if `password` is empty. Replaces any network
/// already in range with that name.
pub fn add_network(ssid: &str, password: &str, signal_strength: i8) {
    let mut radio = RADIO.lock().unwrap();
    radio.networks.retain(|n| n.ssid != ssid);
    radio
        .networks
        .push(Network { ssid: ssid.into(), password: password.into(), signal_strength });
}

/// Changes the signal strength a network in range is seen at, as scans
/// report it.
pub fn set_signal_strength(ssid: &str, signal_strength: i8) {
    let mut radio = RADIO.lock().unwrap();
    if let Some(network) = radio.networks.iter_mut().find(|n| n.ssid == ssid) {
        network.signal_strength = signal_strength;
    }
}

/// Takes a network out of range. A station connected to it is disconnected.
pub fn remove_network(ssid: &str) {
    let mut radio = RADIO.lock().unwrap();
    radio.networks.retain(|n| n.ssid != ssid);
    let joined = radio.station().is_some_and(|sta| sta.ssid.as_str() == ssid);
    if joined {
        radio.set_link(Iface::Station, false);
    }
}

pub fn state() -> RadioState {
    let radio = RADIO.lock().unwrap();
    // In access point + station mode the station only scans (it is never
    // configured to join anything), so it is reported as an access point.
    if let Some(ap) = radio.access_point() {
        return RadioState::AccessPoint {
            ssid: ap.ssid.as_str().into(),
            password: ap.password.clone(),
        };
    }
    match radio.station() {
        None => RadioState::Idle,
        Some(sta) => RadioState::Station {
            ssid: sta.ssid.as_str().into(),
            connected: radio.link(Iface::Station).up,
        },
    }
}

/// Whether an interface can currently carry frames.
pub fn link_up(iface: Iface) -> bool {
    RADIO.lock().unwrap().link(iface).up
}

/// Delivers an Ethernet frame to the firmware. Dropped if the link is down.
pub fn send(iface: Iface, frame: Vec<u8>) {
    let mut radio = RADIO.lock().unwrap();
    let link = radio.link_mut(iface);
    if !link.up {
        return;
    }
    link.to_firmware.push_back(frame);
    if let Some(waker) = link.driver_waker.take() {
        waker.wake();
    }
}

/// The next Ethernet frame the firmware transmitted, if one is waiting.
pub fn try_recv(iface: Iface) -> Option<Vec<u8>> {
    RADIO
        .lock()
        .unwrap()
        .link_mut(iface)
        .from_firmware
        .pop_front()
}

/// Polls for the next frame the firmware transmitted. When there is none,
/// the context's waker is woken on the next frame or link change.
pub fn poll_recv(iface: Iface, cx: &mut Context<'_>) -> Poll<Vec<u8>> {
    let mut radio = RADIO.lock().unwrap();
    let link = radio.link_mut(iface);
    match link.from_firmware.pop_front() {
        Some(frame) => Poll::Ready(frame),
        None => {
            link.wait(cx.waker());
            Poll::Pending
        }
    }
}

/// Wakes the testbench tasks waiting on an interface (see
/// [`poll_link_up`]), for a change on the testbench's side the radio cannot
/// see, such as a client starting to look for a different network.
pub fn wake_testbench(iface: Iface) {
    let mut radio = RADIO.lock().unwrap();
    for waker in radio.link_mut(iface).testbench_wakers.drain(..) {
        waker.wake();
    }
}

/// Like [`link_up`], and wakes the context's waker when the link changes or
/// the firmware transmits.
pub fn poll_link_up(iface: Iface, cx: &mut Context<'_>) -> bool {
    let mut radio = RADIO.lock().unwrap();
    let link = radio.link_mut(iface);
    link.wait(cx.waker());
    link.up
}
