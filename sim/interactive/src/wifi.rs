//! The WiFi world around the device: networks in range for it to join, and
//! the client the browser reaches its access point through.

use core::net::{Ipv4Addr, SocketAddrV4};
use std::sync::{Arc, Mutex};

use esp_radio::sim::{self as radio, RadioState};
use freefall_sim_kernel::Sim;
use freefall_tb::net::Host;
use freefall_tb::wifi::{WifiClient, WifiNetwork};

use crate::state::NetworkState;
use serde_json::{Value, json};

/// Port the device serves its web app on.
const HTTP_PORT: u16 = 80;

pub struct Wifi {
    /// A client on the device's access point, once it has run one. It looks
    /// for whatever access point the device runs, as a user who knows its
    /// settings would.
    client: Option<WifiClient>,
    networks: Vec<Arc<Mutex<WifiNetwork>>>,
}

impl Wifi {
    pub fn new() -> Self {
        Self { client: None, networks: Vec::new() }
    }

    /// Puts a network in range, with a router of its own on
    /// `192.168.<10 + n>.1` for the `n`th.
    pub fn add_network(&mut self, sim: &mut Sim, ssid: &str, password: &str) -> Result<(), String> {
        if self
            .networks
            .iter()
            .any(|n| n.lock().unwrap().ssid() == ssid)
        {
            return Err(format!("there is already a network called {ssid}"));
        }
        let subnet = u8::try_from(10 + self.networks.len()).map_err(|_| "too many networks")?;
        let router = Ipv4Addr::new(192, 168, subnet, 1);
        self.networks
            .push(WifiNetwork::new(sim, ssid, password, router));
        Ok(())
    }

    /// The networks, in the order they were added.
    pub fn networks(&self) -> Vec<NetworkState> {
        self.networks
            .iter()
            .map(|network| {
                let network = network.lock().unwrap();
                NetworkState {
                    ssid: network.ssid().into(),
                    password: network.password().into(),
                    in_range: network.in_range(),
                }
            })
            .collect()
    }

    /// Adds `networks`, each in or out of range as it says. Networks added
    /// in the same order get the same router addresses.
    pub fn add_networks(&mut self, sim: &mut Sim, networks: &[NetworkState]) {
        for network in networks {
            if let Err(error) = self.add_network(sim, &network.ssid, &network.password) {
                eprintln!("couldn't add network {}: {error}", network.ssid);
                continue;
            }
            if !network.in_range {
                self.networks
                    .last()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .set_in_range(false);
            }
        }
    }

    /// Keeps the client looking for the device's access point.
    pub fn step(&mut self, sim: &mut Sim) {
        let RadioState::AccessPoint { ssid, password } = radio::state() else {
            return;
        };
        match &mut self.client {
            None => self.client = Some(WifiClient::new(sim, &ssid, &password)),
            Some(client) if client.ssid() != ssid || client.password() != password => {
                client.set_network(&ssid, &password)
            }
            Some(_) => {}
        }
    }

    /// Where the browser's connections to the web app go from, and to: the
    /// client on the device's access point, or the router of the network it
    /// joined. `None` while the device can't be reached.
    pub fn route(&self) -> Option<(Host, SocketAddrV4)> {
        match radio::state() {
            RadioState::AccessPoint { .. } => {
                let client = self.client.as_ref()?;
                Some((
                    client.host(),
                    SocketAddrV4::new(client.device_address()?, HTTP_PORT),
                ))
            }
            RadioState::Station { .. } => self.networks.iter().find_map(|network| {
                let network = network.lock().unwrap();
                let address = network.device_address()?;
                Some((network.router(), SocketAddrV4::new(address, HTTP_PORT)))
            }),
            RadioState::Idle => None,
        }
    }

    /// What the page shows.
    pub fn status(&self) -> Value {
        let device = match radio::state() {
            RadioState::Idle => json!({ "mode": "off" }),
            RadioState::Station { ssid, connected } => {
                let address = self
                    .networks
                    .iter()
                    .find_map(|n| n.lock().unwrap().device_address());
                json!({
                    "mode": "station",
                    "ssid": ssid,
                    "connected": connected,
                    "address": address.map(|a| a.to_string()),
                })
            }
            RadioState::AccessPoint { ssid, password } => json!({
                "mode": "access point",
                "ssid": ssid,
                "password": password,
                "client_address": self.client.as_ref().and_then(|c| c.address()).map(|a| a.to_string()),
            }),
        };
        let networks: Vec<Value> = self
            .networks
            .iter()
            .map(|network| {
                let network = network.lock().unwrap();
                json!({
                    "ssid": network.ssid(),
                    "password": network.password(),
                    "in_range": network.in_range(),
                    "router": network.router_address().to_string(),
                    "joined": network.device_joined(),
                })
            })
            .collect();
        json!({ "device": device, "networks": networks })
    }

    /// `{"add": {"ssid": ..., "password": ...}}` puts a network in range;
    /// `{"network": index, "in_range": bool}` takes one out or brings it back.
    pub fn input(&mut self, sim: &mut Sim, input: &Value) -> Result<(), String> {
        if let Some(add) = input.get("add") {
            let ssid = add["ssid"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("a network needs a name")?;
            let password = add["password"]
                .as_str()
                .ok_or("a network needs a password")?;
            return self.add_network(sim, ssid, password);
        }
        let index = input["network"]
            .as_u64()
            .map(|i| i as usize)
            .filter(|i| *i < self.networks.len())
            .ok_or("no such network")?;
        let in_range = input["in_range"]
            .as_bool()
            .ok_or("input needs a bool `in_range`")?;
        self.networks[index].lock().unwrap().set_in_range(in_range);
        Ok(())
    }
}
