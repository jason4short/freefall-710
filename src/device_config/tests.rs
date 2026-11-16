//! The checked constructors: what a configuration may hold.

use super::*;

/// A curve point.
fn point(temp_c: f32, offset_c: f32) -> ThermistorCalCurvePoint {
    ThermistorCalCurvePoint { temp_c, offset_c }
}

#[freefall_test::test]
fn default_config_passes_every_check() {
    let config = DeviceConfig::default();
    let pid = config.pid_config;
    assert!(
        PIDConfig::new(
            pid.gain_p,
            pid.gain_i,
            pid.gain_d,
            pid.integral_limit,
            pid.ff_gain,
            pid.ff_offset
        )
        .is_ok()
    );
    for cal in core::iter::once(config.board_ntc_cal).chain(config.probe_cal) {
        assert!(ThermistorCalibration::new(cal.t0_c, cal.r0_ohm, cal.beta).is_ok());
    }
    let tc = &config.thermocouple_cal;
    assert!(ThermocoupleCalibration::new(tc.scale, tc.offset, &tc.cal_curve).is_ok());
    let fb = config.feedback_source;
    assert!(FeedbackSourceConfig::new(fb.thermocouple, fb.probe, fb.combine).is_ok());
    let wifi = config.wifi_config;
    assert!(WifiConfig::new(wifi.mode, wifi.ssid.as_str(), wifi.password.as_str()).is_ok());
    assert!(mdns_hostname(config.mdns_hostname.as_str()).is_ok());
}

#[freefall_test::test]
fn pid_refuses_non_finite_values_and_negative_integral_limit() {
    let ok = |p, i, d, lim, ffg, ffo| PIDConfig::new(p, i, d, lim, ffg, ffo).is_ok();
    assert!(ok(5.0, 0.5, 1.0, 100.0, 0.01, 2.0));
    // Any finite gain is the user's choice, however extreme.
    assert!(ok(1e30, -1e30, 1e30, 0.0, -1e30, 1e30));

    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(!ok(bad, 0.5, 1.0, 100.0, 0.01, 2.0), "gain_p {bad}");
        assert!(!ok(5.0, bad, 1.0, 100.0, 0.01, 2.0), "gain_i {bad}");
        assert!(!ok(5.0, 0.5, bad, 100.0, 0.01, 2.0), "gain_d {bad}");
        assert!(!ok(5.0, 0.5, 1.0, bad, 0.01, 2.0), "integral_limit {bad}");
        assert!(!ok(5.0, 0.5, 1.0, 100.0, bad, 2.0), "ff_gain {bad}");
        assert!(!ok(5.0, 0.5, 1.0, 100.0, 0.01, bad), "ff_offset {bad}");
    }
    // The integrator is clamped to +/- the limit, which panics if negative.
    assert!(!ok(5.0, 0.5, 1.0, -1.0, 0.01, 2.0));
    assert!(ok(5.0, 0.5, 1.0, 0.0, 0.01, 2.0));
}

#[freefall_test::test]
fn thermistor_refuses_values_with_no_physical_meaning() {
    let ok = |t0, r0, beta| ThermistorCalibration::new(t0, r0, beta).is_ok();
    assert!(ok(25.0, 230795.0, 4331.0));
    // A PTC thermistor has a negative beta.
    assert!(ok(25.0, 1000.0, -4331.0));

    let refused = [
        ("t0 at absolute zero", (-273.15, 230795.0, 4331.0)),
        ("t0 below absolute zero", (-300.0, 230795.0, 4331.0)),
        ("r0 zero", (25.0, 0.0, 4331.0)),
        ("r0 negative", (25.0, -230795.0, 4331.0)),
        ("beta zero", (25.0, 230795.0, 0.0)),
        ("t0 NaN", (f32::NAN, 230795.0, 4331.0)),
        ("r0 infinite", (25.0, f32::INFINITY, 4331.0)),
        ("beta NaN", (25.0, 230795.0, f32::NAN)),
    ];
    for (what, (t0, r0, beta)) in refused {
        assert!(!ok(t0, r0, beta), "accepted {what}");
    }
}

#[freefall_test::test]
fn thermocouple_curve_must_be_finite_increasing_and_short() {
    let ok = |scale, offset, curve: &[ThermistorCalCurvePoint]| {
        ThermocoupleCalibration::new(scale, offset, curve).is_ok()
    };
    assert!(ok(0.002, 0.0, &[]), "an empty curve is no correction");
    assert!(ok(0.002, -3.0, &[point(10.0, 0.0), point(100.0, 5.0)]));

    assert!(!ok(f32::NAN, 0.0, &[]), "scale NaN");
    assert!(!ok(0.002, f32::INFINITY, &[]), "offset infinite");
    assert!(
        !ok(0.002, 0.0, &[point(10.0, f32::NAN)]),
        "curve offset NaN"
    );
    assert!(
        !ok(0.002, 0.0, &[point(100.0, 0.0), point(10.0, 5.0)]),
        "decreasing curve"
    );
    assert!(
        !ok(0.002, 0.0, &[point(10.0, 0.0), point(10.0, 5.0)]),
        "repeated temperature"
    );

    let curve: Vec<_> = (0..16).map(|i| point(i as f32 * 10.0, 0.0)).collect();
    assert!(ok(0.002, 0.0, &curve), "16 points");
    let curve: Vec<_> = (0..17).map(|i| point(i as f32 * 10.0, 0.0)).collect();
    assert!(!ok(0.002, 0.0, &curve), "17 points");
}

#[freefall_test::test]
fn feedback_needs_at_least_one_source() {
    use FeedbackCombine::*;
    assert!(FeedbackSourceConfig::new(false, [false; 4], Average).is_err());
    assert!(FeedbackSourceConfig::new(true, [false; 4], Median).is_ok());
    assert!(FeedbackSourceConfig::new(false, [false, false, true, false], Midrange).is_ok());
}

#[freefall_test::test]
fn wifi_ssid_and_password_lengths() {
    let ok =
        |ssid: &str, password: &str| WifiConfig::new(WifiMode::Station, ssid, password).is_ok();
    assert!(ok("HomeNet", "correct horse"));

    // SSID: 1 to 32 bytes.
    assert!(!ok("", "correct horse"), "empty SSID");
    assert!(ok("s", "correct horse"));
    assert!(ok(&"s".repeat(32), "correct horse"));
    assert!(!ok(&"s".repeat(33), "correct horse"), "33 byte SSID");

    // A WPA2 passphrase:0 or 8 to 63 characters.
    assert!(ok("HomeNet", ""), "empty password");
    assert!(!ok("HomeNet", &"p".repeat(1)), "1 character password");
    assert!(!ok("HomeNet", &"p".repeat(7)), "7 character password");
    assert!(ok("HomeNet", &"p".repeat(8)));
    assert!(ok("HomeNet", &"p".repeat(63)));
    assert!(!ok("HomeNet", &"p".repeat(64)), "64 character password");

    let config = WifiConfig::new(WifiMode::AccessPoint, "HomeNet", "correct horse").unwrap();
    assert!(config.mode == WifiMode::AccessPoint);
    assert_eq!(config.ssid.as_str(), "HomeNet");
    assert_eq!(config.password.as_str(), "correct horse");
}

/// The hostname becomes the single label `<hostname>.local`.
#[freefall_test::test]
fn mdns_hostname_must_be_one_dns_label() {
    assert_eq!(
        mdns_hostname("freefall800").unwrap().as_str(),
        "freefall800"
    );
    assert!(mdns_hostname("Grill-2").is_ok());
    assert!(mdns_hostname(&"h".repeat(63)).is_ok());

    for bad in [
        "",
        "my grill",
        "grill.kitchen",
        "grill\n",
        "-grill",
        "grill_1",
        "grillé",
    ] {
        assert!(mdns_hostname(bad).is_err(), "accepted {bad:?}");
    }
    assert!(mdns_hostname(&"h".repeat(64)).is_err(), "64 characters");
}

/// The error message, and DNS, allow a label of a single character.
#[freefall_test::test]
fn mdns_hostname_of_one_character_is_accepted() {
    assert!(mdns_hostname("g").is_ok());
}

#[freefall_test::test]
fn fixed_str_holds_up_to_its_capacity() {
    let s = FixedStr::<4>::try_from("abcd").unwrap();
    assert_eq!(s.as_str(), "abcd");
    assert_eq!(s.len(), 4);
    assert!(FixedStr::<4>::try_from("abcde").is_err());
    // Capacity counts bytes, not characters.
    assert!(FixedStr::<4>::try_from("ééé").is_err());

    let empty = FixedStr::<4>::try_from("").unwrap();
    assert_eq!(empty.as_str(), "");
    assert_eq!(String::from(s), "abcd");
}

#[freefall_test::test]
fn fixed_str_equality_ignores_unused_capacity() {
    let a = FixedStr::<8>::try_from("ab").unwrap();
    let mut b = FixedStr::<8>::try_from("ab").unwrap();
    // Leftover bytes past the length (as after a shorter value is copied in)
    // are not part of the string.
    b.buf[5] = b'x';
    assert!(a == b);
    assert!(a != FixedStr::<8>::try_from("abc").unwrap());
}
