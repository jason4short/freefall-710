//! Storing the configuration in NVS: round trips, revisions, migration from
//! the factory firmware, and what happens to stored values that are unusable.

use esp_nvs::Key;

use super::*;
use crate::tests::{blank_nvs, device_config, nvs_entries, reopen_nvs};

/// Every field of a configuration, by name, for comparing two of them with a
/// readable difference.
fn fields(c: &DeviceConfig) -> Vec<(&'static str, String)> {
    let pid = c.pid_config;
    let mut fields = vec![
        ("gain_p", pid.gain_p.to_string()),
        ("gain_i", pid.gain_i.to_string()),
        ("gain_d", pid.gain_d.to_string()),
        ("integral_limit", pid.integral_limit.to_string()),
        ("ff_gain", pid.ff_gain.to_string()),
        ("ff_offset", pid.ff_offset.to_string()),
    ];
    for (name, cal) in core::iter::once(("board_ntc", c.board_ntc_cal)).chain(
        ["probe0", "probe1", "probe2", "probe3"]
            .into_iter()
            .zip(c.probe_cal),
    ) {
        fields.push((name, format!("{} {} {}", cal.t0_c, cal.r0_ohm, cal.beta)));
    }
    let tc = &c.thermocouple_cal;
    fields.push(("tc_scale", tc.scale.to_string()));
    fields.push(("tc_offset", tc.offset.to_string()));
    fields.push((
        "tc_curve",
        tc.cal_curve
            .iter()
            .map(|p| format!("({}, {})", p.temp_c, p.offset_c))
            .collect(),
    ));
    let fb = c.feedback_source;
    fields.push(("feedback", format!("{} {:?}", fb.thermocouple, fb.probe)));
    fields.push((
        "combine",
        match fb.combine {
            FeedbackCombine::Average => "average",
            FeedbackCombine::Median => "median",
            FeedbackCombine::Midrange => "midrange",
        }
        .into(),
    ));
    fields.push(("lid_switch_enable", c.lid_switch_enable.to_string()));
    fields.push(("display_auto_cycle", c.display_auto_cycle.to_string()));
    fields.push((
        "temp_unit_f",
        (c.temp_unit == TemperatureUnit::Fahrenheit).to_string(),
    ));
    fields.push((
        "wifi_station",
        (c.wifi_config.mode == WifiMode::Station).to_string(),
    ));
    fields.push(("wifi_ssid", c.wifi_config.ssid.as_str().into()));
    fields.push(("wifi_password", c.wifi_config.password.as_str().into()));
    fields.push(("mdns_hostname", c.mdns_hostname.as_str().into()));
    fields.push(("mqtt_host", c.mqtt.host.as_str().into()));
    fields.push(("mqtt_port", c.mqtt.port.to_string()));
    fields.push(("mqtt_user", c.mqtt.user.as_str().into()));
    fields.push(("mqtt_password", c.mqtt.password.as_str().into()));
    fields
}

#[track_caller]
fn assert_same(actual: &DeviceConfig, expected: &DeviceConfig) {
    let differences: Vec<String> = fields(actual)
        .into_iter()
        .zip(fields(expected))
        .filter(|(a, e)| a != e)
        .map(|((name, a), (_, e))| format!("{name}: {a}, expected {e}"))
        .collect();
    assert!(differences.is_empty(), "\n  {}", differences.join("\n  "));
}

/// A configuration with every field changed from its default.
fn custom_config() -> DeviceConfig {
    let cal = |t0_c, r0_ohm, beta| ThermistorCalibration { t0_c, r0_ohm, beta };
    DeviceConfig {
        pid_config: PIDConfig::new(8.5, 0.25, 2.0, 40.0, 0.02, 1.5).unwrap(),
        board_ntc_cal: cal(24.0, 9900.0, 4000.0),
        probe_cal: [
            cal(25.5, 230000.0, 4300.0),
            cal(26.0, 231000.0, 4310.0),
            cal(26.5, 232000.0, 4320.0),
            cal(27.0, 233000.0, -4330.0),
        ],
        thermocouple_cal: ThermocoupleCalibration::new(
            0.0021,
            -3.0,
            &[
                ThermistorCalCurvePoint { temp_c: 20.0, offset_c: 1.0 },
                ThermistorCalCurvePoint { temp_c: 200.0, offset_c: -4.0 },
            ],
        )
        .unwrap(),
        feedback_source: FeedbackSourceConfig::new(
            false,
            [true, false, true, true],
            FeedbackCombine::Midrange,
        )
        .unwrap(),
        lid_switch_enable: false,
        display_auto_cycle: false,
        temp_unit: TemperatureUnit::Celsius,
        wifi_config: WifiConfig::new(WifiMode::Station, "HomeNet", "correct horse").unwrap(),
        mdns_hostname: mdns_hostname("smoker").unwrap(),
        mqtt: MqttBroker::new("192.168.1.5", 1884, "smoker", "brisket").unwrap(),
    }
}

fn namespaces(nvs: &FlashNvs) -> Vec<String> {
    nvs.namespaces().map(|ns| ns.as_str().to_string()).collect()
}

type FlashNvs = shared_flash::FlashNvs<'static>;

#[freefall_test::test]
fn save_then_load_round_trips_every_field() {
    let config = custom_config();
    // Make sure every field really is changed, so the round trip proves
    // something about each.
    let unchanged: Vec<_> = fields(&config)
        .into_iter()
        .zip(fields(&DeviceConfig::default()))
        .filter(|(a, d)| a == d)
        .map(|((name, _), _)| name)
        .collect();
    assert!(unchanged.is_empty(), "left at the default: {unchanged:?}");

    let mut nvs = blank_nvs();
    config.save_config(&mut nvs);
    let mut nvs = reopen_nvs(nvs);
    let (loaded, revision) = DeviceConfig::load_config(&mut nvs);
    assert_eq!(revision, NVS_CURRENT_REVISION);
    assert_same(&loaded, &config);

    // Saving again over an existing configuration replaces it.
    DeviceConfig::default().save_config(&mut nvs);
    let mut nvs = reopen_nvs(nvs);
    assert_same(
        &DeviceConfig::load_config(&mut nvs).0,
        &DeviceConfig::default(),
    );
}

#[freefall_test::test]
fn blank_partition_is_initialized_with_the_defaults() {
    let mut nvs = blank_nvs();
    assert!(namespaces(&nvs).is_empty());

    DeviceConfig::initialize(&mut nvs);
    assert_same(&device_config(), &DeviceConfig::default());

    let mut nvs = reopen_nvs(nvs);
    assert_eq!(namespaces(&nvs), ["freefall"]);
    let (loaded, revision) = DeviceConfig::load_config(&mut nvs);
    assert_eq!(revision, NVS_CURRENT_REVISION);
    assert_same(&loaded, &DeviceConfig::default());
}

#[freefall_test::test]
fn stored_config_is_published_at_initialization() {
    let mut nvs = blank_nvs();
    custom_config().save_config(&mut nvs);
    let mut nvs = reopen_nvs(nvs);
    DeviceConfig::initialize(&mut nvs);
    assert_same(&device_config(), &custom_config());
}

#[freefall_test::test]
fn unknown_revision_loads_the_defaults() {
    let mut nvs = blank_nvs();
    custom_config().save_config(&mut nvs);
    // A layout from some later firmware this one doesn't know.
    write_u8_packed(
        &mut nvs,
        KEY_IDENTITY,
        [NVS_CURRENT_REVISION + 1, 9, 9, 9, 0, 0, 0, 0],
    );
    let (loaded, _) = DeviceConfig::load_config(&mut nvs);
    assert_same(&loaded, &DeviceConfig::default());
}

#[freefall_test::test]
fn revision_0_layout_is_loaded_and_upgraded() {
    let mut nvs = blank_nvs();
    let set_f32 = |nvs: &mut FlashNvs, key: &Key, value: f32| {
        nvs.set::<u32>(NAMESPACE, key, value.to_bits()).unwrap()
    };
    let set_bool = |nvs: &mut FlashNvs, key: &Key, value: bool| {
        nvs.set::<bool>(NAMESPACE, key, value).unwrap()
    };
    set_f32(&mut nvs, R0_KEY_GAIN_P, 7.0);
    set_f32(&mut nvs, R0_KEY_GAIN_I, 0.3);
    set_f32(&mut nvs, R0_KEY_GAIN_D, 1.5);
    set_f32(&mut nvs, R0_KEY_INT_LIM, 50.0);
    set_f32(&mut nvs, R0_KEY_TC_OFFSET, -2.0);
    set_f32(&mut nvs, R0_KEYS_PROBE[1].beta, 4000.0);
    set_f32(&mut nvs, R0_KEYS_NTC.r0, 9500.0);
    set_bool(&mut nvs, R0_KEY_FB_TC, true);
    set_bool(&mut nvs, R0_KEYS_FB_PROBE[2], true);
    nvs.set::<u8>(NAMESPACE, R0_KEY_FB_COMBINE, 1).unwrap();
    set_bool(&mut nvs, R0_KEY_LID_SW, false);
    set_bool(&mut nvs, R0_KEY_TEMP_UNIT, false);
    set_bool(&mut nvs, R0_KEY_WIFI_MODE, false);
    nvs.set(NAMESPACE, R0_KEY_WIFI_SSID, "HomeNet").unwrap();
    nvs.set(NAMESPACE, R0_KEY_WIFI_PWD, "correct horse")
        .unwrap();
    nvs.set(NAMESPACE, R0_KEY_MDNS_HOSTNAME, "smoker").unwrap();

    let mut nvs = reopen_nvs(nvs);
    let (loaded, revision) = DeviceConfig::load_config(&mut nvs);
    assert_eq!(revision, 0);
    let defaults = DeviceConfig::default();
    let expected = DeviceConfig {
        pid_config: PIDConfig {
            gain_p: 7.0,
            gain_i: 0.3,
            gain_d: 1.5,
            integral_limit: 50.0,
            ..defaults.pid_config
        },
        board_ntc_cal: ThermistorCalibration { r0_ohm: 9500.0, ..defaults.board_ntc_cal },
        probe_cal: {
            let mut cal = defaults.probe_cal;
            cal[1].beta = 4000.0;
            cal
        },
        thermocouple_cal: ThermocoupleCalibration {
            offset: -2.0,
            ..defaults.thermocouple_cal.clone()
        },
        feedback_source: FeedbackSourceConfig {
            thermocouple: true,
            probe: [false, false, true, false],
            combine: FeedbackCombine::Median,
        },
        lid_switch_enable: false,
        temp_unit: TemperatureUnit::Celsius,
        wifi_config: WifiConfig::new(WifiMode::Station, "HomeNet", "correct horse").unwrap(),
        mdns_hostname: mdns_hostname("smoker").unwrap(),
        ..defaults
    };
    assert_same(&loaded, &expected);

    // At boot, it is rewritten in the current layout and the old keys go.
    DeviceConfig::initialize(&mut nvs);
    let mut nvs = reopen_nvs(nvs);
    let (reloaded, revision) = DeviceConfig::load_config(&mut nvs);
    assert_eq!(revision, NVS_CURRENT_REVISION);
    assert_same(&reloaded, &expected);
    let keys = nvs_entries(&mut nvs);
    for old in [
        R0_KEY_GAIN_P,
        R0_KEY_INT_LIM,
        R0_KEY_TC_OFFSET,
        R0_KEY_LID_SW,
        R0_KEY_WIFI_MODE,
        R0_KEYS_NTC.r0,
        R0_KEYS_PROBE[1].beta,
    ] {
        assert!(
            !keys.iter().any(|(_, key)| key == old.as_str()),
            "revision 0 key {} left behind: {keys:?}",
            old.as_str()
        );
    }
}

#[freefall_test::test]
fn an_unusable_stored_part_falls_back_to_its_own_default() {
    let mut nvs = blank_nvs();
    let config = custom_config();
    config.save_config(&mut nvs);
    // A negative integral limit, which would crash the control loop; a WiFi
    // password too short for WPA2; a hostname that is not a DNS label.
    write_f32_packed(&mut nvs, R1_KEY_GAIN_D_INT_LIM, [2.0, -1.0]);
    write_str(&mut nvs, R1_KEY_WIFI_PWD, "short");
    write_str(&mut nvs, R1_KEY_MDNS_HOSTNAME, "not a label");

    let mut nvs = reopen_nvs(nvs);
    let (loaded, _) = DeviceConfig::load_config(&mut nvs);
    let defaults = DeviceConfig::default();
    assert_same(
        &loaded,
        &DeviceConfig {
            pid_config: defaults.pid_config,
            wifi_config: defaults.wifi_config,
            mdns_hostname: defaults.mdns_hostname,
            ..config
        },
    );
}

#[freefall_test::test]
fn one_bad_thermistor_calibration_costs_only_that_sensor() {
    let mut nvs = blank_nvs();
    let config = custom_config();
    config.save_config(&mut nvs);
    let mut cals = [
        config.board_ntc_cal,
        config.probe_cal[0],
        config.probe_cal[1],
        config.probe_cal[2],
        config.probe_cal[3],
    ];
    cals[3].r0_ohm = 0.0; // probe 2
    r1_write_thermistor_cals(&mut nvs, &cals);

    let (loaded, _) = DeviceConfig::load_config(&mut nvs);
    let mut expected_probes = config.probe_cal;
    expected_probes[2] = DeviceConfig::default().probe_cal[2];
    assert_same(
        &loaded,
        &DeviceConfig { probe_cal: expected_probes, ..config },
    );
}

#[freefall_test::test]
fn malformed_thermocouple_calibration_falls_back_to_the_default() {
    let defaults = DeviceConfig::default();
    let mut nvs = blank_nvs();
    custom_config().save_config(&mut nvs);

    // A blob that is not a whole number of points: the default curve.
    nvs.set::<&[u8]>(NAMESPACE, R1_KEY_TC_CAL_CURVE, &[0u8; 7])
        .unwrap();
    let (loaded, _) = DeviceConfig::load_config(&mut nvs);
    assert_same(
        &loaded,
        &DeviceConfig {
            thermocouple_cal: ThermocoupleCalibration {
                cal_curve: defaults.thermocouple_cal.cal_curve.clone(),
                ..custom_config().thermocouple_cal
            },
            ..custom_config()
        },
    );

    // A curve out of order: no part of it can be trusted.
    let mut curve = Vec::new();
    for (temp_c, offset_c) in [(200.0f32, 0.0f32), (100.0, 5.0)] {
        curve.extend_from_slice(&temp_c.to_le_bytes());
        curve.extend_from_slice(&offset_c.to_le_bytes());
    }
    nvs.set::<&[u8]>(NAMESPACE, R1_KEY_TC_CAL_CURVE, &curve)
        .unwrap();
    let (loaded, _) = DeviceConfig::load_config(&mut nvs);
    assert_same(
        &loaded,
        &DeviceConfig { thermocouple_cal: defaults.thermocouple_cal.clone(), ..custom_config() },
    );
}

/// esp-nvs panics when a primitive is written over a key that holds a string
/// or blob; the save path has to clear such a key first.
#[freefall_test::test]
fn saving_over_a_key_of_another_type_does_not_panic() {
    let mut nvs = blank_nvs();
    for key in [
        R1_KEY_FLAGS,
        R1_KEY_GAIN_P_I,
        R1_KEY_FB_COMBINE,
        KEY_IDENTITY,
    ] {
        nvs.set(NAMESPACE, key, "a string, not a number").unwrap();
    }
    custom_config().save_config(&mut nvs);
    let mut nvs = reopen_nvs(nvs);
    let (loaded, revision) = DeviceConfig::load_config(&mut nvs);
    assert_eq!(revision, NVS_CURRENT_REVISION);
    assert_same(&loaded, &custom_config());
}

/// The stock MasterBuilt firmware's NVS contents: its settings in the
/// `storage` namespace, and namespaces of housekeeping data.
fn write_factory_firmware_nvs(nvs: &mut FlashNvs, ssid: &[u8], password: &[u8]) {
    let storage = MIGRATION_NAMESPACE;
    // Thermocouple offset, in whole degrees F.
    nvs.set::<i16>(storage, &Key::from_str("Seset"), 9).unwrap();
    // Probe 2 offset, in whole degrees F.
    nvs.set::<i16>(storage, &Key::from_str("ofet2"), -18)
        .unwrap();
    // WiFi credentials, as NUL-padded blobs.
    let padded = |s: &[u8]| {
        let mut blob = s.to_vec();
        blob.resize(64, 0);
        blob
    };
    nvs.set::<&[u8]>(storage, &Key::from_str("xssid"), &padded(ssid))
        .unwrap();
    nvs.set::<&[u8]>(storage, &Key::from_str("xpwd"), &padded(password))
        .unwrap();
    nvs.set::<u8>(&Key::from_str("misc"), &Key::from_str("log"), 1)
        .unwrap();
    nvs.set::<u8>(&Key::from_str("phy"), &Key::from_str("cal_version"), 1)
        .unwrap();
    nvs.set::<u8>(
        &Key::from_str("nvs.net80211"),
        &Key::from_str("sta.ssid"),
        1,
    )
    .unwrap();
}

#[freefall_test::test]
fn factory_firmware_settings_are_imported() {
    let mut nvs = blank_nvs();
    write_factory_firmware_nvs(&mut nvs, b"HomeNet", b"correct horse");
    let mut nvs = reopen_nvs(nvs);
    DeviceConfig::initialize(&mut nvs);

    let defaults = DeviceConfig::default();
    let config = device_config();
    // 9 F is 5 C.
    assert_eq!(config.thermocouple_cal.offset, 5.0);
    assert_eq!(
        config.thermocouple_cal.scale,
        defaults.thermocouple_cal.scale
    );
    // Only probe 2 had an offset.
    for probe in [0, 2, 3] {
        assert_eq!(
            fields(&DeviceConfig { probe_cal: [config.probe_cal[probe]; 4], ..defaults.clone() }),
            fields(&DeviceConfig { probe_cal: [defaults.probe_cal[probe]; 4], ..defaults.clone() }),
            "probe {probe} calibration changed"
        );
    }
    assert!(
        config.probe_cal[1].t0_c != defaults.probe_cal[1].t0_c
            || config.probe_cal[1].beta != defaults.probe_cal[1].beta,
        "probe 2 offset not applied"
    );
    assert!(config.wifi_config.mode == WifiMode::Station);
    assert_eq!(config.wifi_config.ssid.as_str(), "HomeNet");
    assert_eq!(config.wifi_config.password.as_str(), "correct horse");

    // The settings stay, for rolling back to the factory firmware; the
    // housekeeping entries go; ours are saved.
    let mut nvs = reopen_nvs(nvs);
    let keys = nvs_entries(&mut nvs);
    for kept in ["Seset", "ofet2", "xssid", "xpwd"] {
        assert!(
            keys.contains(&("storage".into(), kept.into())),
            "{kept} removed: {keys:?}"
        );
    }
    for gone in ["misc", "phy", "nvs.net80211"] {
        assert!(
            !keys.iter().any(|(ns, _)| ns == gone),
            "{gone} left: {keys:?}"
        );
    }
    assert!(keys.iter().any(|(ns, _)| ns == "freefall"), "{keys:?}");
    assert_same(&DeviceConfig::load_config(&mut nvs).0, &config);
}

#[freefall_test::test]
fn unusable_factory_firmware_wifi_is_ignored() {
    for (ssid, password) in [
        (&b""[..], &b"correct horse"[..]),
        (b"HomeNet", b""),
        (b"HomeNet", b"short"),
        (b"HomeNet", b"\xff\xfe not utf-8"),
    ] {
        let mut nvs = blank_nvs();
        write_factory_firmware_nvs(&mut nvs, ssid, password);
        let config = DeviceConfig::migrate_config(&mut nvs);
        assert!(
            config.wifi_config.mode == WifiMode::AccessPoint
                && config.wifi_config.ssid == DeviceConfig::default().wifi_config.ssid,
            "adopted SSID {:?}, password {:?}",
            String::from_utf8_lossy(ssid),
            String::from_utf8_lossy(password)
        );
    }
}

/// Temperature, by the Beta model, of a thermistor at `r_ohm`.
fn beta_temp_c(cal: &ThermistorCalibration, r_ohm: f32) -> f32 {
    1.0 / (1.0 / (cal.t0_c + 273.15) + logf(r_ohm / cal.r0_ohm) / cal.beta) - 273.15
}

/// Resistance, by the Beta model, of a thermistor at `temp_c`.
fn beta_resistance(cal: &ThermistorCalibration, temp_c: f32) -> f32 {
    cal.r0_ohm * expf(cal.beta * (1.0 / (temp_c + 273.15) - 1.0 / (cal.t0_c + 273.15)))
}

#[freefall_test::test]
fn a_flat_offset_folded_into_a_thermistor_shifts_its_readings() {
    let cal = DeviceConfig::default().probe_cal[0];
    let same = apply_temp_offset_to_thermistor_cal(cal, 0.0);
    assert_eq!(
        (same.t0_c, same.r0_ohm, same.beta),
        (cal.t0_c, cal.r0_ohm, cal.beta)
    );

    for offset_c in [-10.0, 5.0] {
        let shifted = apply_temp_offset_to_thermistor_cal(cal, offset_c);
        assert_eq!(shifted.r0_ohm, cal.r0_ohm);
        // Exact at the two points the fit goes through, and close between
        // and around them, over the range probes are used in.
        for (temp_c, tolerance) in [
            (25.0, 0.01),
            (100.0, 0.01),
            (60.0, 0.5),
            (0.0, 1.0),
            (150.0, 1.0),
        ] {
            let reading = beta_temp_c(&shifted, beta_resistance(&cal, temp_c));
            assert!(
                (reading - (temp_c + offset_c)).abs() <= tolerance,
                "offset {offset_c}: {temp_c} C reads {reading}"
            );
        }
    }
}

#[freefall_test::test]
fn broker_settings_round_trip_and_bad_ones_fall_back() {
    let mut nvs = blank_nvs();
    let mut config = DeviceConfig::default();
    config.mqtt = MqttBroker::new("10.0.0.2", 1883, "u", "p").unwrap();
    config.save_config(&mut nvs);
    let mut nvs = reopen_nvs(nvs);
    let (loaded, _) = DeviceConfig::load_config(&mut nvs);
    assert!(loaded.mqtt == config.mqtt);

    // A .local mDNS hostname round-trips cleanly too.
    config.mqtt = MqttBroker::new("homeassistant.local", 1883, "u", "p").unwrap();
    config.save_config(&mut nvs);
    let mut nvs = reopen_nvs(nvs);
    let (loaded, _) = DeviceConfig::load_config(&mut nvs);
    assert!(loaded.mqtt == config.mqtt);

    // A host that is neither IPv4 nor a .local name is unusable: back to the default.
    write_str(&mut nvs, R1_KEY_MQTT_HOST, "not a host");
    let mut nvs = reopen_nvs(nvs);
    let (loaded, _) = DeviceConfig::load_config(&mut nvs);
    assert!(loaded.mqtt == MqttBroker::default());
}
