//! The temperature history, as `/api/history` serves it.

use freefall_sim_kernel::{Config, Duration};
use serde_json::{Value, json};

use super::{join_access_point, post_control, setup_sim};
use crate::history_store::CAPACITY;

fn samples(history: &Value) -> &Vec<Value> {
    history
        .as_array()
        .unwrap_or_else(|| panic!("history is not an array: {history}"))
}

fn ages(history: &Value) -> Vec<u64> {
    samples(history)
        .iter()
        .map(|s| s["age"].as_u64().expect("age"))
        .collect()
}

#[freefall_test::test]
fn history_is_kept_only_while_cooking() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    sim.run_for(Duration::from_secs(30));
    let history = http.get(&mut sim, "/api/history");
    assert_eq!(history.status, 200);
    assert!(samples(&history.json()).is_empty(), "recorded while off");

    post_control(
        &mut sim,
        &http,
        json!({ "power_on": true, "set_temp_c": 120.0 }),
    );
    sim.run_for(Duration::from_secs(60));
    let history = http.get(&mut sim, "/api/history").json();
    let count = samples(&history).len();
    // One every 5 s, plus those recorded at the power and setpoint changes.
    assert!((12..=16).contains(&count), "{count} samples in a minute");

    // Newest first, and the newest has what the device is doing now.
    let ages = ages(&history);
    assert!(
        ages.windows(2).all(|pair| pair[0] <= pair[1]),
        "not newest first: {ages:?}"
    );
    assert!(ages[0] <= 5, "newest sample {} s old", ages[0]);
    assert!(
        *ages.last().unwrap() >= 59,
        "oldest sample {} s old",
        ages.last().unwrap()
    );
    let newest = &samples(&history)[0];
    assert_eq!(newest["set_temp_c"], 120.0);
    assert_eq!(newest["fan_speed_pct"], 100);
    assert!(newest["current_temp_c"].is_number(), "{newest}");
    assert_eq!(newest["probe_temp_c"], json!([null, null, null, null]));

    // Powering off clears it.
    post_control(&mut sim, &http, json!({ "power_on": false }));
    let history = http.get(&mut sim, "/api/history").json();
    assert!(
        samples(&history).is_empty(),
        "history survived power off: {history}"
    );
}

#[freefall_test::test]
fn seconds_limits_how_far_back_the_history_goes() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    post_control(
        &mut sim,
        &http,
        json!({ "power_on": true, "set_temp_c": 120.0 }),
    );
    sim.run_for(Duration::from_secs(120));

    let all = http.get(&mut sim, "/api/history").json();
    let recent = http.get(&mut sim, "/api/history?seconds=30").json();
    let recent_ages = ages(&recent);
    assert!(recent_ages.iter().all(|&age| age <= 30), "{recent_ages:?}");
    assert!(
        (6..samples(&all).len()).contains(&recent_ages.len()),
        "{} of {} samples in the last 30 s",
        recent_ages.len(),
        samples(&all).len()
    );
    assert_eq!(samples(&recent)[..], samples(&all)[..recent_ages.len()]);
}

/// A long cook outgrows the buffer: it is thinned out, so the whole cook
/// still fits.
#[freefall_test::test]
fn a_long_cook_is_kept_whole_at_a_coarser_interval() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    post_control(
        &mut sim,
        &http,
        json!({ "power_on": true, "set_temp_c": 120.0 }),
    );
    sim.run_for(Duration::from_secs(3 * 3600));

    let history = http.get(&mut sim, "/api/history").json();
    let ages = ages(&history);
    assert!(ages.len() <= CAPACITY, "{} samples", ages.len());
    assert!(ages.len() >= CAPACITY / 2, "only {} samples", ages.len());
    let oldest = *ages.last().unwrap();
    assert!(
        oldest >= 3 * 3600 - 60,
        "oldest sample {oldest} s old, the cook is 3 h"
    );
}

/// Picoserve's query parsing once panicked on some malformed input.
#[freefall_test::test]
fn a_malformed_query_is_refused_not_a_crash() {
    let (mut sim, _tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    post_control(
        &mut sim,
        &http,
        json!({ "power_on": true, "set_temp_c": 120.0 }),
    );
    for query in [
        "seconds=abc",
        "seconds=-5",
        "seconds=%ff",
        "seconds=99999999999999999999999",
    ] {
        let response = http.get(&mut sim, &format!("/api/history?{query}"));
        assert!(
            (400..500).contains(&response.status),
            "?{query} answered with {}",
            response.status
        );
    }
    assert_eq!(
        http.get(&mut sim, "/api/status").status,
        200,
        "the server stopped answering"
    );
}
