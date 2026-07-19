use core::net::{Ipv4Addr, SocketAddrV4};

use edge_dhcp::server::{Server, ServerOptions};
use edge_dhcp::{Options, Packet};
use embassy_net::Stack;
use embassy_net::udp::{PacketMetadata, UdpSocket};
use embassy_time::Instant;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;
use log::{error, warn};

const SERVER_PORT: u16 = 67;
const CLIENT_PORT: u16 = 68;
const MAX_LEASES: usize = 8;

/// Serves DHCP leases to clients joining the device's access point, handing out
/// addresses from the `.50`-`.200` range of `server_ip`'s /24.
pub async fn run(net_stack: Stack<'_>, server_ip: Ipv4Addr) -> ! {
    let mut rx_meta = [PacketMetadata::EMPTY; 4];
    let mut rx_buf = [0u8; 576];
    let mut tx_meta = [PacketMetadata::EMPTY; 4];
    let mut tx_buf = [0u8; 576];
    let mut socket = UdpSocket::new(
        net_stack,
        &mut rx_meta,
        &mut rx_buf,
        &mut tx_meta,
        &mut tx_buf,
    );
    socket.bind(SERVER_PORT).expect("failed to bind DHCP port");

    let mut server = Server::<_, MAX_LEASES>::new(|| Instant::now().as_secs(), server_ip);
    let mut gw_buf = [server_ip];
    let server_options = ServerOptions::new(server_ip, Some(&mut gw_buf));

    let mut buf = [0u8; 576];
    loop {
        let (len, _remote) = match socket.recv_from(&mut buf).await {
            Ok(r) => r,
            Err(e) => {
                warn!("[dhcp] recv error: {e:?}");
                continue;
            }
        };

        let request = match Packet::decode(&buf[..len]) {
            Ok(p) => p,
            Err(e) => {
                warn!("[dhcp] failed to decode packet: {e:?}");
                continue;
            }
        };

        let mut opt_buf = Options::buf();
        let Some(reply) = server.handle_request(&mut opt_buf, &server_options, &request) else {
            continue;
        };

        // Destination per RFC 2131 Section 4.1: relay agent if present, else
        // unicast to the client's current IP if it has one and isn't asking for
        // a broadcast reply, else broadcast.
        let dest_ip = if !request.giaddr.is_unspecified() {
            request.giaddr
        } else if !request.ciaddr.is_unspecified() && !request.broadcast {
            request.ciaddr
        } else {
            Ipv4Addr::BROADCAST
        };
        let dest_port = if !request.giaddr.is_unspecified() {
            SERVER_PORT
        } else {
            CLIENT_PORT
        };

        let mut out = [0u8; 576];
        match reply.encode(&mut out) {
            Ok(encoded) => {
                let dest = SocketAddrV4::new(dest_ip, dest_port);
                if let Err(e) = socket.send_to(encoded, dest).await {
                    warn!("[dhcp] send error: {e:?}");
                }
            }
            Err(e) => error!("[dhcp] failed to encode reply: {e:?}"),
        }
    }
}
