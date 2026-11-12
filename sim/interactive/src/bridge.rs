//! Carries the browser's connections to the device's web app: each browser
//! connection becomes a TCP connection from a testbench host to the device's
//! web server, with the bytes moved across on each step of the simulation.
//!
//! Dropping [`Bridges`] closes the web app's port and every connection
//! through it.

use core::net::SocketAddrV4;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use freefall_sim_kernel::Sim;
use freefall_tb::net::{Host, TcpConnection};

/// One browser connection, joined to one connection to the device.
struct Bridge {
    device: Arc<Mutex<TcpConnection>>,
    /// Writes to the browser.
    browser: TcpStream,
    /// What the browser sent, from its reading thread; `None` once it has
    /// closed its side.
    from_browser: Receiver<Option<Vec<u8>>>,
}

pub struct Bridges {
    /// The web app's port. Accepted from on each step, so it never blocks.
    listener: TcpListener,
    active: Vec<Bridge>,
}

impl Bridges {
    /// Takes browser connections to the web app from `listener`.
    pub fn listen(listener: TcpListener) -> Self {
        listener
            .set_nonblocking(true)
            .expect("can't make the web app's port non-blocking");
        Self { listener, active: Vec::new() }
    }

    /// Joins new browser connections to the device through `route`, turning
    /// them away while it is `None`, and moves bytes both ways.
    pub fn step(&mut self, sim: &mut Sim, route: Option<(Host, SocketAddrV4)>) {
        while let Ok((mut browser, _)) = self.listener.accept() {
            if browser.set_nonblocking(false).is_err() {
                continue;
            }
            let Some((host, device)) = route else {
                let body = "The device isn't reachable right now: its access point is down, or \
                            it hasn't joined a network and got an address yet.";
                let _ = write!(
                    browser,
                    "HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/plain\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                continue;
            };
            if let Some(bridge) = Bridge::new(sim, host, device, browser) {
                self.active.push(bridge);
            }
        }
        self.active.retain_mut(Bridge::step);
    }
}

impl Bridge {
    fn new(sim: &mut Sim, host: Host, device: SocketAddrV4, browser: TcpStream) -> Option<Self> {
        let _ = browser.set_nodelay(true);
        browser
            .set_write_timeout(Some(Duration::from_secs(5)))
            .ok()?;
        let mut reader = browser.try_clone().ok()?;
        let (send, from_browser) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if send.send(Some(buffer[..n].to_vec())).is_err() {
                            return;
                        }
                    }
                }
            }
            let _ = send.send(None);
        });
        Some(Self { device: host.connect(sim, device), browser, from_browser })
    }

    /// Moves bytes across. Returns whether the bridge is still in use.
    fn step(&mut self) -> bool {
        let mut device = self.device.lock().unwrap();
        loop {
            match self.from_browser.try_recv() {
                Ok(Some(bytes)) => device.send(&bytes),
                Ok(None) | Err(TryRecvError::Disconnected) => {
                    device.close();
                    break;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        let to_browser = device.take_received();
        if !to_browser.is_empty() && self.browser.write_all(&to_browser).is_err() {
            device.close();
        }
        if device.is_finished() {
            return false;
        }
        true
    }
}

impl Drop for Bridge {
    /// Closes the browser's connection, which also ends its reading thread.
    fn drop(&mut self) {
        let _ = self.browser.shutdown(Shutdown::Both);
    }
}
