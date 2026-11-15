//! Temperature sensing end to end: what the testbench's sensors read, as the
//! firmware reports it over the API.

use freefall_sim_kernel::{Config, Duration};
use serde_json::{Value, json};

use super::{assert_near, join_access_point, json_f32, post_config, setup_sim};

#[freefall_test::test]
fn sensor_readings_reach_the_firmware_and_unplugged_ones_read_null() {
    let (mut sim, mut tb) = setup_sim(Config::default(), None);
    tb.set_board_temp_c(30.0);
    tb.set_thermocouple_c(Some(150.0));
    tb.set_probe_c(0, Some(60.0));
    tb.set_probe_c(3, Some(95.0));
    let (_client, http) = join_access_point(&mut sim);
    sim.run_for(Duration::from_secs(5));

    let status = http.get(&mut sim, "/api/status").json();
    assert_near(
        json_f32(&status["thermocouple_temp_c"]),
        150.0,
        0.3,
        "thermocouple",
    );
    assert_near(
        json_f32(&status["current_temp_c"]),
        150.0,
        0.3,
        "pit temperature",
    );
    assert_near(json_f32(&status["probe_temp_c"][0]), 60.0, 0.2, "probe 1");
    assert_near(json_f32(&status["probe_temp_c"][3]), 95.0, 0.2, "probe 4");
    assert!(
        status["probe_temp_c"][1].is_null(),
        "empty probe jack: {status}"
    );
    assert!(
        status["probe_temp_c"][2].is_null(),
        "empty probe jack: {status}"
    );

    tb.set_thermocouple_c(None);
    tb.set_probe_c(0, None);
    sim.run_for(Duration::from_secs(5));
    let status = http.get(&mut sim, "/api/status").json();
    assert!(
        status["thermocouple_temp_c"].is_null(),
        "unplugged thermocouple: {status}"
    );
    assert!(status["current_temp_c"].is_null(), "{status}");
    assert!(
        status["probe_temp_c"][0].is_null(),
        "unplugged probe: {status}"
    );
    assert_near(json_f32(&status["probe_temp_c"][3]), 95.0, 0.2, "probe 4");
}

#[freefall_test::test]
fn probe_readings_are_accurate_across_the_cooking_range() {
    let (mut sim, mut tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    for temps in [[0.0, 25.0, 50.0, 75.0], [100.0, 125.0, 150.0, 200.0]] {
        for (probe, temp) in temps.iter().enumerate() {
            tb.set_probe_c(probe, Some(*temp));
        }
        sim.run_for(Duration::from_secs(5));
        let status = http.get(&mut sim, "/api/status").json();
        for (probe, temp) in temps.iter().enumerate() {
            assert_near(
                json_f32(&status["probe_temp_c"][probe]),
                *temp,
                0.5,
                &format!("probe {probe}"),
            );
        }
    }
}

/// The thermocouple measures against the board's temperature (its cold
/// junction), which the firmware reads off the board's NTC and adds back.
#[freefall_test::test]
fn the_board_temperature_is_compensated_for() {
    let (mut sim, mut tb) = setup_sim(Config::default(), None);
    tb.set_thermocouple_c(Some(150.0));
    let (_client, http) = join_access_point(&mut sim);
    for board_c in [15.0, 30.0, 50.0] {
        tb.set_board_temp_c(board_c);
        sim.run_for(Duration::from_secs(5));
        let status = http.get(&mut sim, "/api/status").json();
        assert_near(
            json_f32(&status["thermocouple_temp_c"]),
            150.0,
            0.5,
            &format!("thermocouple with the board at {board_c} C"),
        );
    }
}

#[freefall_test::test]
fn a_calibration_change_takes_effect_without_a_reboot() {
    let (mut sim, mut tb) = setup_sim(Config::default(), None);
    tb.set_thermocouple_c(Some(150.0));
    tb.set_probe_c(0, Some(60.0));
    let (_client, http) = join_access_point(&mut sim);
    sim.run_for(Duration::from_secs(5));

    // Drop the thermocouple correction curve, and move probe 1's thermistor
    // reference resistance.
    let mut config = http.get(&mut sim, "/api/config").json();
    config["thermocouple_cal"]["cal_curve"] = json!([]);
    let r0 = json_f32(&config["probe_cal"][0]["r0_ohm"]);
    config["probe_cal"][0]["r0_ohm"] = Value::from(r0 * 1.5);
    post_config(&mut sim, &http, &config);
    sim.run_for(Duration::from_secs(4));

    let status = http.get(&mut sim, "/api/status").json();
    // With no correction, the reading is the raw one the testbench's curve
    // corrects to 150 C.
    let raw_c = tb.thermocouple_correction().uncorrect(150.0);
    assert_near(
        json_f32(&status["thermocouple_temp_c"]),
        raw_c,
        0.3,
        "uncorrected thermocouple",
    );
    // A bigger r0 for the same resistance reads hotter.
    let probe = json_f32(&status["probe_temp_c"][0]);
    assert!(
        probe > 65.0,
        "probe 1 reads {probe} C after recalibrating, was 60 C"
    );
}
