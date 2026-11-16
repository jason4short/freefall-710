//! The simulator's state: everything that has to outlive the simulated chip.
//!
//! A simulation can't be rebooted in place (the firmware keeps its state in
//! statics). So when the firmware resets the chip, the simulator saves its
//! state and starts the whole program over, loading it again.

use std::path::{Path, PathBuf};

use freefall_tb::flash::Flash;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct State {
    /// File the flash image is kept in.
    pub flash_path: PathBuf,
    /// Simulated seconds per real second.
    pub speed: f64,
    /// WiFi networks the device can see, or could before they were taken out
    /// of range, in the order they were added.
    pub networks: Vec<NetworkState>,
    /// The firmware log, numbered, most recent last.
    pub log: Vec<(usize, String)>,
}

/// A WiFi network around the device.
#[derive(Serialize, Deserialize, Clone)]
pub struct NetworkState {
    pub ssid: String,
    pub password: String,
    pub in_range: bool,
    #[serde(default = "default_signal_strength")]
    pub signal_strength: i8,
}

fn default_signal_strength() -> i8 {
    esp_radio::sim::DEFAULT_SIGNAL_STRENGTH
}

impl State {
    /// The state saved in `path`.
    pub fn load(path: &Path) -> Self {
        let json = std::fs::read(path)
            .unwrap_or_else(|e| panic!("can't read the state from {}: {e}", path.display()));
        serde_json::from_slice(&json)
            .unwrap_or_else(|e| panic!("{} is not a saved state: {e}", path.display()))
    }

    /// Saves the state to `path`, and the flash to the state's flash file.
    pub fn save(&self, path: &Path, flash: &Flash) {
        let json = serde_json::to_vec_pretty(self).expect("state serializes");
        if let Err(e) = std::fs::write(path, json) {
            eprintln!("couldn't save the state to {}: {e}", path.display());
        }
        if let Err(e) = std::fs::write(&self.flash_path, flash.image()) {
            eprintln!(
                "couldn't save the flash to {}: {e}",
                self.flash_path.display()
            );
        }
    }

    /// Loads `flash` from the state's flash file, if there is one yet.
    pub fn load_flash(&self, flash: &Flash) {
        if !self.flash_path.exists() {
            return;
        }
        let path = &self.flash_path;
        let image =
            std::fs::read(path).unwrap_or_else(|e| panic!("can't read {}: {e}", path.display()));
        assert_eq!(
            image.len(),
            flash.size(),
            "{} is not a {} byte flash image",
            path.display(),
            flash.size()
        );
        flash.load(image);
    }
}
