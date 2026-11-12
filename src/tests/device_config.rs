use freefall_sim_kernel::{Config, Duration};

use super::{read_device_config, setup_sim};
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
