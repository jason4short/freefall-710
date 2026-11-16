//! The WiFi world around the firmware: networks in range for its station
//! interface to join, and clients that join its own access point.
//!
//! Each has a host on it (see [`crate::net`]) to reach the firmware from.

use core::net::{Ipv4Addr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use edge_dhcp::server::{Server, ServerOptions};
use edge_dhcp::{Options, Packet};
use embassy_net::udp::{PacketMetadata, UdpSocket};
use embassy_net::{Ipv4Cidr, StaticConfigV4};
use embassy_time::{Duration, Instant, Timer};
use esp_radio::sim::{self as radio, Iface, RadioState};
use freefall_sim_kernel::Sim;

use crate::http::HttpClient;
use crate::net::Host;

/// Port the firmware serves HTTP on.
const HTTP_PORT: u16 = 80;

/// A WPA2 network the firmware's station interface can join, with a router
/// on it that hands out addresses over DHCP, `.50` to `.200` of the
/// router's /24.
pub struct WifiNetwork {
    ssid: String,
    password: String,
    in_range: bool,
    signal_strength: i8,
    router_address: Ipv4Addr,
    /// Address the router last acknowledged to the firmware.
    lease: Option<Ipv4Addr>,
    router: Host,
}

impl WifiNetwork {
    /// Puts a network in range, with its router at `router_address`, and
    /// registers the router's tasks with `sim`.
    pub fn new(
        sim: &mut Sim,
        ssid: &str,
        password: &str,
        router_address: Ipv4Addr,
    ) -> Arc<Mutex<Self>> {
        // Each router needs a MAC and stack seed of its own.
        static ROUTERS: AtomicU8 = AtomicU8::new(0);
        let index = ROUTERS.fetch_add(1, Ordering::SeqCst);

        radio::add_network(ssid, password, radio::DEFAULT_SIGNAL_STRENGTH);
        let joined_ssid = ssid.to_string();
        let router = Host::new(
            sim,
            Iface::Station,
            [0x02, 0x00, 0x00, 0x00, 0x01, index],
            move || joined(&joined_ssid),
            embassy_net::Config::ipv4_static(StaticConfigV4 {
                address: Ipv4Cidr::new(router_address, 24),
                gateway: None,
                dns_servers: Default::default(),
            }),
            0x0123_4567 + u64::from(index),
        );
        let network = Arc::new(Mutex::new(Self {
            ssid: ssid.into(),
            password: password.into(),
            in_range: true,
            signal_strength: radio::DEFAULT_SIGNAL_STRENGTH,
            router_address,
            lease: None,
            router,
        }));
        sim.register_task(dhcp_server(network.clone()));
        network
    }

    pub fn ssid(&self) -> &str {
        &self.ssid
    }

    pub fn password(&self) -> &str {
        &self.password
    }

    pub fn router_address(&self) -> Ipv4Addr {
        self.router_address
    }

    /// Whether the network is in range of the firmware.
    pub fn in_range(&self) -> bool {
        self.in_range
    }

    /// Takes the network out of range, or brings it back. Taking it out
    /// drops the firmware if it is joined.
    pub fn set_in_range(&mut self, in_range: bool) {
        self.in_range = in_range;
        if in_range {
            radio::add_network(&self.ssid, &self.password, self.signal_strength);
        } else {
            radio::remove_network(&self.ssid);
        }
    }

    pub fn signal_strength(&self) -> i8 {
        self.signal_strength
    }

    /// Changes the RSSI, in dBm, the firmware's scans sees the network at.
    pub fn set_signal_strength(&mut self, signal_strength: i8) {
        self.signal_strength = signal_strength;
        radio::set_signal_strength(&self.ssid, signal_strength);
    }

    /// Whether the firmware is joined to this network.
    pub fn device_joined(&self) -> bool {
        joined(&self.ssid)
    }

    /// The firmware's address on this network: the one the router gave it,
    /// while it is joined.
    pub fn device_address(&self) -> Option<Ipv4Addr> {
        self.lease.filter(|_| self.device_joined())
    }

    /// The router, as a host to open connections to the firmware from.
    pub fn router(&self) -> Host {
        self.router
    }

    /// An HTTP client on the router for the firmware's server, while the
    /// firmware is joined and has an address.
    pub fn http(&self) -> Option<HttpClient> {
        let address = self.device_address()?;
        Some(HttpClient::new(
            self.router,
            SocketAddrV4::new(address, HTTP_PORT),
        ))
    }
}

/// Whether the firmware's station is joined to the network named `ssid`.
fn joined(ssid: &str) -> bool {
    matches!(radio::state(), RadioState::Station { ssid: joined, connected: true } if joined == ssid)
}

/// A WiFi client, such as a phone, for the firmware's own access point. It
/// associates whenever the firmware runs an access point with its network
/// name and password, and gets an address from the firmware's DHCP server.
/// There can only be one per process.
pub struct WifiClient {
    /// The network name and password it looks for, shared with its link.
    network: Arc<Mutex<(String, String)>>,
    host: Host,
}

impl WifiClient {
    /// Creates a client looking for the access point `ssid`, and registers
    /// its stack's task with `sim`.
    pub fn new(sim: &mut Sim, ssid: &str, password: &str) -> Self {
        static CREATED: AtomicBool = AtomicBool::new(false);
        assert!(
            !CREATED.swap(true, Ordering::SeqCst),
            "only one WifiClient can exist per process"
        );
        let network = Arc::new(Mutex::new((ssid.to_string(), password.to_string())));
        let wanted = network.clone();
        let host = Host::new(
            sim,
            Iface::AccessPoint,
            [0x02, 0x00, 0x00, 0xC1, 0x1E, 0x01],
            move || {
                let (ssid, password) = &*wanted.lock().unwrap();
                associated(ssid, password)
            },
            embassy_net::Config::dhcpv4(Default::default()),
            0x5EED,
        );
        Self { network, host }
    }

    pub fn ssid(&self) -> String {
        self.network.lock().unwrap().0.clone()
    }

    pub fn password(&self) -> String {
        self.network.lock().unwrap().1.clone()
    }

    /// Looks for the access point `ssid` with `password` from now on, as a
    /// user would after the firmware's network settings change.
    pub fn set_network(&mut self, ssid: &str, password: &str) {
        *self.network.lock().unwrap() = (ssid.into(), password.into());
        // Whether the client is attached is its own closure, not radio
        // state: its stack has to be told to look again.
        radio::wake_testbench(Iface::AccessPoint);
    }

    /// Whether the client is associated with the firmware's access point.
    pub fn associated(&self) -> bool {
        let (ssid, password) = &*self.network.lock().unwrap();
        associated(ssid, password)
    }

    /// The client's address, once the firmware's DHCP server has given it
    /// one.
    pub fn address(&self) -> Option<Ipv4Addr> {
        let config = self.host.stack().config_v4()?;
        self.associated().then(|| config.address.address())
    }

    /// The firmware's address, the gateway its DHCP server named.
    pub fn device_address(&self) -> Option<Ipv4Addr> {
        self.address()?;
        self.host.stack().config_v4()?.gateway
    }

    /// The client, as a host to open connections to the firmware from.
    pub fn host(&self) -> Host {
        self.host
    }

    /// An HTTP client for the firmware's server, once the client has an
    /// address.
    pub fn http(&self) -> Option<HttpClient> {
        let address = self.device_address()?;
        Some(HttpClient::new(
            self.host,
            SocketAddrV4::new(address, HTTP_PORT),
        ))
    }
}

/// Whether the firmware runs an access point that a client looking for
/// `ssid` with `password` joins.
fn associated(ssid: &str, password: &str) -> bool {
    matches!(radio::state(), RadioState::AccessPoint { ssid: ap_ssid, password: ap_password }
        if ap_ssid == ssid && ap_password == password)
}

const DHCP_SERVER_PORT: u16 = 67;
const DHCP_CLIENT_PORT: u16 = 68;
/// DHCP message type 5, as option 53.
const DHCP_ACK: u8 = 5;

/// The router's DHCP server.
async fn dhcp_server(network: Arc<Mutex<WifiNetwork>>) {
    let (stack, router_address) = {
        let network = network.lock().unwrap();
        (network.router.stack(), network.router_address)
    };
    let mut rx_meta = [PacketMetadata::EMPTY; 4];
    let mut rx_buffer = [0; 1500];
    let mut tx_meta = [PacketMetadata::EMPTY; 4];
    let mut tx_buffer = [0; 1500];
    let mut socket = UdpSocket::new(
        stack,
        &mut rx_meta,
        &mut rx_buffer,
        &mut tx_meta,
        &mut tx_buffer,
    );
    socket.bind(DHCP_SERVER_PORT).expect("bind the DHCP port");

    let mut server = Server::<_, 8>::new(|| Instant::now().as_secs(), router_address);
    let mut gateway = [router_address];
    let options = ServerOptions::new(router_address, Some(&mut gateway));
    let device_mac = radio::mac_address(Iface::Station);

    let mut request_bytes = [0; 1500];
    let mut reply_bytes = [0; 1500];
    loop {
        let Ok((len, _)) = socket.recv_from(&mut request_bytes).await else {
            continue;
        };
        let Ok(request) = Packet::decode(&request_bytes[..len]) else {
            continue;
        };
        let mut option_buffer = Options::buf();
        let Some(reply) = server.handle_request(&mut option_buffer, &options, &request) else {
            continue;
        };
        let Ok(encoded) = reply.encode(&mut reply_bytes) else {
            continue;
        };
        if request.chaddr[..6] == device_mac && message_type(encoded) == Some(DHCP_ACK) {
            network.lock().unwrap().lease = Some(reply.yiaddr);
        }
        let destination = if !request.ciaddr.is_unspecified() && !request.broadcast {
            request.ciaddr
        } else {
            Ipv4Addr::BROADCAST
        };
        let encoded = encoded.to_vec();
        let _ = socket
            .send_to(&encoded, SocketAddrV4::new(destination, DHCP_CLIENT_PORT))
            .await;
        // Leave room for the reply to go out before the next request.
        Timer::after(Duration::from_millis(1)).await;
    }
}

/// The DHCP message type (option 53) of an encoded packet.
fn message_type(packet: &[u8]) -> Option<u8> {
    // Fixed header, then the magic cookie, then options.
    let mut options = packet.get(240..)?;
    while let [code, rest @ ..] = options {
        match code {
            0 => options = rest,
            255 => return None,
            _ => {
                let [len, rest @ ..] = rest else { return None };
                let value = rest.get(..*len as usize)?;
                if *code == 53 {
                    return value.first().copied();
                }
                options = &rest[*len as usize..];
            }
        }
    }
    None
}
