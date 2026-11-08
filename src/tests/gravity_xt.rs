//! System tests of the Gravity XT's front panel: the TFT, its buttons and
//! the door switches.
//!
//! Screen positions and colours are those `ui/gravity_xt/render.rs` draws
//! with.

use embedded_graphics::pixelcolor::raw::{RawData, RawU16};
use embedded_graphics::pixelcolor::{Rgb565, RgbColor, WebColors};
use freefall_sim_kernel::{Config, Duration, Sim};

use super::{DeviceConfig, degrees_f_to_c, press_btn, setup_sim, tb, tb::Button, tb::Screen};

/// Where the main value is drawn.
const VALUE_AREA: (usize, usize, usize, usize) = (0, 64, 480, 192);
/// Where the door indicator is drawn.
const DOOR_LABEL: (usize, usize, usize, usize) = (0, 8, 120, 48);
/// Where the select labels (TEMP, TIME, P1 to P4) are drawn.
fn select_label(index: usize) -> (usize, usize, usize, usize) {
    (index * 80, 264, 80, 48)
}

const VALUE_COLOR: Rgb565 = Rgb565::WHITE;
const STATUS_COLOR: Rgb565 = Rgb565::CSS_ORANGE;
const SELECTED_COLOR: Rgb565 = Rgb565::WHITE;
const UNSELECTED_COLOR: Rgb565 = Rgb565::new(6, 12, 6);

/// Whether any pixel of `area` is `color`.
fn shows(
    screen: &Screen,
    (x, y, width, height): (usize, usize, usize, usize),
    color: Rgb565,
) -> bool {
    let color = RawU16::from(color).into_inner();
    screen
        .region(x, y, width, height)
        .any(|pixel| pixel == color)
}

/// Whether every pixel of `area` is the background.
fn blank(screen: &Screen, (x, y, width, height): (usize, usize, usize, usize)) -> bool {
    screen.region(x, y, width, height).all(|pixel| pixel == 0)
}

fn screen(tb: &tb::TestBench) -> Screen {
    tb.screen().expect("the TFT shows nothing")
}

/// Boots with the default configuration and presses Power.
fn power_on() -> (Sim, tb::TestBench) {
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&DeviceConfig::default()));
    sim.run_for(Duration::from_secs(1));
    press_btn(&mut sim, &mut tb, Button::Power);
    sim.run_for(Duration::from_secs(1));
    (sim, tb)
}

#[freefall_test::test]
fn tft_set_up_as_the_factory_firmware_does() {
    let (mut sim, tb) = setup_sim(Config::default(), None);
    sim.run_for(Duration::from_secs(2));

    let tft = tb.tft.lock().unwrap();
    assert!(
        tft.awake() && tft.display_on(),
        "TFT not woken and turned on"
    );
    assert!(tft.inverted());
    assert_eq!(tft.memory_access_control(), 0xE8);
    assert_eq!(tft.pixel_format(), 0x55);
}

#[freefall_test::test]
fn off_shows_only_dimmed_labels() {
    let (mut sim, tb) = setup_sim(Config::default(), None);
    sim.run_for(Duration::from_secs(2));

    assert!(!tb.backlight_on());
    let screen = screen(&tb);
    assert!(blank(&screen, VALUE_AREA), "a value is shown while off");
    assert!(
        blank(&screen, DOOR_LABEL),
        "the door indicator is shown while off"
    );
    for label in 0..6 {
        assert!(
            shows(&screen, select_label(label), UNSELECTED_COLOR),
            "select label {label} is not drawn dimmed"
        );
    }
}

#[freefall_test::test]
fn power_lights_the_backlight_and_shows_the_grill_temperature() {
    let (mut sim, mut tb) = power_on();
    assert!(tb.backlight_on());
    let on = screen(&tb);
    assert!(shows(&on, VALUE_AREA, VALUE_COLOR), "no value shown");
    assert!(
        shows(&on, select_label(0), SELECTED_COLOR),
        "TEMP not selected"
    );
    for label in 1..6 {
        assert!(
            !shows(&on, select_label(label), SELECTED_COLOR),
            "select label {label} is selected"
        );
    }

    // A different temperature draws a different value.
    tb.set_thermocouple_c(Some(150.0));
    sim.run_for(Duration::from_secs(3));
    let hotter = screen(&tb);
    let value = |screen: &Screen| {
        let (x, y, width, height) = VALUE_AREA;
        screen.region(x, y, width, height).collect::<Vec<_>>()
    };
    assert_ne!(value(&on), value(&hotter), "the value did not change");
}

#[freefall_test::test]
fn open_doors_show_the_door_indicator() {
    let (mut sim, mut tb) = power_on();
    assert!(!shows(&screen(&tb), DOOR_LABEL, STATUS_COLOR));

    tb.set_hopper_lid_open(true);
    sim.run_for(Duration::from_secs(1));
    assert!(
        shows(&screen(&tb), DOOR_LABEL, STATUS_COLOR),
        "hopper lid open"
    );

    tb.set_hopper_lid_open(false);
    tb.set_ash_door_open(true);
    sim.run_for(Duration::from_secs(1));
    assert!(
        shows(&screen(&tb), DOOR_LABEL, STATUS_COLOR),
        "ash door open"
    );

    tb.set_ash_door_open(false);
    sim.run_for(Duration::from_secs(1));
    assert!(blank(&screen(&tb), DOOR_LABEL), "both doors closed");
}

#[freefall_test::test]
fn fan_follows_set_temp_and_doors() {
    let (mut sim, mut tb) = power_on();

    // Powered on with no set temperature, the fan stays off
    sim.run_for(Duration::from_secs(3));
    assert_eq!(tb.fan_duty(), 0.0, "fan ran with no set temperature");

    // Set the grill to its default starting target, 250 F
    press_btn(&mut sim, &mut tb, Button::Temp);
    press_btn(&mut sim, &mut tb, Button::Temp);

    // Far below the target, the fan runs flat out
    sim.run_for(Duration::from_secs(3));
    assert_eq!(tb.fan_duty(), 1.0);

    // Opening either door, or both, stops the fan; closing them starts it again
    for (hopper_lid_open, ash_door_open) in [(true, false), (false, true), (true, true)] {
        tb.set_hopper_lid_open(hopper_lid_open);
        tb.set_ash_door_open(ash_door_open);
        sim.run_for(Duration::from_secs(3));
        assert_eq!(
            tb.fan_duty(),
            0.0,
            "fan ran with hopper lid open {hopper_lid_open}, ash door open {ash_door_open}"
        );
        tb.set_hopper_lid_open(false);
        tb.set_ash_door_open(false);
        sim.run_for(Duration::from_secs(3));
        assert_eq!(
            tb.fan_duty(),
            1.0,
            "fan did not restart with the doors closed"
        );
    }

    // Well above the target, the fan stops
    tb.set_thermocouple_c(Some(degrees_f_to_c(400.0)));
    sim.run_for(Duration::from_secs(5));
    assert_eq!(tb.fan_duty(), 0.0, "fan ran above the set temperature");
}
