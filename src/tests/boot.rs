use freefall_sim_kernel::{Config, Duration};

use super::setup_sim;

#[freefall_test::test]
fn boots_and_keeps_running() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    sim.run_for(Duration::from_secs(5));

    let log = esp_println::sim::lines().join("\n");
    assert!(
        log.contains("firmware initialized!"),
        "boot did not complete:\n{log}"
    );
}

#[freefall_test::test]
fn boot_logs_the_model_and_version() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    sim.run_for(Duration::from_secs(2));
    let log = esp_println::sim::lines().join("\n");
    for line in [
        format!("{} firmware initialized!", env!("HW_MODEL_NAME")),
        format!("HW Model: {}", env!("MODEL")),
        format!("Version: {}", env!("CARGO_PKG_VERSION")),
    ] {
        assert!(log.contains(&line), "no {line:?} in the log:\n{log}");
    }
}
