use freefall_sim_kernel::{Config, Duration};

use freefall_sim_kernel::Sim;

use super::setup_sim;
use super::{degrees_c_to_f, degrees_f_to_c, tb::Button, tb::Character, tb::TestBench};

/// Taps `button`: held well short of the 3 s hold time, then released.
fn press(sim: &mut Sim, tb: &mut TestBench, button: Button) {
    tb.set_button(button);
    sim.run_for(Duration::from_millis(300));
    tb.set_button(Button::None);
    sim.run_for(Duration::from_millis(500));
}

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

fn float_to_disp_char(val: f32) -> [Character; 4] {
    let chars: Vec<Character> = format!("{:4}", val)
        .chars()
        .map(|c| match c {
            ' ' => Character::Blank,
            '0'..='9' => Character::Glyph(c),
            _ => {
                print!("Unexpected character: '{:?}'", c);
                Character::Blank
            }
        })
        .collect();
    chars.try_into().unwrap()
}

fn assert_shows_temp(characters: [Character; 4], temp: f32) {
    let expected = temp.floor();
    assert!(
        characters == float_to_disp_char(expected)
            || characters == float_to_disp_char(expected - 1.0),
        "display shows {characters:?}, expected {expected} or {}",
        expected - 1.0
    );
}

#[freefall_test::test]
fn boots_and_keeps_running() {
    let (mut sim, _tb) = setup_sim(Config::default());
    sim.run_for(Duration::from_secs(5));

    let log = esp_println::sim::lines().join("\n");
    assert!(
        log.contains("firmware initialized!"),
        "boot did not complete:\n{log}"
    );
}

#[freefall_test::test]
fn power_on_show_temps() {
    let (mut sim, mut tb) = setup_sim(Config::default());
    sim.run_for(Duration::from_secs(1));

    // Set non-default temperatures
    tb.set_thermocouple_c(Some(0.0));
    tb.set_probe_c(0, Some(60.0));
    tb.set_probe_c(1, Some(70.0));
    tb.set_probe_c(2, Some(80.0));
    tb.set_probe_c(3, Some(90.0));

    assert!(!tb.backlight_on());

    // Power on
    tb.set_button(Button::Enter);
    sim.run_for(Duration::from_secs(1));
    tb.set_button(Button::None);
    sim.run_for(Duration::from_secs(1));
    assert!(tb.backlight_on());

    // Display should initially start out showing the thermocouple value
    let disp_state = tb.display_state();
    assert_shows_temp(
        disp_state.characters,
        degrees_c_to_f(tb.thermocouple_c().unwrap()),
    );
    assert!(disp_state.indicators.temp);

    // Rotate the knob through the probes
    for probe in 0..4usize {
        tb.turn_knob(1, Duration::from_millis(500));
        sim.run_for(Duration::from_secs(1));
        let disp_state = tb.display_state();
        assert_shows_temp(
            disp_state.characters,
            degrees_c_to_f(tb.probe_c(probe).unwrap()),
        );
        assert!(disp_state.indicators.probe[probe]);
    }

    // One more turn and we should be back at the thermocouple display
    tb.turn_knob(1, Duration::from_millis(500));
    sim.run_for(Duration::from_secs(1));
    let disp_state = tb.display_state();
    assert_shows_temp(
        disp_state.characters,
        degrees_c_to_f(tb.thermocouple_c().unwrap()),
    );
    assert!(disp_state.indicators.temp);

    let log = esp_println::sim::lines().join("\n");
    assert!(
        log.contains("firmware initialized!"),
        "boot did not complete:\n{log}"
    );
}

#[freefall_test::test]
fn probe_alarm_sounds_buzzer() {
    let (mut sim, mut tb) = setup_sim(Config::default());
    tb.set_probe_c(0, Some(degrees_f_to_c(140.0)));
    sim.run_for(Duration::from_secs(1));
    press(&mut sim, &mut tb, Button::Enter);

    // Set probe 0's target to 145 F: the editor starts at its current
    // reading, and each slow detent adds a degree.
    press(&mut sim, &mut tb, Button::Probe);
    tb.turn_knob(5, Duration::from_millis(500));
    sim.run_for(Duration::from_secs(3));
    let disp_state = tb.display_state();
    assert_eq!(disp_state.characters, float_to_disp_char(145.0));
    assert!(disp_state.indicators.probe[0]);
    press(&mut sim, &mut tb, Button::Enter);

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
    press(&mut sim, &mut tb, Button::Enter);
    sim.run_for(Duration::from_secs(1));
    assert_eq!(
        sample_buzzer(&mut sim, &tb, Duration::from_secs(2)),
        (0, 20)
    );
}

#[freefall_test::test]
fn fan_follows_set_temp_and_lid() {
    let (mut sim, mut tb) = setup_sim(Config::default());
    sim.run_for(Duration::from_secs(1));

    // Powered on with no set temperature, the fan stays off
    press(&mut sim, &mut tb, Button::Enter);
    sim.run_for(Duration::from_secs(3));
    assert_eq!(tb.fan_duty(), 0.0, "fan ran with no set temperature");

    // Set the grill to its default starting target, 250 F
    press(&mut sim, &mut tb, Button::Temp);
    assert_eq!(tb.display_state().characters, float_to_disp_char(250.0));
    press(&mut sim, &mut tb, Button::Enter);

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
