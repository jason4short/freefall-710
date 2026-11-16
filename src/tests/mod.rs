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
use freefall_tb::http::HttpClient;
use freefall_tb::wifi::{WifiClient, WifiNetwork};

use crate::device_config::{DEVICE_CONFIG, DeviceConfig, WifiConfig};
use crate::device_state::{DEVICE_STATE_CHANGE, DeviceState};
use crate::nvs::NAMESPACE;
use crate::shared_flash::FlashNvs;

/// The testbench for the controller this firmware is built for.
#[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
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
mod api;
mod api_validation;
mod boot;
mod control;
mod device_config;
#[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
mod gravity_800;
#[cfg(model = "gravity_xt")]
mod gravity_xt;
mod history;
mod network;
mod ota;
mod safety;
mod sensors;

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

/// Joins a client to the firmware's own access point (its network until
/// configured otherwise) and waits for an address from its DHCP server.
/// Keep the `WifiClient` for as long as the `HttpClient` is used.
pub(crate) fn join_access_point(sim: &mut Sim) -> (WifiClient, HttpClient) {
    let wifi = WifiConfig::default();
    let client = WifiClient::new(sim, wifi.ssid.as_str(), wifi.password.as_str());
    assert!(
        sim.run_until(Duration::from_secs(30), || client.http().is_some()),
        "client never got an address from the access point"
    );
    let http = client.http().unwrap();
    (client, http)
}

/// Waits up to `within` for the firmware to join `network` and get an
/// address from its router, and returns a client on that network.
#[track_caller]
pub(crate) fn wait_for_join(
    sim: &mut Sim,
    network: &std::sync::Mutex<WifiNetwork>,
    within: Duration,
) -> HttpClient {
    assert!(
        sim.run_until(within, || {
            network.lock().unwrap().device_address().is_some()
        }),
        "firmware never joined the network"
    );
    network.lock().unwrap().http().unwrap()
}

/// The firmware's current view of the grill.
pub(crate) fn device_state() -> DeviceState {
    DEVICE_STATE_CHANGE
        .try_get()
        .expect("no device state published yet")
}

/// The configuration the firmware is running with.
pub(crate) fn device_config() -> DeviceConfig {
    DEVICE_CONFIG
        .try_get()
        .expect("configuration not loaded yet")
}

/// A number in a JSON response, as `f32`.
#[track_caller]
pub(crate) fn json_f32(value: &serde_json::Value) -> f32 {
    value
        .as_f64()
        .unwrap_or_else(|| panic!("{value} is not a number")) as f32
}

/// Asserts `actual` is within `tolerance` of `expected`.
#[track_caller]
pub(crate) fn assert_near(actual: f32, expected: f32, tolerance: f32, what: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{what}: {actual}, expected {expected} +/- {tolerance}"
    );
}

/// Posts a control request that must be accepted, and lets the firmware act
/// on it.
pub(crate) fn post_control(sim: &mut Sim, http: &HttpClient, request: serde_json::Value) {
    let response = http.post_json(sim, "/api/control", &request);
    assert_eq!(
        response.status,
        200,
        "{request} refused: {}",
        response.text()
    );
    sim.run_for(Duration::from_millis(500));
}

/// Posts a configuration that must be accepted, and lets the firmware apply
/// it.
pub(crate) fn post_config(sim: &mut Sim, http: &HttpClient, config: &serde_json::Value) {
    let response = http.post_json(sim, "/api/config", config);
    assert_eq!(
        response.status,
        200,
        "configuration refused: {}",
        response.text()
    );
    sim.run_for(Duration::from_secs(1));
}

/// Taps `button`: held well short of the 3 s hold time, then released.
pub(crate) fn press_btn(sim: &mut Sim, tb: &mut tb::TestBench, button: tb::Button) {
    tb.set_button(button);
    sim.run_for(Duration::from_millis(300));
    tb.set_button(tb::Button::None);
    sim.run_for(Duration::from_millis(500));
}

/// Holds `button`: held for the full 3 s hold time, then released.
#[cfg_attr(
    model = "gravity_xt",
    expect(dead_code, reason = "no XT system test holds a button yet")
)]
pub(crate) fn hold_btn(sim: &mut Sim, tb: &mut tb::TestBench, button: tb::Button) {
    tb.set_button(button);
    sim.run_for(Duration::from_millis(3500));
    tb.set_button(tb::Button::None);
    sim.run_for(Duration::from_millis(3500));
}

/// Stores `config` in the NVS partition of `flash`, with the firmware's own
/// save code, for the firmware to load when it boots.
pub(crate) fn write_device_config(flash: &tb::Flash, config: &DeviceConfig) {
    modify_nvs(flash, |nvs| config.save_config(nvs));
}

/// The configuration stored in the NVS partition of `flash`, read with the
/// firmware's own load code, or `None` if none is stored. Can be called at
/// any time, running or not; it reads a copy and leaves `flash` unchanged.
pub(crate) fn read_device_config(flash: &tb::Flash) -> Option<DeviceConfig> {
    let (mut nvs, _, _) = open_nvs(flash.image());
    if nvs.namespaces().any(|ns| *ns == *NAMESPACE) {
        Some(DeviceConfig::load_config(&mut nvs).0)
    } else {
        None
    }
}

/// Runs `f` on the NVS partition of `flash` and writes the result back, as
/// if some earlier firmware had written it. Call before the first run: the
/// firmware reads its NVS pages only at boot.
pub(crate) fn modify_nvs<R>(flash: &tb::Flash, f: impl FnOnce(&mut FlashNvs<'static>) -> R) -> R {
    let (mut nvs, offset, size) = open_nvs(flash.image());
    let result = f(&mut nvs);
    let image = esp_storage::sim::into_image(nvs.into_inner());
    flash.write(offset, &image[offset..][..size]);
    result
}

/// Every (namespace, key) stored in the NVS partition of `flash`.
pub(crate) fn nvs_keys(flash: &tb::Flash) -> Vec<(String, String)> {
    let (mut nvs, _, _) = open_nvs(flash.image());
    nvs_entries(&mut nvs)
}

/// Every (namespace, key) stored in `nvs`.
pub(crate) fn nvs_entries(nvs: &mut FlashNvs<'static>) -> Vec<(String, String)> {
    nvs.keys()
        .map(|entry| entry.expect("unreadable NVS entry"))
        .map(|(ns, key)| (ns.as_str().to_string(), key.as_str().to_string()))
        .collect()
}

/// A blank NVS partition, on a flash with this model's partition table, for
/// tests of the NVS code alone.
/// Can be called any number of times, but not in a test that also builds a
/// testbench: the process's one `Flash` model makes the blank image.
pub(crate) fn blank_nvs() -> FlashNvs<'static> {
    static BLANK_IMAGE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let image = BLANK_IMAGE.get_or_init(|| {
        let flash = tb::Flash::new(tb::FLASH_SIZE);
        flash.write_partition_table(PARTITION_CSV_PATH);
        flash.image()
    });
    open_nvs(image.clone()).0
}

/// `nvs` closed and opened again, as across a reboot: everything it reads
/// afterwards comes from what is on the flash.
pub(crate) fn reopen_nvs(nvs: FlashNvs<'static>) -> FlashNvs<'static> {
    open_nvs(esp_storage::sim::into_image(nvs.into_inner())).0
}

/// Opens the NVS partition of a flash `image`, found through the partition
/// table as the firmware finds it. Also returns the partition's offset and
/// size.
fn open_nvs(image: Vec<u8>) -> (FlashNvs<'static>, usize, usize) {
    let mut storage = esp_storage::sim::detached(image);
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

/// The timer queue is chosen by a dependency feature, so the host build only
/// behaves like the device (which wakers a timer accepts, how many it holds)
/// if its manifest selects the same one.
#[freefall_test::test]
fn host_build_uses_the_same_timer_queue_as_the_device() {
    fn timer_queue(manifest: &str) -> Option<&str> {
        manifest
            .lines()
            .find(|line| line.starts_with("embassy-time-queue-utils"))
    }
    let device = timer_queue(include_str!("../../Cargo.toml"));
    assert!(device.is_some(), "Cargo.toml selects no timer queue");
    assert_eq!(
        device,
        timer_queue(include_str!("../../sim/Cargo.toml")),
        "the embassy-time-queue-utils line differs between Cargo.toml and sim/Cargo.toml"
    );
}
