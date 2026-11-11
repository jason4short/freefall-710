//! System tests of the Gravity XT's front panel: the TFT, its buttons and
//! the door switches.
//!
//! Screen positions and colours are those `ui/gravity_xt/render.rs` draws
//! with.

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::pixelcolor::raw::{RawData, RawU16};
use freefall_sim_kernel::{Config, Duration, Sim};

use super::{DeviceConfig, degrees_f_to_c, press_btn, setup_sim, tb, tb::Button, tb::Screen};

/// An area of the screen: x, y, width, height.
type Area = (usize, usize, usize, usize);

/// The whole screen.
const FULL_SCREEN: Area = (0, 0, 480, 320);
/// Where the title of the main value is drawn.
const HEADER_PANEL: Area = (129, 4, 347, 28);
/// Where the main value is drawn.
const VALUE_PANEL: Area = (129, 36, 347, 252);
/// Where notifications are drawn.
const NOTIFICATION_PANEL: Area = (129, 292, 282, 24);

/// Where the side panels (Timer, Temp, Probe 1 to 4) are drawn.
fn side_panel(index: usize) -> Area {
    (0, 4 + index * 53, 125, 47)
}

const fn rgb565_from_hex(rgb: u32) -> Rgb565 {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    Rgb565::new(
        ((r * 31 + 127) / 255) as u8,
        ((g * 63 + 127) / 255) as u8,
        ((b * 31 + 127) / 255) as u8,
    )
}

const SURFACE_HIGHLIGHT: Rgb565 = rgb565_from_hex(0x222a35);
const ACCENT_COLOR: Rgb565 = rgb565_from_hex(0x58a6ff);
const VALUE_COLOR: Rgb565 = rgb565_from_hex(0x3fb950);
const ALERT_COLOR: Rgb565 = rgb565_from_hex(0xb93f3f);

/// Whether any pixel of `area` is `color`.
fn shows(screen: &Screen, (x, y, width, height): Area, color: Rgb565) -> bool {
    let color = RawU16::from(color).into_inner();
    screen
        .region(x, y, width, height)
        .any(|pixel| pixel == color)
}

/// Whether every pixel of `area` is black.
fn blank(screen: &Screen, (x, y, width, height): Area) -> bool {
    screen.region(x, y, width, height).all(|pixel| pixel == 0)
}

/// The pixels of `area`, to compare what two screens show there.
fn pixels(screen: &Screen, (x, y, width, height): Area) -> Vec<u16> {
    screen.region(x, y, width, height).collect()
}

fn screen(tb: &tb::TestBench) -> Screen {
    tb.screen().expect("the TFT shows nothing")
}

/// Whether the notification area shows a notification.
fn notifying(tb: &tb::TestBench) -> bool {
    shows(&screen(tb), NOTIFICATION_PANEL, ALERT_COLOR)
}

/// What the notification area shows.
fn notification(tb: &tb::TestBench) -> Vec<u16> {
    pixels(&screen(tb), NOTIFICATION_PANEL)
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
fn off_shows_nothing() {
    let (mut sim, tb) = setup_sim(Config::default(), None);
    sim.run_for(Duration::from_secs(2));

    assert!(!tb.backlight_on());
    assert!(
        blank(&screen(&tb), FULL_SCREEN),
        "something drawn while off"
    );
}

#[freefall_test::test]
fn power_lights_the_backlight_and_shows_the_grill_temperature() {
    let (mut sim, mut tb) = power_on();
    assert!(tb.backlight_on());
    let on = screen(&tb);
    assert!(shows(&on, HEADER_PANEL, ACCENT_COLOR), "no header shown");
    assert!(shows(&on, VALUE_PANEL, VALUE_COLOR), "no value shown");
    assert!(
        shows(&on, side_panel(1), SURFACE_HIGHLIGHT),
        "Temp not selected"
    );
    for panel in [0, 2, 3, 4, 5] {
        assert!(
            !shows(&on, side_panel(panel), SURFACE_HIGHLIGHT),
            "side panel {panel} is selected"
        );
    }

    // A different temperature draws a different value.
    tb.set_thermocouple_c(Some(150.0));
    sim.run_for(Duration::from_secs(3));
    assert_ne!(
        pixels(&on, VALUE_PANEL),
        pixels(&screen(&tb), VALUE_PANEL),
        "the value did not change"
    );
}

#[freefall_test::test]
fn open_doors_show_notifications() {
    let (mut sim, mut tb) = power_on();
    assert!(!notifying(&tb), "notification shown with the doors closed");

    tb.set_hopper_lid_open(true);
    sim.run_for(Duration::from_secs(1));
    assert!(notifying(&tb), "hopper lid open");
    let hopper_lid = notification(&tb);

    tb.set_hopper_lid_open(false);
    tb.set_ash_door_open(true);
    sim.run_for(Duration::from_secs(1));
    assert!(notifying(&tb), "ash door open");
    let ash_door = notification(&tb);
    assert_ne!(
        hopper_lid, ash_door,
        "both doors show the same notification"
    );

    // With both open, the notification area cycles between them.
    tb.set_hopper_lid_open(true);
    let (mut seen_hopper_lid, mut seen_ash_door) = (false, false);
    for _ in 0..24 {
        sim.run_for(Duration::from_millis(250));
        let shown = notification(&tb);
        assert!(
            shown == hopper_lid || shown == ash_door,
            "something other than the doors shown"
        );
        seen_hopper_lid |= shown == hopper_lid;
        seen_ash_door |= shown == ash_door;
    }
    assert!(seen_hopper_lid && seen_ash_door, "doors not cycled through");

    tb.set_hopper_lid_open(false);
    tb.set_ash_door_open(false);
    sim.run_for(Duration::from_secs(1));
    assert!(!notifying(&tb), "both doors closed");
}

#[freefall_test::test]
fn unplugged_thermocouple_shows_a_notification() {
    let (mut sim, mut tb) = power_on();
    assert!(!notifying(&tb));

    tb.set_thermocouple_c(None);
    sim.run_for(Duration::from_secs(3));
    assert!(notifying(&tb), "thermocouple unplugged");

    tb.set_thermocouple_c(Some(25.0));
    sim.run_for(Duration::from_secs(3));
    assert!(!notifying(&tb), "thermocouple plugged back in");
}

#[freefall_test::test]
fn expired_timer_shows_a_notification_until_dismissed() {
    let (mut sim, mut tb) = power_on();

    // Set a one minute timer.
    press_btn(&mut sim, &mut tb, Button::Timer);
    tb.turn_knob(1, Duration::from_millis(500));
    sim.run_for(Duration::from_secs(1));
    press_btn(&mut sim, &mut tb, Button::Timer);

    sim.run_for(Duration::from_secs(50));
    assert!(
        !notifying(&tb),
        "notification shown before the timer expired"
    );

    sim.run_for(Duration::from_secs(15));
    assert!(notifying(&tb), "timer expired");

    press_btn(&mut sim, &mut tb, Button::Power);
    sim.run_for(Duration::from_secs(1));
    assert!(!notifying(&tb), "timer alarm dismissed");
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
