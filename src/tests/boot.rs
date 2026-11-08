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
