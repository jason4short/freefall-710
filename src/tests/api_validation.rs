//! The HTTP API refuses requests that would put the device into a state it
//! cannot run in, and a refused request changes nothing.

use freefall_sim_kernel::{Config, Duration, Sim};
use freefall_tb::http::{HttpClient, Method, Response};
use freefall_tb::wifi::WifiClient;
use serde_json::{Value, json};

use super::{device_config, device_state, join_access_point, setup_sim};
use crate::device_config::DeviceConfig;

fn connect() -> (Sim, super::tb::TestBench, WifiClient, HttpClient) {
    let (mut sim, tb) = setup_sim(Config::default(), None);
    let (client, http) = join_access_point(&mut sim);
    (sim, tb, client, http)
}

fn refused(response: &Response) -> bool {
    (400..500).contains(&response.status)
}

/// The current configuration with one value replaced. `field` is a JSON
/// pointer, such as `/probe_cal/0/beta`.
fn config_with(current: &Value, field: &str, value: Value) -> Value {
    let mut config = current.clone();
    *config
        .pointer_mut(field)
        .unwrap_or_else(|| panic!("no field {field} in the configuration")) = value;
    config
}

/// Posts each configuration change in turn, and returns a line for every one
/// the firmware did not refuse, or that changed the configuration anyway.
/// The original is posted back after an accepted one, so one case does not
/// affect the next.
fn accepted_config_changes(
    sim: &mut Sim,
    http: &HttpClient,
    cases: &[(&str, Value)],
) -> Vec<String> {
    let original = http.get(sim, "/api/config").json();
    let mut accepted = Vec::new();
    for (field, value) in cases {
        let response = http.post_json(
            sim,
            "/api/config",
            &config_with(&original, field, value.clone()),
        );
        sim.run_for(Duration::from_secs(1));
        if !refused(&response) {
            accepted.push(format!(
                "{field} = {value} was answered with {}",
                response.status
            ));
            http.post_json(sim, "/api/config", &original);
            sim.run_for(Duration::from_secs(1));
        } else if http.get(sim, "/api/config").json() != original {
            accepted.push(format!(
                "{field} = {value} was refused but changed the configuration"
            ));
            http.post_json(sim, "/api/config", &original);
            sim.run_for(Duration::from_secs(1));
        }
    }
    accepted
}

#[track_caller]
fn assert_none_accepted(accepted: Vec<String>) {
    assert!(
        accepted.is_empty(),
        "accepted:\n  {}",
        accepted.join("\n  ")
    );
}

#[freefall_test::test]
fn pid_values_the_control_loop_cannot_use_are_refused() {
    let (mut sim, _tb, _client, http) = connect();
    assert_none_accepted(accepted_config_changes(
        &mut sim,
        &http,
        &[
            // The integrator is clamped to +/- this, which panics if negative.
            ("/integral_limit", json!(-1.0)),
            // Too big for an f32: infinite once decoded.
            ("/gain_p", json!(1e39)),
            ("/gain_i", json!(-1e39)),
            ("/ff_offset", json!(1e39)),
            ("/gain_d", json!("fast")),
            ("/gain_p", Value::Null),
        ],
    ));
}

#[freefall_test::test]
fn thermistor_values_with_no_physical_meaning_are_refused() {
    let (mut sim, _tb, _client, http) = connect();
    assert_none_accepted(accepted_config_changes(
        &mut sim,
        &http,
        &[
            // A resistance or beta of zero or less makes the conversion
            // divide by zero or take the log of a negative number.
            ("/probe_cal/0/r0_ohm", json!(0.0)),
            ("/probe_cal/1/r0_ohm", json!(-230795.0)),
            ("/probe_cal/2/beta", json!(0.0)),
            ("/board_ntc_cal/r0_ohm", json!(0.0)),
            // Below absolute zero.
            ("/probe_cal/0/t0_c", json!(-300.0)),
            ("/board_ntc_cal/t0_c", json!(-273.15)),
        ],
    ));
}

#[freefall_test::test]
fn thermocouple_and_feedback_settings_that_cannot_work_are_refused() {
    let (mut sim, _tb, _client, http) = connect();
    let point = |temp_c: f64| json!({ "temp_c": temp_c, "offset_c": 0.0 });
    assert_none_accepted(accepted_config_changes(
        &mut sim,
        &http,
        &[
            (
                "/thermocouple_cal/cal_curve",
                json!([point(200.0), point(100.0)]),
            ),
            (
                "/thermocouple_cal/cal_curve",
                json!([point(100.0), point(100.0)]),
            ),
            (
                "/thermocouple_cal/cal_curve",
                Value::Array((0..17).map(|i| point(i as f64 * 10.0)).collect()),
            ),
            ("/thermocouple_cal/scale", json!(1e39)),
            // Nothing to measure the pit with.
            ("/feedback_thermocouple", json!(false)),
            ("/feedback_combine", json!("mode")),
        ],
    ));
}

/// The hostname becomes one label of `<hostname>.local`.
#[freefall_test::test]
fn mdns_hostnames_that_are_not_one_dns_label_are_refused() {
    let (mut sim, _tb, _client, http) = connect();
    assert_none_accepted(accepted_config_changes(
        &mut sim,
        &http,
        &[
            ("/mdns_hostname", json!("my grill")),
            ("/mdns_hostname", json!("grill.kitchen")),
            ("/mdns_hostname", json!("grill\n")),
            ("/mdns_hostname", json!("-grill")),
            ("/mdns_hostname", json!("")),
            ("/mdns_hostname", json!("h".repeat(64))),
        ],
    ));
    assert_eq!(
        device_config().mdns_hostname.as_str(),
        DeviceConfig::default().mdns_hostname.as_str()
    );
}

#[freefall_test::test]
fn malformed_requests_are_refused() {
    let (mut sim, _tb, _client, http) = connect();
    let before = http.get(&mut sim, "/api/config").json();
    let json_headers = [("Content-Type", "application/json")];
    for (path, body) in [
        ("/api/config", &b"{ not json"[..]),
        ("/api/config", b"{}"),
        ("/api/control", b"{ not json"),
        ("/api/control", b"[]"),
        ("/api/control", br#"{ "power_on": "yes" }"#),
        ("/api/control", br#"{ "timer_duration_s": -5 }"#),
    ] {
        let response = http
            .request(&mut sim, Method::POST, path, &json_headers, Some(body))
            .unwrap_or_else(|e| panic!("{path} {}: {e}", String::from_utf8_lossy(body)));
        assert!(
            refused(&response),
            "{path} {} answered with {}",
            String::from_utf8_lossy(body),
            response.status
        );
    }
    sim.run_for(Duration::from_secs(1));
    assert_eq!(http.get(&mut sim, "/api/config").json(), before);
    assert!(!device_state().power_on);
}

/// Posts a WiFi change and reports whether the firmware took it. Applying
/// one restarts the network, so the response may never arrive; the
/// configuration the firmware runs with is what tells.
fn wifi_change_was_applied(ssid: &str, password: &str) -> bool {
    let (mut sim, _tb, _client, http) = connect();
    let current = http.get(&mut sim, "/api/config").json();
    let mut changed = config_with(&current, "/wifi_config/ssid", json!(ssid));
    changed["wifi_config"]["password"] = json!(password);

    let body = changed.to_string();
    let response = http
        .request(
            &mut sim,
            Method::POST,
            "/api/config",
            &[("Content-Type", "application/json")],
            Some(body.as_bytes()),
        )
        .ok();
    sim.run_for(Duration::from_secs(10));
    let stored = device_config().wifi_config;
    let applied = stored.ssid.as_str() == ssid && stored.password.as_str() == password;
    assert_eq!(
        applied,
        !response.as_ref().is_some_and(refused),
        "the response ({:?}) disagrees with what was applied",
        response.map(|r| r.status)
    );
    applied
}

#[freefall_test::test]
fn an_ordinary_wifi_change_is_applied() {
    assert!(wifi_change_was_applied("BackyardNet", "smoke signals"));
}

#[freefall_test::test]
fn an_empty_ssid_is_refused() {
    assert!(!wifi_change_was_applied("", "smoke signals"));
}

/// A WPA2 passphrase is 8 to 63 characters.
#[freefall_test::test]
fn a_64_character_wifi_password_is_refused() {
    assert!(!wifi_change_was_applied("BackyardNet", &"p".repeat(64)));
}

#[freefall_test::test]
fn a_7_character_wifi_password_is_refused() {
    assert!(!wifi_change_was_applied("BackyardNet", "smokey7"));
}

/// What a control request can change.
#[derive(Debug, PartialEq)]
struct ControlState {
    power_on: bool,
    set_temp: Option<f32>,
    timer_s: Option<u64>,
    probe_set_temp: [Option<f32>; 4],
    probe_names: [Option<String>; 4],
    fan_pause: bool,
}

fn control_state() -> ControlState {
    let state = device_state();
    ControlState {
        power_on: state.power_on,
        set_temp: state.set_temp,
        timer_s: state.timer.map(|(duration, _)| duration.as_secs()),
        probe_set_temp: state.probe_set_temp,
        probe_names: state.probe_names.map(|name| name.map(String::from)),
        fan_pause: state.fan_pause,
    }
}

/// Posts each control request, starting from `start`, and returns a line for
/// every one that was not refused, or that was refused but still changed
/// something. The device is switched off again after each.
fn control_holes(start: Value, cases: &[Value]) -> Vec<String> {
    let (mut sim, mut tb, _client, http) = connect();
    // A probe has to be present for its setpoint to stick.
    tb.set_probe_c(0, Some(40.0));
    sim.run_for(Duration::from_secs(3));

    let mut holes = Vec::new();
    for request in cases {
        if start != Value::Null {
            assert_eq!(http.post_json(&mut sim, "/api/control", &start).status, 200);
            sim.run_for(Duration::from_secs(1));
        }
        let before = control_state();
        let response = http.post_json(&mut sim, "/api/control", request);
        sim.run_for(Duration::from_secs(1));
        let after = control_state();
        if !refused(&response) {
            holes.push(format!("{request} was answered with {}", response.status));
        } else if after != before {
            holes.push(format!(
                "{request} was refused but still changed {before:?} to {after:?}"
            ));
        }
        http.post_json(
            &mut sim,
            "/api/control",
            &json!({ "power_on": false, "probe_name": { "0": null } }),
        );
        sim.run_for(Duration::from_secs(1));
    }
    holes
}

/// The front panel stops at 32-800 F and 99h59m; nothing reachable over
/// HTTP may be outside that.
#[freefall_test::test]
fn out_of_range_setpoints_and_timers_are_refused() {
    let holes = control_holes(
        json!({ "power_on": true }),
        &[
            json!({ "set_temp_c": 5000.0 }),
            json!({ "set_temp_c": 427.0 }),
            json!({ "set_temp_c": -200.0 }),
            json!({ "set_temp_c": -0.5 }),
            json!({ "probe_set_temp_c": { "0": 5000.0 } }),
            json!({ "probe_set_temp_c": { "0": -200.0 } }),
            // 100 hours is past the panel's limit; the last is 11 days.
            json!({ "timer_duration_s": 360_000 }),
            json!({ "timer_duration_s": 1_000_000 }),
            json!({ "timer_duration_s": u64::MAX }),
        ],
    );
    assert!(holes.is_empty(), "\n  {}", holes.join("\n  "));
}

/// Each request is valid up to its last field. Refusing it must not leave
/// the earlier fields applied.
#[freefall_test::test]
fn a_refused_control_request_changes_nothing() {
    let holes = control_holes(
        Value::Null,
        &[
            json!({ "power_on": true, "set_temp_c": 5000.0 }),
            json!({ "power_on": true, "set_temp_c": 135.0, "timer_duration_s": 1_000_000 }),
            json!({ "power_on": true, "set_temp_c": 135.0, "probe_set_temp_c": { "0": 5000.0 } }),
            json!({ "power_on": true, "fan_pause": true, "probe_name": { "0": "x".repeat(200) } }),
        ],
    );
    assert!(holes.is_empty(), "\n  {}", holes.join("\n  "));
}

#[freefall_test::test]
fn setpoints_are_refused_while_powered_off() {
    let holes = control_holes(
        Value::Null,
        &[
            json!({ "set_temp_c": 120.0 }),
            json!({ "probe_set_temp_c": { "0": 70.0 } }),
            json!({ "timer_duration_s": 600 }),
            json!({ "power_on": false, "set_temp_c": 120.0 }),
            json!({ "power_on": null, "timer_duration_s": 600 }),
        ],
    );
    assert!(holes.is_empty(), "\n  {}", holes.join("\n  "));
}

/// The limits themselves are allowed.
#[freefall_test::test]
fn setpoints_and_timers_at_their_limits_are_accepted() {
    let (mut sim, mut tb, _client, http) = connect();
    tb.set_probe_c(0, Some(40.0));
    sim.run_for(Duration::from_secs(3));
    let max_c = (800.0 - 32.0) * 5.0 / 9.0;
    for request in [
        json!({ "power_on": true, "set_temp_c": 0.0 }),
        json!({ "set_temp_c": max_c }),
        json!({ "probe_set_temp_c": { "0": max_c } }),
        json!({ "timer_duration_s": 99 * 3600 + 59 * 60 }),
        json!({ "probe_name": { "0": "x".repeat(128) } }),
    ] {
        let response = http.post_json(&mut sim, "/api/control", &request);
        assert_eq!(response.status, 200, "{request}: {}", response.text());
    }
}
