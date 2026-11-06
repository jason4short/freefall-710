use freefall_sim_kernel::{Config, Duration};

use super::tb::Button;
use super::{press_btn, read_device_config, setup_sim};
use crate::device_config::{DeviceConfig, TemperatureUnit};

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
fn stored_config_loaded_at_boot() {
    let config = DeviceConfig { temp_unit: TemperatureUnit::Celsius, ..DeviceConfig::default() };
    let (mut sim, mut tb) = setup_sim(Config::default(), Some(&config));
    assert!(read_device_config(&tb.flash).unwrap().temp_unit == TemperatureUnit::Celsius);

    // The set temperature editor starts at its default in the stored unit:
    // 120 C, not 250 F
    sim.run_for(Duration::from_secs(1));
    press_btn(&mut sim, &mut tb, Button::Enter);
    press_btn(&mut sim, &mut tb, Button::Temp);
    assert_eq!(tb.display_state().text(), " 120");
}
