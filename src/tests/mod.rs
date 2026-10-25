//! System tests: the whole firmware running on the testbench for the
//! controller board it was built for (`sim/tb`), driven by the simulation
//! kernel (`sim/kernel`).
//!
//! Run from `sim/`; see `sim/README.md`.

use freefall_sim_kernel::{Config, Sim};

/// The testbench for the controller this firmware is built for.
#[cfg(any(model = "gravity_800", model = "gravity_1150"))]
pub(crate) use freefall_tb::gravity_800 as tb;

/// Partition table CSV
#[cfg(any(model = "gravity_800", model = "gravity_1150"))]
pub(crate) static PARTITION_CSV_PATH: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../partitions.csv");

mod boot;

/// Sets up a simulation of the firmware on the board it was built for
pub(crate) fn setup_sim(config: Config) -> (Sim, tb::TestBench) {
    let mut sim = Sim::new(config);
    let board = tb::TestBench::new(&mut sim, PARTITION_CSV_PATH);
    sim.register_firmware(crate::run);
    (sim, board)
}
