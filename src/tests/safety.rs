//! Failure containment: whatever goes wrong inside the firmware, the blower
//! must not be left running with nothing regulating it.

use std::panic::{AssertUnwindSafe, catch_unwind};

use freefall_sim_kernel::{Config, Duration};
use serde_json::json;

use super::{device_state, join_access_point, json_f32, post_control, setup_sim};
use crate::device_config::{DeviceConfig, FeedbackCombine, FeedbackSourceConfig, PIDConfig};

/// The text of a panic's payload.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "(no message)".into())
}

/// A panic anywhere halts the firmware. The fan was running flat out when it
/// happened, and must not stay that way.
#[freefall_test::test]
fn a_panic_mid_cook_stops_the_fan_and_resets() {
    let (mut sim, tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    post_control(
        &mut sim,
        &http,
        json!({ "power_on": true, "set_temp_c": 135.0 }),
    );
    sim.run_for(Duration::from_secs(3));
    assert_eq!(tb.fan_duty(), 1.0, "cold pit, the fan should be flat out");

    // Stands in for any task panicking: it runs on the firmware's executor,
    // so the panic unwinds out of it just the same.
    sim.register_task(async { panic!("injected fault") });
    let payload = catch_unwind(AssertUnwindSafe(|| sim.run_for(Duration::from_secs(1))))
        .expect_err("the injected panic never happened");
    let message = panic_message(payload.as_ref());
    assert!(message.contains("injected fault"), "{message}");

    // What the device's panic handler does with it (see bin/main.rs).
    let reset = catch_unwind(|| crate::on_panic(&message)).expect_err("on_panic returned");
    assert!(
        reset.is::<esp_hal::sim::SoftwareReset>(),
        "the panic handler did not reset the chip"
    );
    assert_eq!(tb.fan_duty(), 0.0, "the fan kept running after the panic");
    let log = esp_println::sim::lines().join("\n");
    assert!(
        log.contains("Panic: ") && log.contains("injected fault"),
        "panic not logged:\n{log}"
    );
}

/// With feedback taken from a probe only and no probe plugged in, there is
/// no pit temperature. Asking for a cook then must leave the fan off, not
/// take the firmware down.
#[freefall_test::test]
fn a_cook_with_no_feedback_reading_leaves_the_fan_off() {
    let config = DeviceConfig {
        feedback_source: FeedbackSourceConfig::new(
            false,
            [true, false, false, false],
            FeedbackCombine::Average,
        )
        .unwrap(),
        ..DeviceConfig::default()
    };
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&config));
    let (_client, http) = join_access_point(&mut sim);
    // Long enough for every sensor to have reported.
    sim.run_for(Duration::from_secs(5));
    let state = device_state();
    assert!(
        state.thermocouple_temp.is_some(),
        "no thermocouple reading yet"
    );
    assert_eq!(state.current_temp, None, "no probe is plugged in");

    post_control(
        &mut sim,
        &http,
        json!({ "power_on": true, "set_temp_c": 135.0 }),
    );
    sim.run_for(Duration::from_secs(10));
    assert_eq!(tb.fan_duty(), 0.0, "nothing to regulate against");
    assert!(device_state().power_on);

    // And it picks up once a reading appears.
    tb.set_probe_c(0, Some(25.0));
    sim.run_for(Duration::from_secs(10));
    assert_eq!(tb.fan_duty(), 1.0);
}

#[freefall_test::test]
fn losing_the_thermocouple_mid_cook_stops_the_fan() {
    let (mut sim, mut tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    post_control(
        &mut sim,
        &http,
        json!({ "power_on": true, "set_temp_c": 135.0 }),
    );
    sim.run_for(Duration::from_secs(3));
    assert_eq!(tb.fan_duty(), 1.0);

    tb.set_thermocouple_c(None);
    sim.run_for(Duration::from_secs(3));
    assert_eq!(tb.fan_duty(), 0.0, "fan ran with no thermocouple reading");
    let status = http.get(&mut sim, "/api/status").json();
    assert!(status["current_temp_c"].is_null(), "{status}");
    assert_eq!(status["power_on"], true, "the cook should survive it");

    tb.set_thermocouple_c(Some(25.0));
    sim.run_for(Duration::from_secs(5));
    assert_eq!(
        tb.fan_duty(),
        1.0,
        "fan did not resume with the reading back"
    );
}

/// A configuration that would crash the control loop (the integrator is
/// clamped to +/- the limit) must not be able to once it is in flash.
#[freefall_test::test]
fn an_unusable_stored_pid_config_is_replaced_by_the_default() {
    let config = DeviceConfig {
        pid_config: PIDConfig {
            integral_limit: -1.0,
            gain_p: 8.0,
            ..DeviceConfig::default().pid_config
        },
        ..DeviceConfig::default()
    };
    let (mut sim, tb) = setup_sim(Config::default(), Some(&config));
    let (_client, http) = join_access_point(&mut sim);

    let stored = http.get(&mut sim, "/api/config").json();
    let defaults = DeviceConfig::default().pid_config;
    assert_eq!(json_f32(&stored["integral_limit"]), defaults.integral_limit);
    assert_eq!(json_f32(&stored["gain_p"]), defaults.gain_p);
    let log = esp_println::sim::lines().join("\n");
    assert!(
        log.contains("Stored PID configuration is unusable"),
        "{log}"
    );

    post_control(
        &mut sim,
        &http,
        json!({ "power_on": true, "set_temp_c": 135.0 }),
    );
    sim.run_for(Duration::from_secs(10));
    assert!(device_state().power_on);
    assert_eq!(tb.fan_duty(), 1.0);
}
