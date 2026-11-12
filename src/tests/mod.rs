//! System tests: the whole firmware running on the testbench for the
//! controller board it was built for (`sim/tb`), driven by the simulation
//! kernel (`sim/kernel`).
//!
//! Run from `sim/`; see `sim/README.md`.

use esp_bootloader_esp_idf::partitions::{
    self, DataPartitionSubType, PARTITION_TABLE_MAX_LEN, PartitionType,
};
use esp_nvs::Nvs;
use freefall_sim_kernel::{Config, Duration, Sim};

use crate::device_config::DeviceConfig;
use crate::nvs::NAMESPACE;
use crate::shared_flash::FlashNvs;

/// The testbench for the controller this firmware is built for.
#[cfg(any(model = "gravity_800", model = "gravity_1150"))]
pub(crate) use freefall_tb::gravity_800 as tb;
#[cfg(model = "gravity_xt")]
pub(crate) use freefall_tb::gravity_xt as tb;

/// Partition table CSV
pub(crate) static PARTITION_CSV_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../partition_tables/",
    env!("MODEL"),
    ".csv"
);

/// Test Definition Modules
mod boot;
mod device_config;
#[cfg(any(model = "gravity_800", model = "gravity_1150"))]
mod gravity_800;
#[cfg(model = "gravity_xt")]
mod gravity_xt;
mod network;

/// Sets up a simulation of the firmware on the testbench it was built for.
pub(crate) fn setup_sim(config: Config, dev_config: Option<&DeviceConfig>) -> (Sim, tb::TestBench) {
    let mut sim = Sim::new(config);
    let mut tb = tb::TestBench::new(&mut sim, PARTITION_CSV_PATH);
    let default_config = DeviceConfig::default();
    tb.set_thermocouple_correction(thermocouple_correction(
        dev_config.unwrap_or(&default_config),
    ));
    if let Some(dev_config) = dev_config {
        write_device_config(&tb.flash, dev_config);
    }
    sim.register_firmware(crate::run);
    (sim, tb)
}

/// The firmware's thermocouple calibration curve in `config`, as the
/// testbench's correction curve.
pub(crate) fn thermocouple_correction(config: &DeviceConfig) -> tb::CorrectionCurve {
    tb::CorrectionCurve::new(
        config
            .thermocouple_cal
            .cal_curve
            .iter()
            .map(|p| tb::CurvePoint { temp_c: p.temp_c, offset_c: p.offset_c })
            .collect(),
    )
}

/// Test helper methods

/// Taps `button`: held well short of the 3 s hold time, then released.
pub(crate) fn press_btn(sim: &mut Sim, tb: &mut tb::TestBench, button: tb::Button) {
    tb.set_button(button);
    sim.run_for(Duration::from_millis(300));
    tb.set_button(tb::Button::None);
    sim.run_for(Duration::from_millis(500));
}

/// Holds `button`: held for the full 3 s hold time, then released.
pub(crate) fn hold_btn(sim: &mut Sim, tb: &mut tb::TestBench, button: tb::Button) {
    tb.set_button(button);
    sim.run_for(Duration::from_millis(3500));
    tb.set_button(tb::Button::None);
    sim.run_for(Duration::from_millis(3500));
}

/// Stores `config` in the NVS partition of `flash`, with the firmware's own
/// save code, for the firmware to load when it boots.
pub(crate) fn write_device_config(flash: &tb::Flash, config: &DeviceConfig) {
    let (mut nvs, offset, size) = open_nvs(flash);
    config.save_config(&mut nvs);
    let image = esp_storage::sim::into_image(nvs.into_inner());
    flash.write(offset, &image[offset..][..size]);
}

/// The configuration stored in the NVS partition of `flash`, read with the
/// firmware's own load code, or `None` if none is stored. Can be called at
/// any time, running or not; it reads a copy and leaves `flash` unchanged.
pub(crate) fn read_device_config(flash: &tb::Flash) -> Option<DeviceConfig> {
    let (mut nvs, _, _) = open_nvs(flash);
    if nvs.namespaces().any(|ns| *ns == *NAMESPACE) {
        Some(DeviceConfig::load_config(&mut nvs).0)
    } else {
        None
    }
}

/// Opens the NVS partition of a copy of `flash`'s contents, found through the
/// partition table as the firmware finds it. Also returns the partition's
/// offset and size.
fn open_nvs(flash: &tb::Flash) -> (FlashNvs<'static>, usize, usize) {
    let mut storage = esp_storage::sim::detached(flash.image());
    let mut table = [0; PARTITION_TABLE_MAX_LEN];
    let (offset, size) = {
        let partitions = partitions::read_partition_table(&mut storage, &mut table)
            .expect("no partition table on the flash");
        let nvs = partitions
            .iter()
            .find(|entry| {
                matches!(
                    entry.partition_type(),
                    PartitionType::Data(DataPartitionSubType::Nvs)
                )
            })
            .expect("no NVS partition in the partition table");
        (nvs.offset() as usize, nvs.len() as usize)
    };
    let nvs = Nvs::new(offset, size, storage).expect("cannot open the NVS partition");
    (nvs, offset, size)
}

#[cfg_attr(
    model = "gravity_xt",
    expect(
        dead_code,
        reason = "no XT test reads a temperature off the screen yet"
    )
)]
pub const fn degrees_c_to_f(c: f32) -> f32 {
    ((c * 9.0) / 5.0) + 32.0
}

pub const fn degrees_f_to_c(f: f32) -> f32 {
    ((f - 32.0) * 5.0) / 9.0
}
