//! A probe on an output pin: the waveform the firmware drives onto it, from
//! whichever PWM peripheral (LEDC or MCPWM) is routed to the pin.
//!
//! What the waveform means (a fan's power, a buzzer's tone) is up to the
//! board.

use esp_hal::sim::{gpio, ledc, mcpwm};

/// Number of MCPWM0 operators.
const MCPWM_OPERATORS: usize = 3;

/// Number of LEDC channels.
const LEDC_CHANNELS: usize = 8;

/// A PWM waveform.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Waveform {
    pub frequency_hz: u32,
    /// Fraction of the period the output is high, 0.0 to 1.0.
    pub duty: f32,
}

/// Probe on one pin.
pub struct PwmProbe {
    /// Pin the probe is on.
    pub pin: u8,
}

impl PwmProbe {
    pub fn new(pin: u8) -> Self {
        Self { pin }
    }

    /// The PWM waveform on the pin, if a PWM peripheral is driving it.
    pub fn waveform(&self) -> Option<Waveform> {
        let mcpwm = (0..MCPWM_OPERATORS)
            .filter_map(mcpwm::output_a)
            .find(|output| output.pin == self.pin)
            .map(|output| Waveform { frequency_hz: output.frequency_hz, duty: output.duty });
        let ledc = || {
            (0..LEDC_CHANNELS)
                .filter_map(ledc::channel)
                .find(|output| output.pin == self.pin)
                .map(|output| Waveform {
                    frequency_hz: output.frequency_hz,
                    duty: f32::from(output.duty_pct) / 100.0,
                })
        };
        mcpwm.or_else(ledc)
    }

    /// Fraction of the time the pin is high, 0.0 to 1.0: the PWM duty if a
    /// PWM peripheral drives it, otherwise 0.0 or 1.0 from the pin's level.
    pub fn duty(&self) -> f32 {
        self.waveform()
            .map_or(if gpio::level(self.pin) { 1.0 } else { 0.0 }, |waveform| {
                waveform.duty
            })
    }
}
