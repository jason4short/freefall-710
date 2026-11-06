//! Motor-control PWM. Only what a single-pin PWM output needs: a prescaled
//! timer counting up to a period, and one compare value per operator pin.

use core::marker::PhantomData;
use std::sync::Mutex;

use crate::gpio::AnyPin;
use crate::time::Rate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrequencyError;

/// Input clock of the MCPWM peripheral on the ESP32.
const SOURCE_CLOCK_HZ: u32 = 160_000_000;

#[derive(Debug, Clone, Copy)]
pub struct PeripheralClockConfig {
    frequency: Rate,
}

impl PeripheralClockConfig {
    pub fn with_frequency(target_freq: Rate) -> Result<Self, FrequencyError> {
        let hz = target_freq.as_hz();
        if hz == 0 || SOURCE_CLOCK_HZ / hz == 0 || SOURCE_CLOCK_HZ / hz > 256 {
            return Err(FrequencyError);
        }
        Ok(Self { frequency: Rate::from_hz(SOURCE_CLOCK_HZ / (SOURCE_CLOCK_HZ / hz)) })
    }

    pub fn frequency(&self) -> Rate {
        self.frequency
    }

    pub fn timer_clock_with_frequency(
        &self,
        period: u16,
        mode: timer::PwmWorkingMode,
        target_freq: Rate,
    ) -> Result<timer::TimerClockConfig, FrequencyError> {
        let cycle = match mode {
            timer::PwmWorkingMode::Increase | timer::PwmWorkingMode::Decrease => period as u32 + 1,
            timer::PwmWorkingMode::UpDown => period as u32 * 2,
        };
        let target_timer_hz = cycle
            .checked_mul(target_freq.as_hz())
            .ok_or(FrequencyError)?;
        if target_timer_hz == 0 {
            return Err(FrequencyError);
        }
        let prescaler = self.frequency.as_hz() / target_timer_hz;
        if prescaler == 0 || prescaler > 256 {
            return Err(FrequencyError);
        }
        Ok(timer::TimerClockConfig {
            frequency: Rate::from_hz(self.frequency.as_hz() / prescaler / cycle),
            period,
            mode,
        })
    }
}

pub mod timer {
    use core::marker::PhantomData;

    use crate::time::Rate;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum PwmWorkingMode {
        Increase,
        Decrease,
        UpDown,
    }

    #[derive(Debug, Clone, Copy)]
    pub struct TimerClockConfig {
        pub(crate) frequency: Rate,
        pub(crate) period: u16,
        pub(crate) mode: PwmWorkingMode,
    }

    impl TimerClockConfig {
        pub fn frequency(&self) -> Rate {
            self.frequency
        }
    }

    pub struct Timer<const TIM: u8, PWM> {
        pub(crate) _pwm: PhantomData<PWM>,
    }

    impl<const TIM: u8, PWM> Timer<TIM, PWM> {
        pub fn start(&mut self, config: TimerClockConfig) {
            let mut state = super::STATE.lock().unwrap();
            let timer = &mut state.timers[TIM as usize];
            timer.running = true;
            timer.period = config.period;
            timer.frequency_hz = config.frequency.as_hz();
            let _ = config.mode;
        }

        pub fn stop(&mut self) {
            super::STATE.lock().unwrap().timers[TIM as usize].running = false;
        }
    }
}

pub mod operator {
    use core::marker::PhantomData;

    use crate::gpio::AnyPin;

    /// What the output does at each timer event. Only the preset the firmware
    /// uses is offered.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct PwmPinConfig<const IS_A: bool> {
        _private: (),
    }

    impl<const IS_A: bool> PwmPinConfig<IS_A> {
        /// High from the start of the period until the compare value.
        pub const UP_ACTIVE_HIGH: Self = Self { _private: () };
    }

    pub struct Operator<'d, const OP: u8, PWM> {
        pub(crate) _pwm: PhantomData<&'d PWM>,
    }

    impl<'d, const OP: u8, PWM> Operator<'d, OP, PWM> {
        pub fn set_timer<const TIM: u8>(&mut self, _timer: &super::timer::Timer<TIM, PWM>) {
            super::STATE.lock().unwrap().operators[OP as usize].timer = TIM;
        }

        pub fn with_pin_a(
            self,
            pin: impl Into<AnyPin<'d>>,
            _config: PwmPinConfig<true>,
        ) -> PwmPin<'d, PWM, OP, true> {
            let pin = pin.into();
            super::STATE.lock().unwrap().operators[OP as usize].pin_a = Some(pin.number());
            crate::gpio::update(pin.number(), |p| p.peripheral_output = true);
            PwmPin { _pin: pin, _pwm: PhantomData }
        }
    }

    pub struct PwmPin<'d, PWM, const OP: u8, const IS_A: bool> {
        _pin: AnyPin<'d>,
        _pwm: PhantomData<PWM>,
    }

    impl<'d, PWM, const OP: u8, const IS_A: bool> PwmPin<'d, PWM, OP, IS_A> {
        /// Sets the compare value, in timer ticks.
        pub fn set_timestamp(&mut self, value: u16) {
            super::STATE.lock().unwrap().operators[OP as usize].timestamp_a = value;
        }

        pub fn timestamp(&self) -> u16 {
            super::STATE.lock().unwrap().operators[OP as usize].timestamp_a
        }
    }
}

pub struct McPwm<'d, PWM> {
    pub peripheral_clock: PeripheralClockConfig,
    pub timer0: timer::Timer<0, PWM>,
    pub timer1: timer::Timer<1, PWM>,
    pub timer2: timer::Timer<2, PWM>,
    pub operator0: operator::Operator<'d, 0, PWM>,
    pub operator1: operator::Operator<'d, 1, PWM>,
    pub operator2: operator::Operator<'d, 2, PWM>,
    _pin: PhantomData<AnyPin<'d>>,
}

impl<'d, PWM> McPwm<'d, PWM> {
    pub fn new(_peripheral: PWM, peripheral_clock: PeripheralClockConfig) -> Self {
        Self {
            peripheral_clock,
            timer0: timer::Timer { _pwm: PhantomData },
            timer1: timer::Timer { _pwm: PhantomData },
            timer2: timer::Timer { _pwm: PhantomData },
            operator0: operator::Operator { _pwm: PhantomData },
            operator1: operator::Operator { _pwm: PhantomData },
            operator2: operator::Operator { _pwm: PhantomData },
            _pin: PhantomData,
        }
    }
}

// ---------------------------------------------------------------------------
// Model (MCPWM0 only)

#[derive(Debug, Clone, Copy)]
pub(crate) struct TimerState {
    pub running: bool,
    pub period: u16,
    pub frequency_hz: u32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct OperatorState {
    pub timer: u8,
    pub pin_a: Option<u8>,
    pub timestamp_a: u16,
}

pub(crate) struct State {
    pub timers: [TimerState; 3],
    pub operators: [OperatorState; 3],
}

pub(crate) static STATE: Mutex<State> = Mutex::new(State {
    timers: [TimerState { running: false, period: 0, frequency_hz: 0 }; 3],
    operators: [OperatorState { timer: 0, pin_a: None, timestamp_a: 0 }; 3],
});
