//! Host stand-in for `esp-println`: firmware log output goes to stdout, stamped
//! with simulated time, and is kept so tests can assert on it.

pub use std::{print, println};

pub mod logger {
    use log::{LevelFilter, Log, Metadata, Record};

    struct SimLogger;

    impl Log for SimLogger {
        fn enabled(&self, _: &Metadata) -> bool {
            true
        }

        fn log(&self, record: &Record) {
            let micros = embassy_time::Instant::now().as_micros();
            let line = format!(
                "[{:>6}.{:06}] {:<5} {}",
                micros / 1_000_000,
                micros % 1_000_000,
                record.level(),
                record.args()
            );
            println!("{line}");
            crate::sim::LINES.lock().unwrap().push(line);
        }

        fn flush(&self) {}
    }

    /// Installs the logger. The level comes from `ESP_LOG`, as on the target,
    /// but read when the test runs instead of at build time.
    pub fn init_logger_from_env() {
        let level = std::env::var("ESP_LOG")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(LevelFilter::Info);
        if log::set_logger(&SimLogger).is_ok() {
            log::set_max_level(level);
        }
    }
}

/// Testbench access.
pub mod sim {
    use std::sync::Mutex;

    pub(crate) static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// Every line logged so far.
    pub fn lines() -> Vec<String> {
        LINES.lock().unwrap().clone()
    }

    /// Number of lines logged so far.
    pub fn line_count() -> usize {
        LINES.lock().unwrap().len()
    }

    /// The lines logged from number `start` (counting from 0) onwards.
    pub fn lines_from(start: usize) -> Vec<String> {
        LINES
            .lock()
            .unwrap()
            .get(start..)
            .unwrap_or_default()
            .to_vec()
    }
}
