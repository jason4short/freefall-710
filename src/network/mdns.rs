use alloc::format;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::net::Ipv4Addr;

use embassy_futures::select::{Either, select};
use embassy_net::Stack;
use embassy_net::udp::{PacketMetadata, UdpMetadata, UdpSocket};
use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex as AsyncMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Timer, with_timeout};
use esp_hal::rng::Rng;
use simple_dns::rdata::{A, PTR, RData, SRV, TXT};
use simple_dns::{CLASS, Name, OPCODE, Packet, PacketFlag, QCLASS, QTYPE, Question, ResourceRecord, TYPE};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::device_config::{self, FixedStr};

const SERVER_PORT: u16 = 5353;
const MDNS_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_TTL_SECS: u32 = 60;
const SERVICES_META: &str = "_services._dns-sd._udp.local";
const HTTP_SERVICE: &str = "_http._tcp.local";
const DEVICE_INFO_SERVICE: &str = "_device-info._tcp.local";
/// Friendly DNS-SD instance name (e.g. "Masterbuilt 710 Smoker" on electric_710).
const FRIENDLY_NAME: &str = env!("HW_MODEL_NAME");

/// Serializes outbound mDNS A-record lookups so only one name is in flight at a time.
static RESOLVE_LOCK: AsyncMutex<CriticalSectionRawMutex, ()> = AsyncMutex::new(());
/// The `.local` hostname currently being resolved (None when idle).
static RESOLVE_TARGET: BlockingMutex<CriticalSectionRawMutex, RefCell<Option<FixedStr<64>>>> =
    BlockingMutex::new(RefCell::new(None));
/// Signals `mdns::run` to transmit a query for `RESOLVE_TARGET`.
static RESOLVE_REQ: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Delivers the resolved IPv4 address back to `resolve`.
static RESOLVE_RES: Signal<CriticalSectionRawMutex, Ipv4Addr> = Signal::new();

/// Clears `RESOLVE_TARGET` when `resolve` finishes or is cancelled (e.g. network rebuild).
struct ResolveGuard;
impl Drop for ResolveGuard {
    fn drop(&mut self) {
        RESOLVE_TARGET.lock(|t| *t.borrow_mut() = None);
    }
}

/// Resolves a `.local` hostname (like `homeassistant.local`) to an IPv4 address
/// over the shared mDNS socket, retrying once halfway through `timeout`.
pub async fn resolve(host: &str, timeout: Duration) -> Option<Ipv4Addr> {
    let trimmed = host.trim().trim_end_matches('.');
    if !device_config::is_local_hostname(trimmed) {
        return None;
    }
    let target = FixedStr::<64>::try_from(trimmed).ok()?;
    let _lock = RESOLVE_LOCK.lock().await;
    RESOLVE_RES.reset();
    RESOLVE_TARGET.lock(|t| *t.borrow_mut() = Some(target));
    let _guard = ResolveGuard;

    let half = Duration::from_millis((timeout.as_millis() / 2).max(250));
    for _ in 0..2 {
        RESOLVE_REQ.signal(());
        if let Ok(ip) = with_timeout(half, RESOLVE_RES.wait()).await {
            return Some(ip);
        }
    }
    None
}

/// Builds an mDNS A-record query with the unicast-response (QU) bit set.
fn build_a_query(host: &str) -> Option<Vec<u8>> {
    let name = Name::new(host).ok()?;
    let mut query = Packet::new_query(0);
    query.questions.push(Question::new(
        name,
        QTYPE::TYPE(TYPE::A),
        QCLASS::CLASS(CLASS::IN),
        true,
    ));
    query.build_bytes_vec().ok()
}

/// Extracts an IPv4 A record matching `target` from a parsed mDNS response packet.
fn extract_a_answer(packet: &Packet<'_>, target: &str) -> Option<Ipv4Addr> {
    if !packet.has_flags(PacketFlag::RESPONSE) {
        return None;
    }
    let want = Name::new(target).ok()?;
    packet
        .answers
        .iter()
        .chain(packet.additional_records.iter())
        .find_map(|rr| match &rr.rdata {
            RData::A(a) if same_name(&rr.name, &want) => Some(Ipv4Addr::from(a.address)),
            _ => None,
        })
}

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

fn http_txt() -> TXT<'static> {
    let mut txt = TXT::new();
    let _ = txt.add_string(concat!("model=", env!("HW_MODEL_NAME")));
    let _ = txt.add_string("vendor=Masterbuilt");
    #[cfg(model = "electric_710")]
    let _ = txt.add_string("sku=MB20070924");
    let _ = txt.add_string("path=/");
    txt
}

fn device_info_txt() -> TXT<'static> {
    let mut txt = TXT::new();
    let _ = txt.add_string(concat!("model=", env!("HW_MODEL_NAME")));
    txt
}

fn reverse_arpa(ip: Ipv4Addr) -> alloc::string::String {
    let [a, b, c, d] = ip.octets();
    format!("{d}.{c}.{b}.{a}.in-addr.arpa")
}

/// Builds an unsolicited mDNS/DNS-SD announcement so passive LAN scanners
/// (RustyFing, Fing, Bonjour, routers) pick up the friendly name immediately.
fn build_announcement(full_name: &str, our_ip: Ipv4Addr) -> Option<Vec<u8>> {
    let our_name = Name::new_unchecked(full_name);
    let http_svc = Name::new_unchecked(HTTP_SERVICE);
    let info_svc = Name::new_unchecked(DEVICE_INFO_SERVICE);
    let http_inst_str = format!("{FRIENDLY_NAME}.{HTTP_SERVICE}");
    let info_inst_str = format!("{FRIENDLY_NAME}.{DEVICE_INFO_SERVICE}");
    let http_inst = Name::new_unchecked(&http_inst_str);
    let info_inst = Name::new_unchecked(&info_inst_str);

    let mut pkt = Packet::new_reply(0);
    pkt.answers.push(ResourceRecord::new(
        http_svc,
        CLASS::IN,
        MDNS_TTL_SECS,
        RData::PTR(PTR(http_inst.clone())),
    ));
    pkt.answers.push(ResourceRecord::new(
        http_inst.clone(),
        CLASS::IN,
        MDNS_TTL_SECS,
        RData::SRV(SRV { priority: 0, weight: 0, port: 80, target: our_name.clone() }),
    ));
    pkt.answers.push(ResourceRecord::new(
        http_inst,
        CLASS::IN,
        MDNS_TTL_SECS,
        RData::TXT(http_txt()),
    ));
    pkt.answers.push(ResourceRecord::new(
        info_svc,
        CLASS::IN,
        MDNS_TTL_SECS,
        RData::PTR(PTR(info_inst.clone())),
    ));
    pkt.answers.push(ResourceRecord::new(
        info_inst,
        CLASS::IN,
        MDNS_TTL_SECS,
        RData::TXT(device_info_txt()),
    ));
    pkt.answers.push(ResourceRecord::new(
        our_name,
        CLASS::IN,
        MDNS_TTL_SECS,
        RData::A(A::from(our_ip)),
    ));
    pkt.build_bytes_vec().ok()
}

/// Builds an mDNS reply if `packet` asks a question we own (host A/AAAA, DNS-SD
/// `_services._dns-sd._udp.local`, `_http._tcp.local`, `_device-info._tcp.local`,
/// our service instance SRV/TXT, or our reverse IPv4 `in-addr.arpa` PTR).
/// Returns `(reply_bytes, wants_unicast_reply)`.
fn build_reply(
    packet: &Packet<'_>,
    full_name: &str,
    our_ip: Ipv4Addr,
    is_legacy_unicast: bool,
) -> Option<(Vec<u8>, bool)> {
    let ttl = if is_legacy_unicast { MDNS_TTL_SECS.min(10) } else { MDNS_TTL_SECS };
    let our_name = Name::new_unchecked(full_name);
    let services_meta = Name::new_unchecked(SERVICES_META);
    let http_svc = Name::new_unchecked(HTTP_SERVICE);
    let info_svc = Name::new_unchecked(DEVICE_INFO_SERVICE);
    let http_inst_str = format!("{FRIENDLY_NAME}.{HTTP_SERVICE}");
    let info_inst_str = format!("{FRIENDLY_NAME}.{DEVICE_INFO_SERVICE}");
    let http_inst = Name::new_unchecked(&http_inst_str);
    let info_inst = Name::new_unchecked(&info_inst_str);
    let arpa_str = reverse_arpa(our_ip);
    let arpa_name = Name::new_unchecked(&arpa_str);

    let mut reply = Packet::new_reply(packet.id());
    let mut matched = false;
    let mut wants_unicast = false;
    let mut include_a_additional = false;

    for q in &packet.questions {
        if !matches!(q.qclass, QCLASS::CLASS(CLASS::IN) | QCLASS::ANY) {
            continue;
        }
        // Host A / AAAA / ANY
        if matches!(q.qtype, QTYPE::TYPE(TYPE::A | TYPE::AAAA) | QTYPE::ANY)
            && same_name(&q.qname, &our_name)
        {
            matched = true;
            wants_unicast |= q.unicast_response;
            reply.answers.push(ResourceRecord::new(
                our_name.clone(),
                CLASS::IN,
                ttl,
                RData::A(A::from(our_ip)),
            ));
        } else if matches!(q.qtype, QTYPE::TYPE(TYPE::PTR) | QTYPE::ANY)
            && same_name(&q.qname, &services_meta)
        {
            matched = true;
            wants_unicast |= q.unicast_response;
            reply.answers.push(ResourceRecord::new(
                services_meta.clone(),
                CLASS::IN,
                ttl,
                RData::PTR(PTR(http_svc.clone())),
            ));
            reply.answers.push(ResourceRecord::new(
                services_meta.clone(),
                CLASS::IN,
                ttl,
                RData::PTR(PTR(info_svc.clone())),
            ));
        } else if matches!(q.qtype, QTYPE::TYPE(TYPE::PTR) | QTYPE::ANY)
            && same_name(&q.qname, &http_svc)
        {
            matched = true;
            wants_unicast |= q.unicast_response;
            include_a_additional = true;
            reply.answers.push(ResourceRecord::new(
                http_svc.clone(),
                CLASS::IN,
                ttl,
                RData::PTR(PTR(http_inst.clone())),
            ));
            reply.additional_records.push(ResourceRecord::new(
                http_inst.clone(),
                CLASS::IN,
                ttl,
                RData::SRV(SRV { priority: 0, weight: 0, port: 80, target: our_name.clone() }),
            ));
            reply.additional_records.push(ResourceRecord::new(
                http_inst.clone(),
                CLASS::IN,
                ttl,
                RData::TXT(http_txt()),
            ));
        } else if matches!(q.qtype, QTYPE::TYPE(TYPE::PTR) | QTYPE::ANY)
            && same_name(&q.qname, &info_svc)
        {
            matched = true;
            wants_unicast |= q.unicast_response;
            reply.answers.push(ResourceRecord::new(
                info_svc.clone(),
                CLASS::IN,
                ttl,
                RData::PTR(PTR(info_inst.clone())),
            ));
            reply.additional_records.push(ResourceRecord::new(
                info_inst.clone(),
                CLASS::IN,
                ttl,
                RData::TXT(device_info_txt()),
            ));
        } else if same_name(&q.qname, &http_inst)
            && matches!(q.qtype, QTYPE::TYPE(TYPE::SRV | TYPE::TXT) | QTYPE::ANY)
        {
            matched = true;
            wants_unicast |= q.unicast_response;
            include_a_additional = true;
            if matches!(q.qtype, QTYPE::TYPE(TYPE::SRV) | QTYPE::ANY) {
                reply.answers.push(ResourceRecord::new(
                    http_inst.clone(),
                    CLASS::IN,
                    ttl,
                    RData::SRV(SRV { priority: 0, weight: 0, port: 80, target: our_name.clone() }),
                ));
            }
            if matches!(q.qtype, QTYPE::TYPE(TYPE::TXT) | QTYPE::ANY) {
                reply.answers.push(ResourceRecord::new(
                    http_inst.clone(),
                    CLASS::IN,
                    ttl,
                    RData::TXT(http_txt()),
                ));
            }
        } else if same_name(&q.qname, &info_inst)
            && matches!(q.qtype, QTYPE::TYPE(TYPE::TXT) | QTYPE::ANY)
        {
            matched = true;
            wants_unicast |= q.unicast_response;
            reply.answers.push(ResourceRecord::new(
                info_inst.clone(),
                CLASS::IN,
                ttl,
                RData::TXT(device_info_txt()),
            ));
        } else if matches!(q.qtype, QTYPE::TYPE(TYPE::PTR) | QTYPE::ANY)
            && same_name(&q.qname, &arpa_name)
        {
            matched = true;
            wants_unicast |= q.unicast_response;
            reply.answers.push(ResourceRecord::new(
                arpa_name.clone(),
                CLASS::IN,
                ttl,
                RData::PTR(PTR(our_name.clone())),
            ));
        }
    }

    if !matched {
        return None;
    }
    if include_a_additional {
        reply.additional_records.push(ResourceRecord::new(
            our_name,
            CLASS::IN,
            ttl,
            RData::A(A::from(our_ip)),
        ));
    }
    if is_legacy_unicast {
        reply.questions = packet.questions.clone();
    }
    let bytes = reply.build_bytes_vec().ok()?;
    Some((bytes, wants_unicast))
}

/// This is hand-rolled on top of `simple-dns` (a small, flat parser) rather
/// than the `edge-mdns` + `domain`. The latter did not work well in a constrained
/// stack environment.
///
/// Answers mDNS/DNS-SD queries for the device's configured hostname
/// (`DEVICE_CONFIG`'s `mdns_hostname`, as `<hostname>.local`), advertises
/// `_http._tcp.local` and `_device-info._tcp.local` under `HW_MODEL_NAME`
/// (e.g. "Masterbuilt 710 Smoker"), answers reverse IPv4 PTR lookups, and
/// serves outbound `.local` A-record lookups (for MQTT broker discovery) on
/// the same UDP socket.
///
/// Replies directly to the sender (rather than multicasting) whenever the
/// query's QU bit requests it, or whenever the query didn't come from port
/// 5353 in the first place - the latter is a "legacy unicast" query per RFC
/// 6762 SS6.7, from a one-shot resolver that isn't a full mDNS participant.
/// This legacy unicast behavior is used by Android, so we can't just ignore it.
pub async fn run(net_stack: Stack<'_>) {
    net_stack.wait_config_up().await;
    let initial_ip = net_stack
        .config_v4()
        .map(|cfg| cfg.address.address())
        .unwrap_or(Ipv4Addr::UNSPECIFIED);

    net_stack
        .join_multicast_group(MDNS_GROUP)
        .expect("failed to join mDNS multicast group");

    let mut rx_meta = [PacketMetadata::EMPTY; 4];
    let mut rx_buf = [0u8; 512];
    let mut tx_meta = [PacketMetadata::EMPTY; 4];
    let mut tx_buf = [0u8; 768];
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
    info!("[mdns] answering as '{full_name}' ('{FRIENDLY_NAME}') -> {initial_ip}");

    // Announce our DNS-SD service once IP is up so passive scanners pick up the friendly name.
    if !initial_ip.is_unspecified()
        && let Some(bytes) = build_announcement(&full_name, initial_ip)
    {
        let _ = socket.send_to(&bytes, (MDNS_GROUP, SERVER_PORT)).await;
    }

    let rng = Rng::new();
    let mut buf = [0u8; 512];
    loop {
        let (len, remote) = match select(socket.recv_from(&mut buf), RESOLVE_REQ.wait()).await {
            Either::First(Ok(r)) => r,
            Either::First(Err(e)) => {
                info!("[mdns] recv error: {e:?}");
                continue;
            }
            Either::Second(()) => {
                if let Some(target) = RESOLVE_TARGET.lock(|t| *t.borrow())
                    && let Some(bytes) = build_a_query(target.as_str())
                    && let Err(e) = socket.send_to(&bytes, (MDNS_GROUP, SERVER_PORT)).await
                {
                    info!("[mdns] query send error: {e:?}");
                }
                continue;
            }
        };

        let Ok(packet) = Packet::parse(&buf[..len]) else {
            continue;
        };

        // Check if this response answers an active outbound lookup (e.g. MQTT broker).
        if packet.has_flags(PacketFlag::RESPONSE) {
            if let Some(target) = RESOLVE_TARGET.lock(|t| *t.borrow())
                && let Some(ip) = extract_a_answer(&packet, target.as_str())
            {
                RESOLVE_TARGET.lock(|t| *t.borrow_mut() = None);
                RESOLVE_RES.signal(ip);
            }
            continue;
        }

        if packet.opcode() != OPCODE::StandardQuery {
            continue;
        }

        // Read the stack's current IPv4 address each time so a DHCP renewal or
        // subnet change never leaves us advertising a stale address.
        let Some(our_ip) = net_stack.config_v4().map(|cfg| cfg.address.address()) else {
            continue;
        };

        // Pick up a hostname change, if one happened, before handling this packet.
        if let Some(new_config) = config_rx.try_get()
            && new_config.mdns_hostname != hostname
        {
            hostname = new_config.mdns_hostname;
            full_name = alloc::format!("{}.local", hostname.as_str());
            info!("[mdns] now answering as '{full_name}'");
        }

        let is_legacy_unicast = remote.endpoint.port != SERVER_PORT;
        let Some((bytes, wants_unicast_reply)) =
            build_reply(&packet, &full_name, our_ip, is_legacy_unicast)
        else {
            continue;
        };

        // RFC 6762 SS6: wait a random 20-120ms before replying, to reduce
        // collisions when several devices answer at once.
        Timer::after(Duration::from_millis(20 + (rng.random() % 100) as u64)).await;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[freefall_test::test]
    fn builds_a_query_and_extracts_matching_response() {
        let q_bytes = build_a_query("homeassistant.local").expect("query builds");
        let q = Packet::parse(&q_bytes).expect("query parses");
        assert!(!q.has_flags(PacketFlag::RESPONSE));
        assert_eq!(q.questions.len(), 1);
        assert!(q.questions[0].unicast_response);

        let mut resp = Packet::new_reply(0);
        resp.answers.push(ResourceRecord::new(
            Name::new_unchecked("HomeAssistant.local"),
            CLASS::IN,
            120,
            RData::A(A::from(Ipv4Addr::new(172, 19, 168, 81))),
        ));
        let r_bytes = resp.build_bytes_vec().unwrap();
        let parsed = Packet::parse(&r_bytes).unwrap();
        assert_eq!(
            extract_a_answer(&parsed, "homeassistant.local"),
            Some(Ipv4Addr::new(172, 19, 168, 81))
        );
        assert_eq!(extract_a_answer(&parsed, "other.local"), None);
    }

    #[freefall_test::test]
    fn dns_sd_answers_http_browse_reverse_ptr_and_announcement() {
        let ip = Ipv4Addr::new(172, 19, 168, 2);

        // 1. _http._tcp.local PTR returns friendly instance + SRV/TXT/A additionals
        let mut q = Packet::new_query(0);
        q.questions.push(Question::new(
            Name::new_unchecked(HTTP_SERVICE),
            QTYPE::TYPE(TYPE::PTR),
            QCLASS::CLASS(CLASS::IN),
            false,
        ));
        let (bytes, unicast) = build_reply(&q, "freefall710.local", ip, false).expect("http PTR reply");
        assert!(!unicast);
        let parsed = Packet::parse(&bytes).unwrap();
        assert!(parsed.answers.iter().any(|rr| matches!(&rr.rdata, RData::PTR(_))));
        assert!(parsed.additional_records.iter().any(|rr| matches!(&rr.rdata, RData::SRV(s) if s.port == 80)));
        assert!(parsed.additional_records.iter().any(|rr| matches!(&rr.rdata, RData::TXT(_))));
        assert!(parsed.additional_records.iter().any(|rr| matches!(&rr.rdata, RData::A(a) if Ipv4Addr::from(a.address) == ip)));

        // 2. Reverse IPv4 PTR resolves 2.168.19.172.in-addr.arpa -> freefall710.local
        let mut rq = Packet::new_query(0);
        rq.questions.push(Question::new(
            Name::new_unchecked("2.168.19.172.in-addr.arpa"),
            QTYPE::TYPE(TYPE::PTR),
            QCLASS::CLASS(CLASS::IN),
            true,
        ));
        let (rbytes, unicast) = build_reply(&rq, "freefall710.local", ip, false).expect("reverse PTR reply");
        assert!(unicast);
        let rparsed = Packet::parse(&rbytes).unwrap();
        assert!(rparsed.answers.iter().any(|rr| matches!(&rr.rdata, RData::PTR(p) if same_name(&p.0, &Name::new_unchecked("freefall710.local")))));

        // 3. Startup announcement parses cleanly and fits well within tx_buf
        let ann = build_announcement("freefall710.local", ip).expect("announcement");
        assert!(ann.len() <= 768, "announcement {} bytes", ann.len());
        let aparsed = Packet::parse(&ann).unwrap();
        assert!(aparsed.answers.len() >= 6);
    }
}
