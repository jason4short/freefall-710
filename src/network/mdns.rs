use core::net::Ipv4Addr;

use embassy_net::Stack;
use embassy_net::udp::{PacketMetadata, UdpMetadata, UdpSocket};
use embassy_time::{Duration, Timer};
use esp_hal::rng::Rng;
use simple_dns::rdata::{A, RData};
use simple_dns::{CLASS, Name, OPCODE, Packet, PacketFlag, QCLASS, QTYPE, ResourceRecord, TYPE};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::device_config;

const SERVER_PORT: u16 = 5353;
const MDNS_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_TTL_SECS: u32 = 60;

/// Whether two names are the same. DNS names are compared without regard to
/// ASCII case (RFC 1035 section 2.3.3, carried into mDNS by RFC 6762 section
/// 16), so `FreeFall800.local` asks for `freefall800.local`. `Name`'s own `==`
/// compares bytes exactly.
fn same_name(a: &Name, b: &Name) -> bool {
    let (a, b) = (a.get_labels(), b.get_labels());
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.as_ref().eq_ignore_ascii_case(b.as_ref()))
}

/// This is hand-rolled on top of `simple-dns` (a small, flat parser) rather
/// than the `edge-mdns` + `domain`. The latter did not work well in a constrained
/// stack environment.
///
/// Answers mDNS queries for the device's configured hostname
/// (`DEVICE_CONFIG`'s `mdns_hostname`, as `<hostname>.local`), resolving to
/// `net_stack`'s current IPv4 address. Waits for the stack to have an address
/// (station DHCP lease, or the AP's static IP) before starting to respond.
///
/// Only ever answers with our A record (we have no IPv6 support) - no service
/// discovery (SRV/TXT/PTR). AAAA questions for our hostname are still
/// acknowledged (with a reply that has no AAAA answer in it) rather than
/// silently dropped, so a dual-stack resolver doesn't just hang waiting on a
/// query we never responded to.
///
/// Replies directly to the sender (rather than multicasting) whenever the
/// query's QU bit requests it, or whenever the query didn't come from port
/// 5353 in the first place - the latter is a "legacy unicast" query per RFC
/// 6762 SS6.7, from a one-shot resolver that isn't a full mDNS participant.
/// This legacy unicast behavior is used by Android, so we can't just ignore it.
pub async fn run(net_stack: Stack<'_>) {
    net_stack.wait_config_up().await;
    let our_ip = net_stack
        .config_v4()
        .map(|cfg| cfg.address.address())
        .unwrap_or(Ipv4Addr::UNSPECIFIED);

    net_stack
        .join_multicast_group(MDNS_GROUP)
        .expect("failed to join mDNS multicast group");

    let mut rx_meta = [PacketMetadata::EMPTY; 4];
    let mut rx_buf = [0u8; 512];
    let mut tx_meta = [PacketMetadata::EMPTY; 4];
    let mut tx_buf = [0u8; 512];
    let mut socket = UdpSocket::new(
        net_stack,
        &mut rx_meta,
        &mut rx_buf,
        &mut tx_meta,
        &mut tx_buf,
    );
    socket.bind(SERVER_PORT).expect("failed to bind mDNS port");

    let mut config_rx = device_config::DEVICE_CONFIG.anon_receiver();
    let mut hostname = config_rx.try_get().unwrap().mdns_hostname;
    let mut full_name = alloc::format!("{}.local", hostname.as_str());
    info!("[mdns] answering as '{full_name}' -> {our_ip}");

    let rng = Rng::new();
    let mut buf = [0u8; 512];
    loop {
        let (len, remote) = match socket.recv_from(&mut buf).await {
            Ok(r) => r,
            Err(e) => {
                info!("[mdns] recv error: {e:?}");
                continue;
            }
        };

        // Pick up a hostname change, if one happened, before handling this packet.
        if let Some(new_config) = config_rx.try_get()
            && new_config.mdns_hostname != hostname
        {
            hostname = new_config.mdns_hostname;
            full_name = alloc::format!("{}.local", hostname.as_str());
            info!("[mdns] now answering as '{full_name}'");
        }
        let our_name = Name::new_unchecked(&full_name);

        let Ok(query) = Packet::parse(&buf[..len]) else {
            continue;
        };

        // Ignore anything that isn't an ordinary, standalone query - i.e. other
        // responders' own announcements/replies, or opcodes we don't implement.
        if query.has_flags(PacketFlag::RESPONSE) || query.opcode() != OPCODE::StandardQuery {
            continue;
        }

        // Recognize AAAA questions for us too, even though we only ever have an
        // A record to offer: replying with an empty-of-AAAA answer set tells a
        // dual-stack resolver "no IPv6 here, use the A record"
        let Some(question) = query.questions.iter().find(|q| {
            matches!(q.qclass, QCLASS::CLASS(CLASS::IN) | QCLASS::ANY)
                && matches!(q.qtype, QTYPE::TYPE(TYPE::A | TYPE::AAAA) | QTYPE::ANY)
                && same_name(&q.qname, &our_name)
        }) else {
            continue;
        };
        let wants_unicast_reply = question.unicast_response;
        let is_legacy_unicast = remote.endpoint.port != SERVER_PORT;

        // RFC 6762 SS6: wait a random 20-120ms before replying, to reduce
        // collisions when several devices answer at once.
        Timer::after(Duration::from_millis(20 + (rng.random() % 100) as u64)).await;

        let mut reply = Packet::new_reply(query.id());
        if is_legacy_unicast {
            reply.questions = query.questions;
        }
        reply.answers.push(ResourceRecord::new(
            our_name.clone(),
            CLASS::IN,
            if is_legacy_unicast {
                MDNS_TTL_SECS.min(10)
            } else {
                MDNS_TTL_SECS
            },
            RData::A(A::from(our_ip)),
        ));

        let Ok(bytes) = reply.build_bytes_vec() else {
            continue;
        };

        // NOTE: build a fresh UdpMetadata from just the endpoint rather than
        // reusing `remote` wholesale - `remote.local_address` carries the
        // *received* packet's destination address (224.0.0.251, the
        // multicast group), and embassy-net/smoltcp interprets that same
        // field as the desired *source* address on an outgoing send. Reusing
        // `remote` directly made every unicast reply go out claiming to
        // originate from the multicast group address - not a valid unicast
        // source, silently discarded by the receiver - instead of letting the
        // stack pick our real address.
        let dest: UdpMetadata = if is_legacy_unicast || wants_unicast_reply {
            remote.endpoint.into()
        } else {
            (MDNS_GROUP, SERVER_PORT).into()
        };
        if let Err(e) = socket.send_to(&bytes, dest).await {
            info!("[mdns] send error: {e:?}");
        }
    }
}
