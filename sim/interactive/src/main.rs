//! Interactive mode: the firmware running in real time on the testbench,
//! with the controller's front panel, and the device's own web app, in a
//! browser.
//!
//! ```sh
//! cd sim
//! cargo run -p freefall_interactive                        # panel on :8800, web app on :8080
//! cargo run -p freefall_interactive -- --state grill.json --flash grill.bin   # keep everything between runs
//! cargo run -p freefall_interactive -- --help
//! ```
//!
//! The simulation thread owns the firmware and the testbench and is the only
//! one that touches them. It advances simulated time in step with the wall
//! clock (or a multiple of it). The page's server and the browser
//! connections to the web app run on threads of their own, and only exchange
//! plain data with it.
//!
//! What is particular to a controller (its display, buttons, switches,
//! sensors) is its front panel, in [`boards`]; the rest is the same for all.

mod boards;
mod bridge;
mod panel;
mod state;
mod web;
#[allow(
    dead_code,
    unused_imports,
    reason = "each board uses only the widget kinds its panel needs"
)]
mod widgets;
mod wifi;

use std::net::TcpListener;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use clap::Parser;
use freefall_sim_kernel::{BusyLoop, Config, Duration, Sim};
use serde_json::json;

use crate::bridge::Bridges;
use crate::state::{NetworkState, State};
use crate::web::{Input, LOG_LINES_KEPT, Page};
use crate::wifi::Wifi;

/// The partition table programmed onto the flash: the one for the model the
/// firmware is built for.
const PARTITION_CSV: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../partition_tables/",
    env!("MODEL"),
    ".csv"
);

/// Real time per step of the simulation loop.
const STEP: std::time::Duration = std::time::Duration::from_millis(20);

/// Runs the FreeFall firmware on the simulated controller board, in real
/// time.
#[derive(Parser)]
#[command()]
struct Args {
    /// Port for the front panel page
    #[arg(long, value_name = "PORT", default_value_t = 8800)]
    panel_port: u16,

    /// Port for the device's own web app
    #[arg(long, value_name = "PORT", default_value_t = 8080)]
    app_port: u16,

    /// Address both listen on
    #[arg(long, value_name = "ADDRESS", default_value = "127.0.0.1")]
    bind: String,

    /// Keep the simulator's state (WiFi networks, speed, log, and where the
    /// flash is kept) in FILE: loaded from it if it exists, and saved to it
    /// when the chip resets and when the simulator stops. The options below
    /// only set up a new state. [default: a temporary file]
    #[arg(long, value_name = "FILE")]
    state: Option<PathBuf>,

    /// Simulated seconds per real second
    #[arg(long, value_name = "FACTOR", default_value_t = 1.0, value_parser = parse_speed)]
    speed: f64,

    /// Keep the flash in FILE: loaded from it if it exists, and saved to it
    /// with the state. [default: a temporary file]
    #[arg(long, value_name = "FILE")]
    flash: Option<PathBuf>,

    /// Put a WiFi network in range of the device, with a router that hands
    /// out addresses. An empty password (`SSID:`) makes it an open network.
    /// Can be given more than once; more can be added from the page.
    #[arg(long = "network", value_name = "SSID:PASSWORD", value_parser = parse_network)]
    networks: Vec<(String, String)>,
}

fn parse_speed(value: &str) -> Result<f64, String> {
    let speed: f64 = value.parse().map_err(|e| format!("{e}"))?;
    if speed > 0.0 && speed.is_finite() {
        Ok(speed)
    } else {
        Err("must be above 0".into())
    }
}

fn parse_network(value: &str) -> Result<(String, String), String> {
    let (ssid, password) = value.split_once(':').ok_or("expected SSID:PASSWORD")?;
    if !password.is_empty() && !(8..=63).contains(&password.len()) {
        return Err(
            "the password must be empty, for an open network, or 8 to 63 characters".into(),
        );
    }
    Ok((ssid.into(), password.into()))
}

/// Keeps simulated time level with the wall clock, times a speed.
struct Pace {
    speed: f64,
    wall_origin: Instant,
    sim_origin: freefall_sim_kernel::Instant,
}

impl Pace {
    fn new(speed: f64, sim: &Sim) -> Self {
        Self { speed, wall_origin: Instant::now(), sim_origin: sim.now() }
    }

    /// How much simulated time is due now.
    fn due(&self, sim: &Sim) -> Duration {
        let elapsed = self.wall_origin.elapsed().as_secs_f64() * self.speed;
        let target = self.sim_origin + Duration::from_micros((elapsed * 1e6) as u64);
        target.checked_duration_since(sim.now()).unwrap_or_default()
    }
}

/// Why the simulation loop ended.
enum End {
    /// The firmware reset the chip.
    Reset,
    /// The user stopped the simulator.
    Stop,
    /// The firmware busy-looped.
    Halted(BusyLoop),
}

/// Adds a line of the simulator's own to the log, numbered after the last.
fn add_log_line(page: &Mutex<Page>, line: String) {
    let mut page = page.lock().unwrap();
    let next = page.log.back().map_or(0, |(n, _)| n + 1);
    page.log.push_back((next, line));
}

fn main() {
    let args = Args::parse();

    let mut sim = Sim::new(Config::default());
    let mut testbench = boards::testbench(&mut sim, PARTITION_CSV);
    sim.register_firmware(freefall_800_fw::run);
    let mut panel = boards::panel();

    // The state saved by the last run, or a new one from the arguments.
    let state_path = args
        .state
        .clone()
        .unwrap_or_else(|| temporary_path(".json"));
    let state = match &args.state {
        Some(path) if path.exists() => State::load(path),
        _ => State {
            flash_path: args
                .flash
                .clone()
                .unwrap_or_else(|| temporary_path("_flash.bin")),
            speed: args.speed,
            networks: args
                .networks
                .iter()
                .map(|(ssid, password)| NetworkState {
                    ssid: ssid.clone(),
                    password: password.clone(),
                    in_range: true,
                    signal_strength: esp_radio::sim::DEFAULT_SIGNAL_STRENGTH,
                })
                .collect(),
            log: Vec::new(),
        },
    };
    state.load_flash(&testbench.flash);
    let mut wifi = Wifi::new();
    wifi.add_networks(&mut sim, &state.networks);

    // Since we only maintain the last LOG_LINES_KEPT but indexing cannot change, find the
    // last log line number index to find our starting offset.
    let log_base = state.log.last().map_or(0, |(n, _)| n + 1);

    // Set up the UI page shared state object
    let page = Arc::new(Mutex::new(Page {
        panel: panel.describe(),
        log: state.log.into(),
        ..Page::default()
    }));

    // Stopping the simulator (Ctrl-C) saves the state first.
    let (stop_sender, stop) = mpsc::channel();
    ctrlc::set_handler(move || {
        let _ = stop_sender.send(());
    })
    .expect("can't handle Ctrl-C");

    // Start the UI page server. This runs in it's own thread from the simulation loop.
    let page_server = tiny_http::Server::http((args.bind.as_str(), args.panel_port))
        .unwrap_or_else(|e| panic!("can't listen on port {}: {e}", args.panel_port));
    {
        let page = page.clone();
        std::thread::spawn(move || web::serve(page_server, page));
    }
    let app_listener = TcpListener::bind((args.bind.as_str(), args.app_port))
        .unwrap_or_else(|e| panic!("can't listen on port {}: {e}", args.app_port));
    let mut bridges = Bridges::listen(app_listener);
    println!(
        "{} front panel:  http://{}:{}/",
        panel.title, args.bind, args.panel_port
    );
    println!(
        "Device web app:      http://{}:{}/",
        args.bind, args.app_port
    );

    let mut pace = Pace::new(state.speed, &sim);
    let mut log_seen = 0;
    let end = loop {
        // What the user did.
        let inputs: Vec<Input> = page.lock().unwrap().inputs.drain(..).collect();
        for input in inputs {
            let result = match input {
                Input::Widget { id, input } => panel.input(&mut testbench, &id, &input),
                Input::Speed(speed) => {
                    pace = Pace::new(speed, &sim);
                    Ok(())
                }
                Input::Wifi(input) => wifi.input(&mut sim, &input),
            };
            if let Err(error) = result {
                eprintln!("ignored input: {error}");
            }
        }

        wifi.step(&mut sim);
        bridges.step(&mut sim, wifi.route());

        // Let the firmware run up to where the wall clock says it should be.
        // A panic in the firmware is handled as on the device: its panic
        // handler logs it and resets the chip. A busy loop is a bug in the
        // firmware the device would not recover from either: the simulation
        // halts.
        let due = pace.due(&sim);
        let end = match catch_unwind(AssertUnwindSafe(|| sim.run_for_or_reset(due))) {
            Ok(Ok(false)) => None,
            Ok(Ok(true)) => Some(End::Reset),
            Ok(Err(busy_loop)) => Some(End::Halted(busy_loop)),
            Err(payload) => {
                let message = payload
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| "(no message)".into());
                let _ = catch_unwind(|| freefall_800_fw::on_panic(&message));
                // Don't spin if it panics again straight after restarting.
                std::thread::sleep(std::time::Duration::from_secs(1));
                Some(End::Reset)
            }
        };

        // Report back.
        let new_lines = esp_println::sim::lines_from(log_seen);
        let view = json!({
            "time_s": sim.now().as_millis() as f64 / 1000.0,
            "speed": pace.speed,
            "panel": panel.state(&testbench),
            "wifi": wifi.status(),
            "app": { "port": args.app_port, "reachable": wifi.route().is_some() },
        });
        {
            let mut page = page.lock().unwrap();
            page.view = view;
            for (id, data) in panel.data() {
                if page
                    .data
                    .get(id)
                    .is_none_or(|old| old.version != data.version)
                {
                    page.data.insert(id.into(), data);
                }
            }
            for line in new_lines {
                page.log.push_back((log_base + log_seen, line));
                log_seen += 1;
            }
            while page.log.len() > LOG_LINES_KEPT {
                page.log.pop_front();
            }
        }

        if let Some(end) = end.or_else(|| stop.try_recv().is_ok().then_some(End::Stop)) {
            break end;
        }
        std::thread::sleep(STEP);
    };

    // Dropping bridges closes the simulation port forwarder
    drop(bridges);

    // A halted simulation stays on the page, as it was, until it is stopped.
    if let End::Halted(busy_loop) = &end {
        println!("Halted: {busy_loop}");
        println!("Ctrl-C saves the state and stops.");
        add_log_line(&page, format!("──── halted: {busy_loop} ────"));
        {
            let mut page = page.lock().unwrap();
            page.view["halted"] = json!(busy_loop.to_string());
            page.view["app"]["reachable"] = json!(false);
        }
        let _ = stop.recv();
    }

    // About to reset the simulation thread, put a marker in the log
    if let End::Reset = end {
        add_log_line(
            &page,
            "──── the firmware reset the chip; restarting ────".into(),
        );
    }

    // Dump interactive simulator state to a file so it can be restored later
    let state = State {
        flash_path: state.flash_path,
        speed: pace.speed,
        networks: wifi.networks(),
        log: page.lock().unwrap().log.iter().cloned().collect(),
    };
    state.save(&state_path, &testbench.flash);
    if let End::Reset = end {
        println!("The firmware reset the chip; restarting");
        restart(&state_path);
    }
}

/// Starts the program over with the same arguments, loading the state saved
/// in `state_path`.
pub fn restart(state_path: &Path) -> ! {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if !args
        .iter()
        .any(|arg| arg == "--state" || arg.starts_with("--state="))
    {
        args.extend(["--state".into(), state_path.display().to_string()]);
    }
    let mut command = std::process::Command::new(std::env::current_exe().expect("own executable"));
    command.args(args);
    // Sockets are closed on exec, so the new process can listen on the same
    // ports.
    use std::os::unix::process::CommandExt;
    let error = command.exec();
    panic!("couldn't restart: {error}");
}

/// Create a temporary path from the first call timestamp and PID
pub fn temporary_path(suffix: &str) -> PathBuf {
    static RUN: OnceLock<String> = OnceLock::new();
    let run = RUN.get_or_init(|| {
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        format!("{}_{started}", std::process::id())
    });
    std::env::temp_dir().join(format!("freefall_interactive_{run}{suffix}"))
}
