//! Temperature control end to end, driven over the API: which sensors the
//! pit temperature comes from, and the fan following it.

use freefall_sim_kernel::{Config, Duration};
use serde_json::json;

use super::{assert_near, join_access_point, json_f32, post_config, post_control, setup_sim};
use crate::device_config::{DeviceConfig, FeedbackCombine, FeedbackSourceConfig};

fn with_feedback(thermocouple: bool, probe: [bool; 4], combine: FeedbackCombine) -> DeviceConfig {
    DeviceConfig {
        feedback_source: FeedbackSourceConfig::new(thermocouple, probe, combine).unwrap(),
        ..DeviceConfig::default()
    }
}

#[freefall_test::test]
fn probe_feedback_drives_the_pit_temperature() {
    let config = with_feedback(false, [true, false, false, false], FeedbackCombine::Average);
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&config));
    tb.set_thermocouple_c(Some(25.0));
    tb.set_probe_c(0, Some(100.0));
    let (_client, http) = join_access_point(&mut sim);
    sim.run_for(Duration::from_secs(5));
    let status = http.get(&mut sim, "/api/status").json();
    assert_near(
        json_f32(&status["current_temp_c"]),
        100.0,
        0.2,
        "pit temperature",
    );

    // The probe is above the setpoint, though the thermocouple is cold.
    post_control(
        &mut sim,
        &http,
        json!({ "power_on": true, "set_temp_c": 90.0 }),
    );
    sim.run_for(Duration::from_secs(5));
    assert_eq!(
        tb.fan_duty(),
        0.0,
        "fan followed the thermocouple, not the probe"
    );

    tb.set_probe_c(0, Some(40.0));
    sim.run_for(Duration::from_secs(5));
    assert_eq!(tb.fan_duty(), 1.0);
}

#[freefall_test::test]
fn feedback_sources_are_combined_as_configured() {
    let config = with_feedback(true, [true, true, false, false], FeedbackCombine::Median);
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&config));
    tb.set_thermocouple_c(Some(100.0));
    tb.set_probe_c(0, Some(60.0));
    tb.set_probe_c(1, Some(80.0));
    // Not selected: left out.
    tb.set_probe_c(2, Some(150.0));
    let (_client, http) = join_access_point(&mut sim);
    sim.run_for(Duration::from_secs(5));
    let status = http.get(&mut sim, "/api/status").json();
    assert_near(
        json_f32(&status["current_temp_c"]),
        80.0,
        0.3,
        "median of 100, 60, 80",
    );

    // Changed over the API, it applies at once.
    let mut api_config = http.get(&mut sim, "/api/config").json();
    api_config["feedback_combine"] = json!("midrange");
    post_config(&mut sim, &http, &api_config);
    sim.run_for(Duration::from_secs(4));
    let status = http.get(&mut sim, "/api/status").json();
    assert_near(
        json_f32(&status["current_temp_c"]),
        80.0,
        0.3,
        "midrange of 60 and 100",
    );

    api_config["feedback_combine"] = json!("average");
    api_config["feedback_probe"] = json!([false, true, false, false]);
    post_config(&mut sim, &http, &api_config);
    sim.run_for(Duration::from_secs(4));
    let status = http.get(&mut sim, "/api/status").json();
    assert_near(
        json_f32(&status["current_temp_c"]),
        90.0,
        0.3,
        "average of 100 and 80",
    );
}

#[freefall_test::test]
fn fan_follows_the_setpoint_set_over_the_api() {
    let (mut sim, mut tb) = setup_sim(Config::default(), None);
    tb.set_thermocouple_c(Some(100.0));
    let (_client, http) = join_access_point(&mut sim);

    post_control(
        &mut sim,
        &http,
        json!({ "power_on": true, "set_temp_c": 150.0 }),
    );
    sim.run_for(Duration::from_secs(5));
    assert_eq!(tb.fan_duty(), 1.0, "50 C below the setpoint");

    post_control(&mut sim, &http, json!({ "set_temp_c": 60.0 }));
    sim.run_for(Duration::from_secs(5));
    assert_eq!(tb.fan_duty(), 0.0, "40 C above the setpoint");

    // Clearing the setpoint stops the fan while staying on.
    post_control(&mut sim, &http, json!({ "set_temp_c": 150.0 }));
    sim.run_for(Duration::from_secs(5));
    assert_eq!(tb.fan_duty(), 1.0);
    post_control(&mut sim, &http, json!({ "set_temp_c": null }));
    sim.run_for(Duration::from_secs(5));
    assert_eq!(tb.fan_duty(), 0.0, "fan ran with the setpoint cleared");
    assert_eq!(http.get(&mut sim, "/api/status").json()["power_on"], true);
}
