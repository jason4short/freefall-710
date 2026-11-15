//! System tests of the Gravity 800 and 1150's front panel: the segment LCD,
//! its buttons and the lid switch.

use freefall_sim_kernel::{Config, Duration, Sim};

use super::{
    DeviceConfig, assert_near, degrees_c_to_f, degrees_f_to_c, device_state, hold_btn, press_btn,
    setup_sim,
};
use super::{read_device_config, tb, tb::Button, tb::TestBench};
use crate::DoorState;
use crate::device_config::TemperatureUnit;

/// Samples the buzzer every 100 ms for `duration`: how many samples found it
/// sounding, and how many found it silent.
fn sample_buzzer(sim: &mut Sim, tb: &TestBench, duration: Duration) -> (usize, usize) {
    let samples = duration.as_millis() / 100;
    let sounding = (0..samples)
        .filter(|_| {
            sim.run_for(Duration::from_millis(100));
            match tb.buzzer_frequency_hz() {
                Some(frequency_hz) => {
                    assert_eq!(frequency_hz, 4000);
                    true
                }
                None => false,
            }
        })
        .count();
    (sounding, samples as usize - sounding)
}

/// The number the display shows.
#[track_caller]
fn shown_number(tb: &TestBench) -> u16 {
    let text = tb.display_state().text();
    text.trim()
        .parse()
        .unwrap_or_else(|_| panic!("display shows {text:?}, not a number"))
}

/// The display shows `temp`, truncated to whole degrees. A reading on the
/// edge of a degree may show the one below.
#[track_caller]
fn assert_shows_temp(tb: &TestBench, temp: f32) {
    let expected = temp.floor() as u16;
    let shown = shown_number(tb);
    assert!(
        shown == expected || shown + 1 == expected,
        "display shows {shown}, expected {expected} or {}",
        expected.saturating_sub(1)
    );
}

/// Powers on and sets the grill to its default starting target, 250 F.
fn start_cook(sim: &mut Sim, tb: &mut TestBench) {
    sim.run_for(Duration::from_secs(1));
    press_btn(sim, tb, Button::Enter);
    press_btn(sim, tb, Button::Temp);
    assert_eq!(shown_number(tb), 250);
    press_btn(sim, tb, Button::Enter);
}

#[freefall_test::test]
fn power_on_show_temps() {
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&DeviceConfig::default()));
    sim.run_for(Duration::from_secs(1));

    // Set non-default temperatures
    tb.set_thermocouple_c(Some(0.0));
    tb.set_probe_c(0, Some(60.0));
    tb.set_probe_c(1, Some(70.0));
    tb.set_probe_c(2, Some(80.0));
    tb.set_probe_c(3, Some(90.0));
    // Long enough for the firmware to read them.
    sim.run_for(Duration::from_secs(1));

    assert!(!tb.backlight_on());

    // Power on
    press_btn(&mut sim, &mut tb, Button::Enter);
    assert!(tb.backlight_on());

    // Display should initially start out showing the thermocouple value
    assert_shows_temp(&tb, degrees_c_to_f(tb.thermocouple_c().unwrap()));
    assert!(tb.display_state().indicators.temp);

    // Rotate the knob through the probes
    for probe in 0..4usize {
        tb.turn_knob(1, Duration::from_millis(500));
        sim.run_for(Duration::from_secs(1));
        assert_shows_temp(&tb, degrees_c_to_f(tb.probe_c(probe).unwrap()));
        assert!(tb.display_state().indicators.probe[probe]);
    }

    // One more turn and we should be back at the thermocouple display
    tb.turn_knob(1, Duration::from_millis(500));
    sim.run_for(Duration::from_secs(1));
    assert_shows_temp(&tb, degrees_c_to_f(tb.thermocouple_c().unwrap()));
    assert!(tb.display_state().indicators.temp);

    let log = esp_println::sim::lines().join("\n");
    assert!(
        log.contains("firmware initialized!"),
        "boot did not complete:\n{log}"
    );
}

#[freefall_test::test]
fn probe_alarm_sounds_buzzer() {
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&DeviceConfig::default()));
    tb.set_probe_c(0, Some(degrees_f_to_c(140.0)));
    sim.run_for(Duration::from_secs(1));
    press_btn(&mut sim, &mut tb, Button::Enter);

    // Set probe 0's target to 145 F: the editor starts at its current
    // reading, and each slow detent adds a degree.
    press_btn(&mut sim, &mut tb, Button::Probe);
    tb.turn_knob(5, Duration::from_millis(500));
    sim.run_for(Duration::from_secs(3));
    assert_eq!(shown_number(&tb), 145);
    assert!(tb.display_state().indicators.probe[0]);
    press_btn(&mut sim, &mut tb, Button::Enter);

    // Below the target, no alarm
    assert_eq!(
        sample_buzzer(&mut sim, &tb, Duration::from_secs(2)),
        (0, 20)
    );

    // Reaching the target sounds the alarm: beeping, 500 ms on and 500 ms off
    tb.set_probe_c(0, Some(degrees_f_to_c(150.0)));
    sim.run_for(Duration::from_secs(2));
    let (sounding, silent) = sample_buzzer(&mut sim, &tb, Duration::from_secs(4));
    assert!(
        (15..=25).contains(&sounding) && (15..=25).contains(&silent),
        "buzzer sounding in {sounding} of 40 samples, expected about half"
    );

    // Enter acknowledges the alarm, and the beeping stops
    press_btn(&mut sim, &mut tb, Button::Enter);
    sim.run_for(Duration::from_secs(1));
    assert_eq!(
        sample_buzzer(&mut sim, &tb, Duration::from_secs(2)),
        (0, 20)
    );
}

#[freefall_test::test]
fn fan_follows_set_temp_and_lid() {
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&DeviceConfig::default()));
    sim.run_for(Duration::from_secs(1));

    // Powered on with no set temperature, the fan stays off
    press_btn(&mut sim, &mut tb, Button::Enter);
    sim.run_for(Duration::from_secs(3));
    assert_eq!(tb.fan_duty(), 0.0, "fan ran with no set temperature");

    // Set the grill to its default starting target, 250 F
    press_btn(&mut sim, &mut tb, Button::Temp);
    assert_eq!(shown_number(&tb), 250);
    press_btn(&mut sim, &mut tb, Button::Enter);

    // Far below the target, the fan runs flat out
    sim.run_for(Duration::from_secs(3));
    assert_eq!(tb.fan_duty(), 1.0);

    // Opening the lid stops the fan, closing it starts it again
    tb.set_lid_open(true);
    sim.run_for(Duration::from_secs(3));
    assert_eq!(tb.fan_duty(), 0.0, "fan ran with the lid open");
    tb.set_lid_open(false);
    sim.run_for(Duration::from_secs(3));
    assert_eq!(tb.fan_duty(), 1.0);

    // Well above the target, the fan stops
    tb.set_thermocouple_c(Some(degrees_f_to_c(400.0)));
    sim.run_for(Duration::from_secs(5));
    assert_eq!(tb.fan_duty(), 0.0, "fan ran above the set temperature");
}

#[freefall_test::test]
fn fan_brings_fire_to_set_temp_and_holds_it() {
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&DeviceConfig::default()));
    let fire_config = tb::FireConfig::default();
    let holding_duty = fire_config.holding_duty();
    tb.set_fire_config(fire_config);
    tb.set_thermocouple_source(tb::TempSource::FireModel);
    // A probe left in the pit follows the fire too.
    tb.set_probe_c(0, Some(25.0));
    tb.set_probe_source(0, tb::TempSource::FireModel);
    start_cook(&mut sim, &mut tb);
    let set_c = degrees_f_to_c(250.0);

    // The fire heats up to the target...
    for minute in 1..=30 {
        sim.run_for(Duration::from_secs(60));
        println!(
            "{minute:2} min: {:6.1} C, fan {:3.0}%",
            tb.thermocouple_c().unwrap(),
            tb.fan_duty() * 100.0
        );
    }
    // ...and is held there, with the fan near the duty that holds the fire.
    for _ in 0..60 {
        sim.run_for(Duration::from_secs(5));
        assert_near(tb.thermocouple_c().unwrap(), set_c, 2.0, "fire (C)");
    }
    assert_eq!(tb.probe_c(0), tb.thermocouple_c());

    // The fan cycles every couple of minutes, so average it over several.
    let mut fan_duty = 0.0;
    for _ in 0..600 {
        sim.run_for(Duration::from_secs(1));
        fan_duty += tb.fan_duty() / 600.0;
    }
    assert_near(fan_duty, holding_duty, 0.03, "average fan duty");
}

#[freefall_test::test]
fn stored_config_loaded_at_boot() {
    let config = DeviceConfig { temp_unit: TemperatureUnit::Celsius, ..DeviceConfig::default() };
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&config));
    assert!(read_device_config(&tb.flash).unwrap().temp_unit == TemperatureUnit::Celsius);

    // The set temperature editor starts at its default in the stored unit:
    // 120 C, not 250 F
    sim.run_for(Duration::from_secs(1));
    press_btn(&mut sim, &mut tb, Button::Enter);
    press_btn(&mut sim, &mut tb, Button::Temp);
    assert_eq!(shown_number(&tb), 120);
}

#[freefall_test::test]
fn display_is_blank_until_powered_on() {
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&DeviceConfig::default()));
    sim.run_for(Duration::from_secs(2));

    // The controller is set up and running, showing nothing.
    {
        let display = tb.display.lock().unwrap();
        assert!(
            display.system_enabled() && display.lcd_on(),
            "LCD controller not set up"
        );
    }
    assert!(!device_state().power_on);
    assert!(!tb.backlight_on());
    assert_eq!(
        tb.display_state().segments,
        [0; 10],
        "display should be blank while off"
    );

    press_btn(&mut sim, &mut tb, Button::Enter);
    assert!(device_state().power_on);
    assert!(tb.backlight_on());
    assert_ne!(
        tb.display_state().segments,
        [0; 10],
        "display should show something once on"
    );

    // Holding Enter powers off again.
    hold_btn(&mut sim, &mut tb, Button::Enter);
    assert!(!device_state().power_on);
    assert!(!tb.backlight_on());
    assert_eq!(tb.display_state().segments, [0; 10]);
}

#[freefall_test::test]
fn setpoint_from_the_panel_reaches_the_device_and_knob_speed_scales_the_step() {
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&DeviceConfig::default()));
    sim.run_for(Duration::from_secs(1));
    press_btn(&mut sim, &mut tb, Button::Enter);

    // The editor starts at 250 F; ten slow clicks up, 1 F each.
    press_btn(&mut sim, &mut tb, Button::Temp);
    tb.turn_knob(10, Duration::from_millis(400));
    sim.run_for(Duration::from_secs(5));
    assert_eq!(shown_number(&tb), 260);
    press_btn(&mut sim, &mut tb, Button::Enter);
    let set_c = device_state().set_temp.expect("no setpoint");
    assert_near(set_c, degrees_f_to_c(260.0), 0.01, "setpoint (C)");

    // Back in the editor it starts at the setpoint. Four slow clicks down.
    press_btn(&mut sim, &mut tb, Button::Temp);
    assert_eq!(shown_number(&tb), 260);
    tb.turn_knob(-4, Duration::from_millis(400));
    sim.run_for(Duration::from_secs(3));
    assert_eq!(shown_number(&tb), 256);

    // A fast turn goes much further than as many slow clicks. The firmware
    // filters the click rate, so the steps grow over the first few clicks.
    tb.turn_knob(15, Duration::from_millis(20));
    sim.run_for(Duration::from_secs(1));
    let fast = shown_number(&tb);
    assert!(
        fast >= 256 + 100,
        "15 fast clicks only reached {fast} from 256"
    );
    press_btn(&mut sim, &mut tb, Button::Enter);
    let set_c = device_state().set_temp.unwrap();
    assert_near(set_c, degrees_f_to_c(fast as f32), 0.01, "setpoint (C)");
}

#[freefall_test::test]
fn lid_switch_reaches_the_device_and_lights_the_smoke_indicator() {
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&DeviceConfig::default()));
    sim.run_for(Duration::from_secs(1));
    press_btn(&mut sim, &mut tb, Button::Enter);
    assert!(device_state().lid_state == DoorState::Closed);
    assert!(!tb.display_state().indicators.smoke);

    tb.set_lid_open(true);
    sim.run_for(Duration::from_millis(500));
    assert!(device_state().lid_state == DoorState::Open);
    assert!(tb.display_state().indicators.smoke, "no lid indication");

    tb.set_lid_open(false);
    sim.run_for(Duration::from_millis(500));
    assert!(device_state().lid_state == DoorState::Closed);
    assert!(!tb.display_state().indicators.smoke);
}

#[freefall_test::test]
fn disabled_lid_switch_leaves_the_fan_running_with_the_lid_open() {
    let config = DeviceConfig { lid_switch_enable: false, ..DeviceConfig::default() };
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&config));
    start_cook(&mut sim, &mut tb);
    sim.run_for(Duration::from_secs(3));
    assert_eq!(tb.fan_duty(), 1.0);

    tb.set_lid_open(true);
    sim.run_for(Duration::from_secs(3));
    assert_eq!(
        tb.fan_duty(),
        1.0,
        "fan stopped for the lid with the switch disabled"
    );
}

#[freefall_test::test]
fn unplugged_thermocouple_shows_an_error() {
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&DeviceConfig::default()));
    sim.run_for(Duration::from_secs(1));
    press_btn(&mut sim, &mut tb, Button::Enter);
    tb.set_thermocouple_c(None);
    sim.run_for(Duration::from_secs(3));
    let display = tb.display_state();
    assert_eq!(display.text(), "ERR0");
    assert!(display.indicators.temp);

    tb.set_thermocouple_c(Some(degrees_f_to_c(100.0)));
    sim.run_for(Duration::from_secs(3));
    assert_shows_temp(&tb, 100.0);
}

#[freefall_test::test]
fn enter_on_the_idle_display_pauses_the_fan() {
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&DeviceConfig::default()));
    start_cook(&mut sim, &mut tb);
    sim.run_for(Duration::from_secs(3));
    assert_eq!(tb.fan_duty(), 1.0);

    press_btn(&mut sim, &mut tb, Button::Enter);
    sim.run_for(Duration::from_secs(2));
    assert!(device_state().fan_pause);
    assert_eq!(tb.fan_duty(), 0.0, "fan ran while paused");
    assert_eq!(tb.display_state().text(), "P --");

    press_btn(&mut sim, &mut tb, Button::Enter);
    sim.run_for(Duration::from_secs(2));
    assert!(!device_state().fan_pause);
    assert_eq!(tb.fan_duty(), 1.0);
}

#[freefall_test::test]
fn expired_timer_sounds_the_alarm_until_acknowledged() {
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&DeviceConfig::default()));
    sim.run_for(Duration::from_secs(1));
    press_btn(&mut sim, &mut tb, Button::Enter);

    // A one minute timer: one slow click.
    press_btn(&mut sim, &mut tb, Button::Timer);
    tb.turn_knob(1, Duration::from_millis(500));
    sim.run_for(Duration::from_secs(1));
    press_btn(&mut sim, &mut tb, Button::Enter);
    let (duration, _) = device_state().timer.expect("timer not started");
    assert_eq!(duration.as_secs(), 60);

    // Silent while it runs...
    assert_eq!(
        sample_buzzer(&mut sim, &tb, Duration::from_secs(5)),
        (0, 50)
    );
    sim.run_for(Duration::from_secs(55));
    // ...and beeping once it has run out.
    let (sounding, silent) = sample_buzzer(&mut sim, &tb, Duration::from_secs(4));
    assert!(
        (15..=25).contains(&sounding) && (15..=25).contains(&silent),
        "buzzer sounding in {sounding} of 40 samples, expected about half"
    );
    assert!(
        tb.display_state().indicators.time,
        "timer indicator not lit"
    );

    // Enter acknowledges it, and ends the timer.
    press_btn(&mut sim, &mut tb, Button::Enter);
    sim.run_for(Duration::from_secs(1));
    assert_eq!(
        sample_buzzer(&mut sim, &tb, Duration::from_secs(2)),
        (0, 20)
    );
    assert!(device_state().timer.is_none());
}
