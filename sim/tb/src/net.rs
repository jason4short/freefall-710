//! Hosts on the firmware's network: the testbench's end of the radio link,
//! each with an IP stack of its own, and TCP connections and UDP sockets on
//! them for talking to the firmware.
//!
//! Everything runs on the simulation executor and clock, so an exchange is
//! deterministic and takes no wall-clock time.

use core::net::{IpAddr, Ipv4Addr, SocketAddrV4};
use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use embassy_futures::select::{Either, select};
use embassy_net::tcp::TcpSocket;
use embassy_net::udp::{PacketMetadata, UdpSocket as NetUdpSocket};
use embassy_net::{Runner, Stack, StackResources};
use embassy_net_driver::{Capabilities, Driver, HardwareAddress, LinkState};
use esp_radio::sim::{self as radio, Iface};
use freefall_sim_kernel::Sim;

/// Sockets each host can have open at once.
const SOCKETS: usize = 8;

/// Size of each direction's buffer in a TCP connection.
const TCP_BUFFER_SIZE: usize = 4096;

/// Largest UDP payload a socket handles, and datagrams it can buffer each way.
const UDP_MAX_PAYLOAD: usize = 1472;
const UDP_DATAGRAMS: usize = 8;

/// A host's IP stack, for opening connections to the firmware.
#[derive(Clone, Copy)]
pub struct Host {
    stack: Stack<'static>,
}

impl Host {
    /// Starts a host with MAC address `mac` on interface `iface` of the
    /// firmware's radio, and registers its stack's task with `sim`. The host
    /// only exchanges frames while `attached` returns true: for a network,
    /// while the firmware is joined to it.
    pub(crate) fn new(
        sim: &mut Sim,
        iface: Iface,
        mac: [u8; 6],
        attached: impl Fn() -> bool + 'static,
        config: embassy_net::Config,
        seed: u64,
    ) -> Self {
        let driver = HostDriver { iface, mac, attached: Box::new(attached) };
        let resources = Box::leak(Box::new(StackResources::<SOCKETS>::new()));
        let (stack, runner) = embassy_net::new(driver, config, resources, seed);
        sim.register_task(run_stack(runner));
        Self { stack }
    }

    /// The host's IP stack, for opening sockets of its own.
    pub fn stack(&self) -> Stack<'static> {
        self.stack
    }

    /// Opens a TCP connection to `remote`, and registers its task with
    /// `sim`. It connects, and then exchanges data, as the simulation runs.
    pub fn connect(&self, sim: &mut Sim, remote: SocketAddrV4) -> Arc<Mutex<TcpConnection>> {
        let connection = Arc::new(Mutex::new(TcpConnection {
            remote,
            state: TcpState::Connecting,
            to_send: VecDeque::new(),
            received: Vec::new(),
            close_requested: false,
            waker: None,
        }));
        sim.register_task(run_connection(self.stack, connection.clone()));
        connection
    }

    /// Binds a UDP socket to `port`, and registers its task with `sim`.
    /// Datagrams queued on it go out, and ones arriving collect in it, as
    /// the simulation runs.
    pub fn bind_udp(&self, sim: &mut Sim, port: u16) -> Arc<Mutex<UdpSocket>> {
        let socket = Arc::new(Mutex::new(UdpSocket {
            port,
            state: UdpState::Binding,
            to_send: VecDeque::new(),
            received: VecDeque::new(),
            close_requested: false,
            waker: None,
        }));
        sim.register_task(run_udp(self.stack, socket.clone()));
        socket
    }

    /// Joins multicast group `group`, so that datagrams sent to it reach the
    /// host's sockets.
    pub fn join_multicast_group(&self, group: Ipv4Addr) {
        self.stack
            .join_multicast_group(group)
            .unwrap_or_else(|error| panic!("cannot join multicast group {group}: {error:?}"));
    }
}

async fn run_stack(mut runner: Runner<'static, HostDriver>) {
    runner.run().await
}

/// Where a TCP connection is in its life.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TcpState {
    Connecting,
    /// Connected, and the firmware has not closed its side.
    Open,
    /// Both sides closed, or the firmware closed its side and everything
    /// queued to send has been sent.
    Closed,
    /// The connection could not be made, or broke.
    Failed(String),
}

/// A TCP connection from a testbench host to the firmware.
///
/// Data queued with [`send`](Self::send) goes out, and data the firmware
/// sends collects in [`received`](Self::received), as the simulation runs.
/// When the firmware closes its side, the connection closes ours too, once
/// everything queued has been sent.
pub struct TcpConnection {
    /// The firmware's end.
    pub remote: SocketAddrV4,
    state: TcpState,
    to_send: VecDeque<u8>,
    received: Vec<u8>,
    close_requested: bool,
    /// Wakes the connection's task when there is something to do.
    waker: Option<Waker>,
}

impl TcpConnection {
    pub fn state(&self) -> &TcpState {
        &self.state
    }

    /// Whether the connection is over, closed or failed.
    pub fn is_finished(&self) -> bool {
        matches!(self.state, TcpState::Closed | TcpState::Failed(_))
    }

    /// Queues `data` to send to the firmware.
    pub fn send(&mut self, data: &[u8]) {
        self.to_send.extend(data);
        self.wake();
    }

    /// Everything received from the firmware so far.
    pub fn received(&self) -> &[u8] {
        &self.received
    }

    /// Takes what has been received so far, leaving nothing.
    pub fn take_received(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.received)
    }

    /// Closes our side once everything queued has been sent. The firmware
    /// can still send until it closes its side.
    pub fn close(&mut self) {
        self.close_requested = true;
        self.wake();
    }

    fn wake(&mut self) {
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

/// What the connection's task has to do next on our side.
enum Outbound {
    Send(Vec<u8>),
    Close,
}

/// Plays out a connection: connects, then moves data both ways until both
/// sides have closed.
async fn run_connection(stack: Stack<'static>, connection: Arc<Mutex<TcpConnection>>) {
    let set_state = |state| connection.lock().unwrap().state = state;
    let remote = connection.lock().unwrap().remote;
    let mut rx_buffer = vec![0; TCP_BUFFER_SIZE];
    let mut tx_buffer = vec![0; TCP_BUFFER_SIZE];
    let mut socket = TcpSocket::new(stack, &mut rx_buffer, &mut tx_buffer);
    if let Err(error) = socket.connect(remote).await {
        set_state(TcpState::Failed(format!("connect failed: {error:?}")));
        return;
    }
    set_state(TcpState::Open);

    // What to do on our side, once there is something.
    let next_outbound = || {
        poll_fn(|cx: &mut Context| {
            let mut connection = connection.lock().unwrap();
            if !connection.to_send.is_empty() {
                Poll::Ready(Outbound::Send(connection.to_send.drain(..).collect()))
            } else if connection.close_requested {
                Poll::Ready(Outbound::Close)
            } else {
                connection.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
    };

    let mut chunk = [0; 1024];
    let mut remote_closed = false;
    let mut local_closed = false;
    while !(remote_closed && local_closed) {
        // Reading is cancel safe: dropping a pending read loses nothing.
        let event = if remote_closed {
            Either::Second(next_outbound().await)
        } else if local_closed {
            Either::First(socket.read(&mut chunk).await)
        } else {
            select(socket.read(&mut chunk), next_outbound()).await
        };
        match event {
            Either::First(Ok(0)) => remote_closed = true,
            Either::First(Ok(n)) => connection.lock().unwrap().received.extend(&chunk[..n]),
            Either::First(Err(error)) => {
                set_state(TcpState::Failed(format!("read failed: {error:?}")));
                return;
            }
            Either::Second(Outbound::Send(data)) => {
                let mut sent = 0;
                while sent < data.len() {
                    match socket.write(&data[sent..]).await {
                        Ok(n) => sent += n,
                        Err(error) => {
                            set_state(TcpState::Failed(format!("write failed: {error:?}")));
                            return;
                        }
                    }
                }
            }
            Either::Second(Outbound::Close) => local_closed = true,
        }
        // The firmware closing its side closes ours once everything queued
        // has gone.
        if remote_closed && !local_closed {
            let connection = connection.lock().unwrap();
            local_closed = connection.to_send.is_empty();
        }
    }
    // Wait for our close to reach the firmware, as a real client would. Just
    // dropping the socket would leave the firmware's end half open, holding
    // one of its few connection slots until it times out.
    socket.close();
    let _ = socket.flush().await;
    set_state(TcpState::Closed);
}

/// Where a UDP socket is in its life.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UdpState {
    /// Not yet bound: its task has not run yet.
    Binding,
    Open,
    Closed,
    /// The port could not be bound, or sending failed.
    Failed(String),
}

/// A datagram a UDP socket received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datagram {
    pub from: SocketAddrV4,
    /// The address it was sent to: the host's own, or a multicast or
    /// broadcast address.
    pub to: Option<Ipv4Addr>,
    pub payload: Vec<u8>,
}

/// A UDP socket on a testbench host.
pub struct UdpSocket {
    /// The port the socket is bound to.
    pub port: u16,
    state: UdpState,
    to_send: VecDeque<(SocketAddrV4, Vec<u8>)>,
    received: VecDeque<Datagram>,
    close_requested: bool,
    /// Wakes the socket's task when there is something to send.
    waker: Option<Waker>,
}

impl UdpSocket {
    pub fn state(&self) -> &UdpState {
        &self.state
    }

    /// Queues `payload` to send to `to`, which may be a multicast or
    /// broadcast address.
    pub fn send_to(&mut self, to: SocketAddrV4, payload: &[u8]) {
        assert!(
            payload.len() <= UDP_MAX_PAYLOAD,
            "UDP payload of {} bytes is over {UDP_MAX_PAYLOAD}",
            payload.len()
        );
        self.to_send.push_back((to, payload.into()));
        self.wake();
    }

    /// The datagrams received and not yet taken, oldest first.
    pub fn received(&self) -> &VecDeque<Datagram> {
        &self.received
    }

    /// Takes the oldest datagram received.
    pub fn take_received(&mut self) -> Option<Datagram> {
        self.received.pop_front()
    }

    /// Closes the socket once everything queued has been sent, freeing the
    /// port.
    pub fn close(&mut self) {
        self.close_requested = true;
        self.wake();
    }

    fn wake(&mut self) {
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

/// What a UDP socket's task has to do next on our side.
enum UdpOutbound {
    Send(SocketAddrV4, Vec<u8>),
    Close,
}

/// Plays out a UDP socket: binds it, then sends and receives until closed.
async fn run_udp(stack: Stack<'static>, udp: Arc<Mutex<UdpSocket>>) {
    let set_state = |state| udp.lock().unwrap().state = state;
    let port = udp.lock().unwrap().port;
    let mut rx_meta = [PacketMetadata::EMPTY; UDP_DATAGRAMS];
    let mut tx_meta = [PacketMetadata::EMPTY; UDP_DATAGRAMS];
    let mut rx_buffer = vec![0; UDP_MAX_PAYLOAD * UDP_DATAGRAMS];
    let mut tx_buffer = vec![0; UDP_MAX_PAYLOAD * UDP_DATAGRAMS];
    let mut socket = NetUdpSocket::new(
        stack,
        &mut rx_meta,
        &mut rx_buffer,
        &mut tx_meta,
        &mut tx_buffer,
    );
    if let Err(error) = socket.bind(port) {
        set_state(UdpState::Failed(format!(
            "cannot bind port {port}: {error:?}"
        )));
        return;
    }
    set_state(UdpState::Open);

    let next_outbound = || {
        poll_fn(|cx: &mut Context| {
            let mut udp = udp.lock().unwrap();
            if let Some((to, payload)) = udp.to_send.pop_front() {
                Poll::Ready(UdpOutbound::Send(to, payload))
            } else if udp.close_requested {
                Poll::Ready(UdpOutbound::Close)
            } else {
                udp.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
    };

    let mut buffer = vec![0; UDP_MAX_PAYLOAD];
    loop {
        // Receiving is cancel safe: dropping a pending receive loses nothing.
        match select(socket.recv_from(&mut buffer), next_outbound()).await {
            Either::First(Ok((len, meta))) => {
                let IpAddr::V4(from) = IpAddr::from(meta.endpoint.addr) else {
                    continue;
                };
                let to = meta.local_address.and_then(|to| match IpAddr::from(to) {
                    IpAddr::V4(to) => Some(to),
                    IpAddr::V6(_) => None,
                });
                udp.lock().unwrap().received.push_back(Datagram {
                    from: SocketAddrV4::new(from, meta.endpoint.port),
                    to,
                    payload: buffer[..len].to_vec(),
                });
            }
            // Only a datagram too big for the buffer; it is dropped.
            Either::First(Err(_)) => {}
            Either::Second(UdpOutbound::Send(to, payload)) => {
                if let Err(error) = socket.send_to(&payload, to).await {
                    set_state(UdpState::Failed(format!("send to {to} failed: {error:?}")));
                    return;
                }
            }
            Either::Second(UdpOutbound::Close) => break,
        }
    }
    socket.flush().await;
    set_state(UdpState::Closed);
}

/// A host's end of a radio link: frames to and from one of the firmware's
/// interfaces, while the host is attached to it.
struct HostDriver {
    iface: Iface,
    mac: [u8; 6],
    attached: Box<dyn Fn() -> bool>,
}

impl HostDriver {
    /// Whether frames can pass. Wakes the context's waker when the link
    /// changes or the firmware transmits.
    fn link_up(&self, cx: &mut Context) -> bool {
        radio::poll_link_up(self.iface, cx) && (self.attached)()
    }
}

struct RxToken(Vec<u8>);
struct TxToken(Iface);

impl embassy_net_driver::RxToken for RxToken {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(mut self, f: F) -> R {
        f(&mut self.0)
    }
}

impl embassy_net_driver::TxToken for TxToken {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = vec![0; len];
        let result = f(&mut frame);
        radio::send(self.0, frame);
        result
    }
}

impl Driver for HostDriver {
    type RxToken<'a> = RxToken;
    type TxToken<'a> = TxToken;

    fn receive(&mut self, cx: &mut Context) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        // Frames on the station link are for whichever network the firmware
        // is joined to; leave them for that one.
        if !self.link_up(cx) {
            return None;
        }
        match radio::poll_recv(self.iface, cx) {
            Poll::Ready(frame) => Some((RxToken(frame), TxToken(self.iface))),
            Poll::Pending => None,
        }
    }

    fn transmit(&mut self, cx: &mut Context) -> Option<Self::TxToken<'_>> {
        self.link_up(cx).then_some(TxToken(self.iface))
    }

    fn link_state(&mut self, cx: &mut Context) -> LinkState {
        if self.link_up(cx) {
            LinkState::Up
        } else {
            LinkState::Down
        }
    }

    fn capabilities(&self) -> Capabilities {
        let mut caps = Capabilities::default();
        caps.max_transmission_unit = 1514;
        caps
    }

    fn hardware_address(&self) -> HardwareAddress {
        HardwareAddress::Ethernet(self.mac)
    }
}
