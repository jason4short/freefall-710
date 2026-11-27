use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};

use esp_hal::gpio::AnyPin;
use esp_hal::mcpwm::operator::PwmPin;
use esp_hal::mcpwm::{McPwm, PeripheralClockConfig, operator::PwmPinConfig, timer::PwmWorkingMode};
use esp_hal::peripherals::MCPWM0;
use esp_hal::time::Rate as HalRate;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::DoorState;
use crate::{device_config, device_state};

/// Helper trait to provide fallback on NaN of +/-inf float values
trait FiniteOr {
    fn finite_or(self, default: Self) -> Self;
}

impl FiniteOr for f32 {
    #[inline]
    fn finite_or(self, default: Self) -> Self {
        if self.is_finite() { self } else { default }
    }
}

pub static FAN_DUT_STATE_UPDATE: Signal<CriticalSectionRawMutex, u8> = Signal::new();

pub struct FanController<'a> {
    locked_out: bool,
    fan_pwm_pin: PwmPin<'a, MCPWM0<'a>, 0, true>,
}

impl<'a> FanController<'a> {
    pub fn new(peripheral: MCPWM0<'a>, pwm_pin: AnyPin<'a>) -> Self {
        let fan_clock_cfg = PeripheralClockConfig::with_frequency(HalRate::from_mhz(1)).unwrap();
        let mut fan_mcpwm = McPwm::new(peripheral, fan_clock_cfg);
        fan_mcpwm.operator0.set_timer(&fan_mcpwm.timer0);
        let mut fan = fan_mcpwm
            .operator0
            .with_pin_a(pwm_pin, PwmPinConfig::UP_ACTIVE_HIGH);
        fan_mcpwm.timer0.start(
            fan_clock_cfg
                .timer_clock_with_frequency(99, PwmWorkingMode::Increase, HalRate::from_khz(1))
                .unwrap(),
        );
        fan.set_timestamp(0); // Initialize fan to disabled

        Self { locked_out: false, fan_pwm_pin: fan }
    }

    pub fn set_fan_percent(&mut self, pct: u8) {
        self.fan_pwm_pin
            .set_timestamp(if self.locked_out { 0 } else { pct as u16 });
    }

    pub fn force_stop(&mut self) {
        self.locked_out = true;
        self.fan_pwm_pin.set_timestamp(0);
    }
}

#[embassy_executor::task]
pub async fn fan_control_task(fan_controller: &'static mut FanController<'static>) {
    const PERIOD: Duration = Duration::from_millis(1000);

    let mut prev_temp_state: Option<f32> = None;
    let mut error_accum = 0.0;
    let mut prev_fan_speed = 0u8;

    let mut prev_iter_start = Instant::now();
    let mut iter_start = Instant::now() + PERIOD;

    loop {
        // Wait for next iteration
        Timer::at(iter_start).await;

        // Get current configuration and state
        let (lid_switch_enable, pid_config) = device_config::DEVICE_CONFIG
            .anon_receiver()
            .try_get()
            .map(|c| (c.lid_switch_enable, c.pid_config))
            .unwrap();

        let (power_on, doors_closed, fan_pause, set_temp, current_temp) =
            device_state::DEVICE_STATE_CHANGE
                .anon_receiver()
                .try_get()
                .map_or((false, true, false, None, None), |s| {
                    #[cfg(any(
                        model = "gravity_560",
                        model = "gravity_800",
                        model = "gravity_1150",
                        model = "electric_710"
                    ))]
                    let doors_closed = s.lid_state == DoorState::Closed;
                    #[cfg(model = "gravity_xt")]
                    let doors_closed = (s.hopper_lid_state == DoorState::Closed)
                        && (s.ash_door_state == DoorState::Closed);
                    (
                        s.power_on,
                        doors_closed,
                        s.fan_pause,
                        s.set_temp,
                        s.current_temp,
                    )
                });

        // Update desired fan speed
        let fan_speed = if power_on
            && (!lid_switch_enable || doors_closed)
            && !fan_pause
            && let (Some(set_temp), Some(current_temp), Some(prev_temp)) =
                (set_temp, current_temp, prev_temp_state)
        {
            let error = set_temp - current_temp;
            let prev_error = set_temp - prev_temp;

            let dt_s = (iter_start - prev_iter_start).as_millis() as f32 / 1000.0;
            let p_term = pid_config.gain_p.finite_or(0.0) * error;
            let d_term = pid_config.gain_d.finite_or(0.0) * (error - prev_error) / dt_s;
            let ff_term =
                pid_config.ff_gain.finite_or(0.0) * set_temp + pid_config.ff_offset.finite_or(0.0);

            // Tentatively integrate
            let tentative_accum = (error_accum + error * dt_s).clamp(
                -pid_config.integral_limit.max(0.0),
                pid_config.integral_limit.max(0.0),
            );
            let tentative_output =
                p_term + pid_config.gain_i.finite_or(0.0) * tentative_accum + d_term + ff_term;

            // Only commit the integration if it's not pushing further into saturation
            let saturated_high = tentative_output > 100.0 && error > 0.0;
            let saturated_low = tentative_output < 0.0 && error < 0.0;
            if !saturated_high && !saturated_low {
                error_accum = tentative_accum;
            }

            let pid_result =
                p_term + pid_config.gain_i.finite_or(0.0) * error_accum + d_term + ff_term;

            pid_result.clamp(0.0, 100.0) as u8
        } else {
            error_accum = 0.0;
            0u8
        };

        // Always set new fan speed
        fan_controller.set_fan_percent(fan_speed);

        // Publish fan speed if it has changed
        if fan_speed != prev_fan_speed {
            FAN_DUT_STATE_UPDATE.signal(fan_speed);
        }

        prev_temp_state = current_temp;
        prev_fan_speed = fan_speed;
        prev_iter_start = iter_start;
        iter_start += PERIOD;
    }
}

#[cfg(test)]
mod tests {
    use freefall_sim_kernel::{Config, Duration as SimDuration, Sim};

    use super::*;
    use crate::device_config::DeviceConfig;
    use crate::device_state::DeviceState;
    use crate::tests::{PARTITION_CSV_PATH, tb};

    /// The fan control task, run alone on a simulation, with the board's fan
    /// output to watch.
    struct FanTask {
        sim: Sim,
        tb: tb::TestBench,
    }

    impl FanTask {
        fn new(config: DeviceConfig) -> Self {
            let mut sim = Sim::new(Config::default());
            let tb = tb::TestBench::new(&mut sim, PARTITION_CSV_PATH);
            device_config::DEVICE_CONFIG.sender().send(config);
            let fan = fan_controller();
            sim.register_firmware(|spawner| async move {
                spawner.spawn(fan_control_task(fan).unwrap());
            });
            FanTask { sim, tb }
        }

        /// Publishes `state` and lets the loop run a few iterations.
        fn with_state(&mut self, state: DeviceState) -> f32 {
            device_state::DEVICE_STATE_CHANGE.sender().send(state);
            self.sim.run_for(SimDuration::from_secs(3));
            self.tb.fan_duty()
        }
    }

    /// The firmware's fan controller, on this board's fan pin.
    fn fan_controller() -> &'static mut FanController<'static> {
        let peripherals = esp_hal::init(esp_hal::Config::default());
        #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
        let pin = peripherals.GPIO17.into();
        #[cfg(model = "gravity_xt")]
        let pin = peripherals.GPIO13.into();
        Box::leak(Box::new(FanController::new(peripherals.MCPWM0, pin)))
    }

    /// Powered on, set to 120 C, with the pit at `current_c`.
    fn cooking(current_c: f32) -> DeviceState {
        DeviceState {
            power_on: true,
            set_temp: Some(120.0),
            current_temp: Some(current_c),
            thermocouple_temp: Some(current_c),
            ..DeviceState::idle()
        }
    }

    /// `state` with the lid (or, on the XT, the hopper lid) open.
    fn lid_open(state: DeviceState) -> DeviceState {
        DeviceState {
            #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
            lid_state: DoorState::Open,
            #[cfg(model = "gravity_xt")]
            hopper_lid_state: DoorState::Open,
            ..state
        }
    }

    #[freefall_test::test]
    fn off_unless_powered_on_with_a_setpoint_and_a_reading() {
        let mut fan = FanTask::new(DeviceConfig::default());
        assert_eq!(fan.with_state(DeviceState::idle()), 0.0, "idle");
        assert_eq!(
            fan.with_state(DeviceState { power_on: false, ..cooking(25.0) }),
            0.0,
            "powered off"
        );
        assert_eq!(
            fan.with_state(DeviceState { set_temp: None, ..cooking(25.0) }),
            0.0,
            "no setpoint"
        );
        assert_eq!(
            fan.with_state(DeviceState { current_temp: None, ..cooking(25.0) }),
            0.0,
            "no reading"
        );
        assert_eq!(fan.with_state(cooking(25.0)), 1.0, "all three");
    }

    #[freefall_test::test]
    fn full_far_below_the_setpoint_and_off_far_above() {
        let mut fan = FanTask::new(DeviceConfig::default());
        assert_eq!(fan.with_state(cooking(25.0)), 1.0);
        assert_eq!(fan.with_state(cooking(200.0)), 0.0);
        // Near it, somewhere between.
        let duty = fan.with_state(cooking(119.0));
        assert!(duty > 0.0 && duty < 1.0, "duty {duty} at 1 C below");
    }

    #[freefall_test::test]
    fn open_lid_stops_the_fan_unless_the_switch_is_disabled() {
        let mut fan = FanTask::new(DeviceConfig::default());
        assert_eq!(fan.with_state(lid_open(cooking(25.0))), 0.0);
        assert_eq!(fan.with_state(cooking(25.0)), 1.0);

        device_config::DEVICE_CONFIG
            .sender()
            .send(DeviceConfig { lid_switch_enable: false, ..DeviceConfig::default() });
        assert_eq!(fan.with_state(lid_open(cooking(25.0))), 1.0);
    }

    #[cfg(model = "gravity_xt")]
    #[freefall_test::test]
    fn open_ash_door_stops_the_fan() {
        let mut fan = FanTask::new(DeviceConfig::default());
        let state = DeviceState { ash_door_state: DoorState::Open, ..cooking(25.0) };
        assert_eq!(fan.with_state(state), 0.0);
    }

    #[freefall_test::test]
    fn pause_stops_the_fan() {
        let mut fan = FanTask::new(DeviceConfig::default());
        assert_eq!(
            fan.with_state(DeviceState { fan_pause: true, ..cooking(25.0) }),
            0.0
        );
        assert_eq!(fan.with_state(cooking(25.0)), 1.0);
    }

    #[freefall_test::test]
    fn speed_changes_are_published() {
        let mut fan = FanTask::new(DeviceConfig::default());
        fan.with_state(DeviceState::idle());
        assert_eq!(FAN_DUT_STATE_UPDATE.try_take(), None, "nothing changed");
        fan.with_state(cooking(25.0));
        assert_eq!(FAN_DUT_STATE_UPDATE.try_take(), Some(100));
        fan.with_state(DeviceState::idle());
        assert_eq!(FAN_DUT_STATE_UPDATE.try_take(), Some(0));
    }

    /// Any finite gains are accepted as configuration, so the loop has to
    /// cope with ones big enough to overflow its arithmetic.
    #[freefall_test::test]
    fn extreme_gains_keep_the_output_in_range() {
        let pid = device_config::PIDConfig::new(1e30, -1e30, 1e30, 1e30, 1e30, -1e30).unwrap();
        let mut fan = FanTask::new(DeviceConfig { pid_config: pid, ..DeviceConfig::default() });
        for temp in [25.0, 119.0, 121.0, 300.0, 25.0, 120.0] {
            let duty = fan.with_state(cooking(temp));
            assert!((0.0..=1.0).contains(&duty), "duty {duty} at {temp} C");
        }
    }

    #[freefall_test::test]
    fn force_stop_locks_the_fan_off() {
        let mut sim = Sim::new(Config::default());
        let tb = tb::TestBench::new(&mut sim, PARTITION_CSV_PATH);
        let fan = fan_controller();
        fan.set_fan_percent(60);
        sim.run_for(SimDuration::from_millis(10));
        assert_eq!(tb.fan_duty(), 0.6);

        fan.force_stop();
        sim.run_for(SimDuration::from_millis(10));
        assert_eq!(tb.fan_duty(), 0.0);
        fan.set_fan_percent(100);
        sim.run_for(SimDuration::from_millis(10));
        assert_eq!(tb.fan_duty(), 0.0, "fan restarted after a forced stop");
    }
}
