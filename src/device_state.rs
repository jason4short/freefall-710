use esp_hal::time::Duration;

pub struct DeviceState {
    pub power_on: bool,
    pub set_temp: u16,
    pub timer_duration: Option<Duration>,
    pub meat_probe_set_temp: [Option<u16>; 4],
    
    pub current_temp: u16,
    pub timer_elapsed: Option<Duration>,
    pub meat_probe_temp: [Option<u16>; 4],
    pub fan_speed: u8,
}

impl DeviceState {
    pub fn idle() -> Self {
        DeviceState {
            power_on: false,
            set_temp: 250,
            timer_duration: None,
            meat_probe_set_temp: [None; 4],
            current_temp: 0,
            timer_elapsed: None,
            meat_probe_temp: [None; 4],
            fan_speed: 0
        }
    }
}