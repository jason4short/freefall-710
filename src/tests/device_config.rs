use core::net::Ipv4Addr;

use esp_nvs::Key;
use freefall_sim_kernel::{Config, Duration};
use freefall_tb::wifi::WifiNetwork;
use serde_json::json;

use super::{
    device_config, join_access_point, modify_nvs, nvs_keys, post_config, read_device_config,
    setup_sim, wait_for_join, write_device_config,
};
use crate::device_config::{DeviceConfig, TemperatureUnit, WifiConfig, WifiMode};

#[freefall_test::test]
fn default_config_saved_on_blank_flash() {
    let (mut sim, tb) = setup_sim(Config::default(), None);
    assert!(read_device_config(&tb.flash).is_none());

    sim.run_for(Duration::from_secs(1));
    let config = read_device_config(&tb.flash).expect("firmware saved no configuration");
    assert!(config.temp_unit == TemperatureUnit::Fahrenheit);
    assert_eq!(
        config.pid_config.gain_p,
        DeviceConfig::default().pid_config.gain_p
    );
}

#[freefall_test::test]
fn display_auto_cycle_defaults_on_and_persists_false() {
    let default = DeviceConfig::default();
    assert!(default.display_auto_cycle);
    let (_, tb) = setup_sim(Config::default(), None);
    write_device_config(&tb.flash, &default);
    assert!(read_device_config(&tb.flash).unwrap().display_auto_cycle);
    let mut config = default;
    config.display_auto_cycle = false;
    write_device_config(&tb.flash, &config);
    assert!(!read_device_config(&tb.flash).unwrap().display_auto_cycle);
}

/// Every field changed from its default, and the network to join.
fn custom_config() -> DeviceConfig {
    let mut config = DeviceConfig::default();
    config.pid_config.gain_p = 8.5;
    config.pid_config.integral_limit = 40.0;
    config.thermocouple_cal.offset = -3.0;
    config.lid_switch_enable = false;
    config.temp_unit = TemperatureUnit::Celsius;
    config.mdns_hostname = "smoker".try_into().unwrap();
    config.wifi_config = WifiConfig::new(WifiMode::Station, "HomeNet", "correct horse").unwrap();
    config
}

#[freefall_test::test]
fn stored_config_is_what_the_firmware_runs_with() {
    let (mut sim, _tb) = setup_sim(Config::default(), Some(&custom_config()));
    let network = WifiNetwork::new(
        &mut sim,
        "HomeNet",
        "correct horse",
        Ipv4Addr::new(192, 168, 1, 1),
    );

    // It acts on it: joins the stored network instead of starting its own.
    let http = wait_for_join(&mut sim, &network, Duration::from_secs(30));
    let loaded = device_config();
    assert_eq!(loaded.pid_config.gain_p, 8.5);
    assert_eq!(loaded.pid_config.integral_limit, 40.0);
    assert_eq!(loaded.thermocouple_cal.offset, -3.0);
    assert!(!loaded.lid_switch_enable);
    assert!(loaded.temp_unit == TemperatureUnit::Celsius);
    assert_eq!(loaded.mdns_hostname.as_str(), "smoker");

    let config = http.get(&mut sim, "/api/config").json();
    assert_eq!(config["gain_p"], 8.5);
    assert_eq!(config["temp_unit_f"], false);
}

#[freefall_test::test]
fn factory_firmware_settings_are_migrated_at_boot() {
    let (mut sim, tb) = setup_sim(Config::default(), None);
    // What the stock firmware leaves behind: its settings in a "storage"
    // namespace (thermocouple offset in whole degrees F), and housekeeping
    // namespaces of its own.
    modify_nvs(&tb.flash, |nvs| {
        nvs.set::<i16>(&Key::from_str("storage"), &Key::from_str("Seset"), 9)
            .unwrap();
        nvs.set::<u8>(&Key::from_str("misc"), &Key::from_str("log"), 1)
            .unwrap();
    });
    sim.run_for(Duration::from_secs(2));

    assert_eq!(device_config().thermocouple_cal.offset, 5.0);
    let keys = nvs_keys(&tb.flash);
    assert!(
        keys.contains(&("storage".into(), "Seset".into())),
        "{keys:?}"
    );
    assert!(!keys.iter().any(|(ns, _)| ns == "misc"), "{keys:?}");
    let saved = read_device_config(&tb.flash).expect("migrated configuration not saved");
    assert_eq!(saved.thermocouple_cal.offset, 5.0);
}

#[freefall_test::test]
fn config_posted_over_the_api_is_saved_to_flash() {
    let (mut sim, tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    let mut config = http.get(&mut sim, "/api/config").json();
    config["gain_p"] = json!(6.5);
    config["temp_unit_f"] = json!(false);
    config["probe_cal"][3]["r0_ohm"] = json!(220000.0);
    post_config(&mut sim, &http, &config);

    let saved = read_device_config(&tb.flash).unwrap();
    assert_eq!(saved.pid_config.gain_p, 6.5);
    assert!(saved.temp_unit == TemperatureUnit::Celsius);
    assert_eq!(saved.probe_cal[3].r0_ohm, 220000.0);
}
