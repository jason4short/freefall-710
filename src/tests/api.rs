//! The HTTP API: what each endpoint reports and does.

use freefall_sim_kernel::{Config, Duration};
use freefall_tb::http::Method;
use serde_json::json;

use super::{
    assert_near, device_config, device_state, join_access_point, json_f32, post_config,
    post_control, setup_sim,
};
use crate::device_config::{DeviceConfig, WifiConfig};

#[freefall_test::test]
fn status_reports_the_sensors_and_state() {
    let (mut sim, mut tb) = setup_sim(Config::default(), None);
    tb.set_thermocouple_c(Some(150.0));
    tb.set_probe_c(1, Some(70.0));
    let (_client, http) = join_access_point(&mut sim);
    sim.run_for(Duration::from_secs(5));

    let response = http.get(&mut sim, "/api/status");
    assert_eq!(response.status, 200);
    assert!(
        response
            .header("content-type")
            .unwrap()
            .starts_with("application/json"),
        "{:?}",
        response.headers
    );
    let status = response.json();
    assert_near(
        json_f32(&status["thermocouple_temp_c"]),
        150.0,
        0.3,
        "thermocouple",
    );
    assert_near(json_f32(&status["current_temp_c"]), 150.0, 0.3, "pit");
    assert_near(json_f32(&status["probe_temp_c"][1]), 70.0, 0.2, "probe 2");
    assert!(status["probe_temp_c"][0].is_null(), "{status}");
    assert_eq!(status["power_on"], false);
    assert_eq!(status["lid_open"], false);
    assert_eq!(status["fan_speed_pct"], 0);
    assert_eq!(status["fan_pause"], false);
    assert_eq!(status["temp_unit_f"], true);
    assert!(status["set_temp_c"].is_null(), "{status}");
    assert!(status["timer_remaining_s"].is_null(), "{status}");
    assert!(status["timer_duration_s"].is_null(), "{status}");
    assert_eq!(status["probe_set_temp_c"], json!([null, null, null, null]));
    assert_eq!(status["probe_name"], json!([null, null, null, null]));
}

#[freefall_test::test]
fn raw_reports_unfiltered_adc_values() {
    // ADC frame channel carrying each probe.
    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    const PROBE_CHANNEL: [usize; 4] = [1, 2, 3, 4];
    #[cfg(model = "gravity_xt")]
    const PROBE_CHANNEL: [usize; 4] = [6, 4, 2, 1];

    let (mut sim, mut tb) = setup_sim(Config::default(), None);
    tb.set_thermocouple_c(Some(100.0));
    tb.set_probe_c(1, Some(70.0));
    let (_client, http) = join_access_point(&mut sim);
    sim.run_for(Duration::from_secs(5));

    let response = http.get(&mut sim, "/api/raw");
    assert_eq!(response.status, 200);
    let raw = response.json();
    let channels = raw["adc_channels"].as_array().expect("adc_channels array");
    assert_eq!(channels.len(), 7, "{raw}");
    let channel = |i: usize| channels[i].as_u64().unwrap();
    assert!(
        channel(PROBE_CHANNEL[1]) < 0xff0,
        "probe 2 plugged in: {raw}"
    );
    for probe in [0, 2, 3] {
        assert!(
            channel(PROBE_CHANNEL[probe]) >= 0xff0,
            "probe {} unplugged: {raw}",
            probe + 1
        );
    }
    let cool = raw["thermocouple"].as_i64().expect("thermocouple value");

    tb.set_thermocouple_c(Some(200.0));
    sim.run_for(Duration::from_secs(2));
    let raw = http.get(&mut sim, "/api/raw").json();
    let hot = raw["thermocouple"].as_i64().expect("thermocouple value");
    assert!(hot > cool, "raw thermocouple {cool} at 100C, {hot} at 200C");
}

#[freefall_test::test]
fn control_starts_a_cook() {
    let (mut sim, tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    assert!(!tb.backlight_on());

    post_control(
        &mut sim,
        &http,
        json!({ "power_on": true, "set_temp_c": 135.0 }),
    );
    sim.run_for(Duration::from_secs(5));

    // The request reaches the control loop and the front panel.
    let state = device_state();
    assert!(state.power_on);
    assert_eq!(state.set_temp, Some(135.0));
    assert!(tb.backlight_on());
    assert_eq!(tb.fan_duty(), 1.0, "pit is cold, fan should be flat out");

    let status = http.get(&mut sim, "/api/status").json();
    assert_eq!(status["set_temp_c"], 135.0);
    assert_eq!(status["power_on"], true);
    assert_eq!(status["fan_speed_pct"], 100);
}

#[freefall_test::test]
fn control_get_mirrors_setpoints_timer_and_probe_names() {
    let (mut sim, mut tb) = setup_sim(Config::default(), None);
    tb.set_probe_c(0, Some(40.0));
    tb.set_probe_c(2, Some(40.0));
    let (_client, http) = join_access_point(&mut sim);
    sim.run_for(Duration::from_secs(3));

    post_control(
        &mut sim,
        &http,
        json!({
            "power_on": true,
            "set_temp_c": 110.0,
            "timer_duration_s": 3600,
            "probe_set_temp_c": { "0": 70.0, "2": 90.0 },
            "probe_name": { "0": "brisket", "3": "ribs" },
        }),
    );
    let control = http.get(&mut sim, "/api/control").json();
    assert_eq!(control["set_temp_c"], 110.0);
    assert_eq!(control["timer_duration_s"], 3600);
    assert_eq!(control["probe_set_temp_c"], json!([70.0, null, 90.0, null]));
    assert_eq!(
        control["probe_name"],
        json!(["brisket", null, null, "ribs"])
    );
    assert_eq!(control["fan_pause"], false);

    let status = http.get(&mut sim, "/api/status").json();
    for field in [
        "set_temp_c",
        "timer_duration_s",
        "probe_set_temp_c",
        "probe_name",
    ] {
        assert_eq!(
            status[field], control[field],
            "{field} differs between status and control"
        );
    }

    // Fields left out stay as they are; a null clears one.
    post_control(
        &mut sim,
        &http,
        json!({ "probe_set_temp_c": { "0": null }, "probe_name": { "0": null } }),
    );
    let control = http.get(&mut sim, "/api/control").json();
    assert_eq!(control["set_temp_c"], 110.0);
    assert_eq!(control["probe_set_temp_c"], json!([null, null, 90.0, null]));
    assert_eq!(control["probe_name"], json!([null, null, null, "ribs"]));
}

#[freefall_test::test]
fn timer_counts_down_and_null_cancels_it() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    post_control(
        &mut sim,
        &http,
        json!({ "power_on": true, "timer_duration_s": 600 }),
    );

    sim.run_for(Duration::from_secs(60));
    let status = http.get(&mut sim, "/api/status").json();
    assert_eq!(status["timer_duration_s"], 600);
    let remaining = status["timer_remaining_s"].as_u64().unwrap();
    assert!(
        (538..=540).contains(&remaining),
        "{remaining} s left after a minute of 10"
    );

    // Past its end it stays at zero.
    sim.run_for(Duration::from_secs(600));
    let status = http.get(&mut sim, "/api/status").json();
    assert_eq!(status["timer_remaining_s"], 0);

    post_control(&mut sim, &http, json!({ "timer_duration_s": null }));
    let status = http.get(&mut sim, "/api/status").json();
    assert!(status["timer_duration_s"].is_null(), "{status}");
    assert!(status["timer_remaining_s"].is_null(), "{status}");
}

#[freefall_test::test]
fn powering_off_over_the_api_ends_the_cook() {
    let (mut sim, mut tb) = setup_sim(Config::default(), None);
    tb.set_probe_c(0, Some(40.0));
    let (_client, http) = join_access_point(&mut sim);
    post_control(
        &mut sim,
        &http,
        json!({
            "power_on": true,
            "set_temp_c": 120.0,
            "timer_duration_s": 600,
            "probe_set_temp_c": { "0": 70.0 },
            "fan_pause": true,
        }),
    );
    // A null power is off, as an explicit false is.
    post_control(&mut sim, &http, json!({ "power_on": null }));
    sim.run_for(Duration::from_secs(3));

    let status = http.get(&mut sim, "/api/status").json();
    assert_eq!(status["power_on"], false);
    assert!(status["set_temp_c"].is_null(), "{status}");
    assert!(status["timer_duration_s"].is_null(), "{status}");
    assert_eq!(status["probe_set_temp_c"], json!([null, null, null, null]));
    assert_eq!(status["fan_pause"], false);
    assert_eq!(tb.fan_duty(), 0.0);
    assert!(!tb.backlight_on());
}

/// Network name and password of a factory-fresh controller of this model.
#[freefall_test::test]
fn config_identifies_the_device_without_leaking_the_password() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);

    let config = http.get(&mut sim, "/api/config").json();
    assert_eq!(config["hw_model"], env!("MODEL"));
    assert_eq!(config["version"], env!("CARGO_PKG_VERSION"));
    let mac = esp_hal::efuse::base_mac_address().as_bytes();
    let mac = mac.map(|b| format!("{b:02X}")).join(":");
    assert_eq!(config["mac_address"], mac);
    for field in ["build_sha", "build_branch", "build_time"] {
        assert!(config[field].is_string(), "{field} missing: {config}");
    }
    assert_eq!(config["wifi_config"]["station_mode"], false);
    assert_eq!(
        config["wifi_config"]["ssid"],
        WifiConfig::default().ssid.as_str()
    );
    assert!(config["wifi_config"].get("password").is_none(), "{config}");
    assert!(
        !http
            .get(&mut sim, "/api/config")
            .text()
            .contains(WifiConfig::default().password.as_str()),
        "the password appears in the configuration"
    );
}

/// The baseline for the refusals in `api_validation`: what GET returns, POST
/// accepts, and an ordinary change is applied.
#[freefall_test::test]
fn config_get_is_accepted_by_post_and_changes_apply() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    let current = http.get(&mut sim, "/api/config").json();
    post_config(&mut sim, &http, &current);
    assert_eq!(
        http.get(&mut sim, "/api/config").json(),
        current,
        "a no-op POST changed something"
    );

    let mut changed = current.clone();
    changed["gain_p"] = json!(6.5);
    changed["lid_switch_enable"] = json!(false);
    changed["temp_unit_f"] = json!(false);
    changed["probe_cal"][2]["beta"] = json!(4000.0);
    changed["thermocouple_cal"]["offset"] = json!(-2.5);
    changed["feedback_probe"] = json!([false, true, false, false]);
    changed["mdns_hostname"] = json!("smoker");
    post_config(&mut sim, &http, &changed);
    assert_eq!(http.get(&mut sim, "/api/config").json(), changed);
    let config = device_config();
    assert_eq!(config.pid_config.gain_p, 6.5);
    assert!(!config.lid_switch_enable);
    assert_eq!(config.probe_cal[2].beta, 4000.0);
    assert_eq!(config.mdns_hostname.as_str(), "smoker");
    assert_eq!(
        http.get(&mut sim, "/api/status").json()["temp_unit_f"],
        false
    );
}

#[freefall_test::test]
fn config_post_without_a_password_keeps_the_current_one() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    let mut config = http.get(&mut sim, "/api/config").json();
    config["gain_i"] = json!(0.75);
    post_config(&mut sim, &http, &config);
    let stored = device_config();
    assert_eq!(stored.pid_config.gain_i, 0.75);
    assert_eq!(
        stored.wifi_config.password.as_str(),
        DeviceConfig::default().wifi_config.password.as_str()
    );
    // Still on the same network: the client's requests still work.
    assert_eq!(http.get(&mut sim, "/api/status").status, 200);
}

#[freefall_test::test]
fn web_app_is_served_gzipped() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    let page = http.get(&mut sim, "/");
    assert_eq!(page.status, 200);
    assert!(
        page.header("content-type")
            .unwrap()
            .starts_with("text/html")
    );
    assert_eq!(page.header("content-encoding"), Some("gzip"));
    assert_eq!(page.body[..2], [0x1F, 0x8B], "body should be a gzip stream");
}

/// Cross-origin access is off unless the build names an origin.
#[freefall_test::test]
fn no_cors_headers_by_default_and_unknown_paths_are_not_found() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    let status = http.get(&mut sim, "/api/status");
    assert_eq!(status.header("access-control-allow-origin"), None);
    let preflight = http
        .request(&mut sim, Method::OPTIONS, "/api/control", &[], None)
        .unwrap();
    assert_eq!(preflight.status, 200);
    assert_eq!(preflight.header("access-control-allow-origin"), None);

    assert_eq!(http.get(&mut sim, "/api/nothing-here").status, 404);
    // Endpoints refuse methods they don't take.
    let response = http
        .request(&mut sim, Method::POST, "/api/status", &[], Some(b"{}"))
        .unwrap();
    assert!(
        (400..500).contains(&response.status),
        "POST /api/status: {}",
        response.status
    );
}

#[freefall_test::test]
fn reboot_responds_then_resets() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    let response = http
        .request(&mut sim, Method::POST, "/api/reboot", &[], None)
        .expect("no response to the reboot request");
    assert_eq!(response.status, 200);
    assert!(!sim.has_reset(), "reset before the response was out");
    assert_eq!(
        sim.run_for_or_reset(Duration::from_secs(2)).unwrap(),
        true,
        "no reset"
    );
}
