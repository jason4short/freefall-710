//! mDNS queries to the firmware, from a testbench host, in each of the forms
//! a responder has to handle (RFC 6762).

use core::net::{Ipv4Addr, SocketAddrV4};
use std::sync::atomic::{AtomicU16, Ordering};

use embassy_time::Duration;
use freefall_sim_kernel::Sim;
use simple_dns::rdata::RData;
use simple_dns::{CLASS, Name, Packet, PacketFlag, QCLASS, QTYPE, Question, TYPE};

use crate::net::{Datagram, Host, UdpState};

/// The mDNS multicast group and port.
pub const MDNS_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
pub const MDNS_PORT: u16 = 5353;

/// How a query is asked, which decides how it should be answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryKind {
    /// From port 5353, as a full mDNS participant: the answer is multicast.
    Multicast,
    /// From port 5353 with the QU bit set: the answer comes straight back.
    Unicast,
    /// From another port, as a one-shot resolver (RFC 6762 section 6.7)
    /// such as Android's: the answer comes straight back, repeats the
    /// question, and has a TTL of at most 10 s.
    Legacy,
}

/// An answer to an A query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The address the name resolves to.
    pub address: Ipv4Addr,
    /// How long, in seconds, the answer may be cached.
    pub ttl: u32,
    /// Who answered.
    pub from: SocketAddrV4,
    /// Where the answer was sent: the multicast group, or the asking host.
    pub to: Option<Ipv4Addr>,
    /// Whether the answer repeats the question, as a legacy one must.
    pub repeats_question: bool,
}

/// Asks mDNS queries from a host.
#[derive(Clone, Copy)]
pub struct MdnsResolver {
    pub host: Host,
    /// How long to wait for an answer.
    pub timeout: Duration,
}

impl MdnsResolver {
    /// A resolver on `host`. Joins `host` to the mDNS group, to hear
    /// multicast answers.
    pub fn new(host: Host) -> Self {
        host.join_multicast_group(MDNS_GROUP);
        Self { host, timeout: Duration::from_secs(1) }
    }

    /// The address `name` (such as `freefall800.local`) resolves to, asked
    /// as a full mDNS participant. `None` if nothing answered in time.
    pub fn resolve(&self, sim: &mut Sim, name: &str) -> Option<Ipv4Addr> {
        self.query(sim, name, QueryKind::Multicast)
            .map(|answer| answer.address)
    }

    /// Asks for `name`'s A record as `kind` says, and runs the simulation
    /// until an answer arrives or the timeout passes. Names are compared
    /// without regard to ASCII case, as DNS does.
    pub fn query(&self, sim: &mut Sim, name: &str, kind: QueryKind) -> Option<Answer> {
        // A legacy resolver asks from a port of its own, a fresh one each time.
        static NEXT_LEGACY_PORT: AtomicU16 = AtomicU16::new(49152);
        let port = match kind {
            QueryKind::Legacy => NEXT_LEGACY_PORT.fetch_add(1, Ordering::SeqCst),
            QueryKind::Multicast | QueryKind::Unicast => MDNS_PORT,
        };
        // Multicast queries carry ID 0; a legacy resolver picks its own.
        let id = if kind == QueryKind::Legacy { 0x4d44 } else { 0 };
        let mut query = Packet::new_query(id);
        query.questions.push(Question::new(
            Name::new(name).unwrap_or_else(|e| panic!("bad name {name:?}: {e}")),
            QTYPE::TYPE(TYPE::A),
            QCLASS::CLASS(CLASS::IN),
            kind == QueryKind::Unicast,
        ));
        let query = query.build_bytes_vec().expect("encode the query");

        let socket = self.host.bind_udp(sim, port);
        socket
            .lock()
            .unwrap()
            .send_to(SocketAddrV4::new(MDNS_GROUP, MDNS_PORT), &query);
        let mut answer = None;
        sim.run_until(self.timeout, || {
            let mut socket = socket.lock().unwrap();
            while answer.is_none()
                && let Some(datagram) = socket.take_received()
            {
                answer = parse_answer(&datagram, name, id);
            }
            answer.is_some()
        });

        // Free the port for the next query.
        socket.lock().unwrap().close();
        let closed = sim.run_until(Duration::from_secs(1), || {
            matches!(
                socket.lock().unwrap().state(),
                UdpState::Closed | UdpState::Failed(_)
            )
        });
        assert!(closed, "the query's socket never closed");
        answer
    }
}

/// The A record for `name` in `datagram`, if it is an answer to query `id`.
fn parse_answer(datagram: &Datagram, name: &str, id: u16) -> Option<Answer> {
    let packet = Packet::parse(&datagram.payload).ok()?;
    if !packet.has_flags(PacketFlag::RESPONSE) || packet.id() != id {
        return None;
    }
    let same_name = |other: &Name| other.to_string().eq_ignore_ascii_case(name);
    packet
        .answers
        .iter()
        .find_map(|record| match &record.rdata {
            RData::A(a) if same_name(&record.name) => Some(Answer {
                address: Ipv4Addr::from(a.address),
                ttl: record.ttl,
                from: datagram.from,
                to: datagram.to,
                repeats_question: packet.questions.iter().any(|q| same_name(&q.qname)),
            }),
            _ => None,
        })
}
