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
                    #[cfg(any(model = "gravity_800", model = "gravity_1150"))]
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
