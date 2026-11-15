//! LED PWM controller: timers set a frequency, channels put a duty cycle on a pin.

use core::marker::PhantomData;
use std::sync::Mutex;

use crate::gpio::AnyPin;
use crate::peripherals::LEDC;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LSGlobalClkSource {
    APBClk,
}

pub trait Speed {}

#[derive(Debug, Clone, Copy)]
pub struct LowSpeed;
impl Speed for LowSpeed {}

#[derive(Debug, Clone, Copy)]
pub struct HighSpeed;
impl Speed for HighSpeed {}

pub struct Ledc<'d> {
    _ledc: LEDC<'d>,
}

impl<'d> Ledc<'d> {
    pub fn new(ledc: LEDC<'d>) -> Self {
        Self { _ledc: ledc }
    }

    pub fn set_global_slow_clock(&mut self, _source: LSGlobalClkSource) {}

    pub fn timer<S: Speed>(&self, number: timer::Number) -> timer::Timer<'d, S> {
        timer::Timer { number, _speed: PhantomData }
    }

    pub fn channel<S: Speed>(
        &self,
        number: channel::Number,
        output_pin: impl Into<AnyPin<'d>>,
    ) -> channel::Channel<'d, S> {
        channel::Channel { number, pin: output_pin.into(), _speed: PhantomData }
    }
}

pub mod timer {
    use core::marker::PhantomData;

    use super::Speed;
    use crate::time::Rate;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Error {
        Divisor,
        FrequencyUnset,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum LSClockSource {
        APBClk,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Number {
        Timer0 = 0,
        Timer1 = 1,
        Timer2 = 2,
        Timer3 = 3,
    }

    pub mod config {
        use crate::time::Rate;

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Duty {
            Duty1Bit = 1,
            Duty2Bit,
            Duty3Bit,
            Duty4Bit,
            Duty5Bit,
            Duty6Bit,
            Duty7Bit,
            Duty8Bit,
            Duty9Bit,
            Duty10Bit,
            Duty11Bit,
            Duty12Bit,
            Duty13Bit,
            Duty14Bit,
        }

        #[derive(Debug, Clone, Copy)]
        pub struct Config<CS> {
            pub duty: Duty,
            pub clock_source: CS,
            pub frequency: Rate,
        }
    }

    pub trait TimerIFace<S: Speed> {
        fn freq(&self) -> Option<Rate>;
        fn configure(&mut self, config: config::Config<LSClockSource>) -> Result<(), Error>;
        fn number(&self) -> Number;
    }

    pub struct Timer<'d, S: Speed> {
        pub(crate) number: Number,
        pub(crate) _speed: PhantomData<&'d S>,
    }

    impl<'d, S: Speed> TimerIFace<S> for Timer<'d, S> {
        fn freq(&self) -> Option<Rate> {
            super::STATE.lock().unwrap().timer_hz[self.number as usize].map(Rate::from_hz)
        }

        fn configure(&mut self, config: config::Config<LSClockSource>) -> Result<(), Error> {
            // 80 MHz APB clock, 10.8 fixed-point divider.
            let precision = 1u64 << config.duty as u32;
            let divisor = (80_000_000u64 << 8) / config.frequency.as_hz().max(1) as u64 / precision;
            if !(256..(1 << 18)).contains(&divisor) {
                return Err(Error::Divisor);
            }
            super::STATE.lock().unwrap().timer_hz[self.number as usize] =
                Some(config.frequency.as_hz());
            Ok(())
        }

        fn number(&self) -> Number {
            self.number
        }
    }
}

pub mod channel {
    use core::marker::PhantomData;

    use super::Speed;
    use super::timer::TimerIFace;
    use crate::gpio::AnyPin;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Error {
        Duty,
        Channel,
        Timer,
        Fade,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Number {
        Channel0 = 0,
        Channel1 = 1,
        Channel2 = 2,
        Channel3 = 3,
        Channel4 = 4,
        Channel5 = 5,
        Channel6 = 6,
        Channel7 = 7,
    }

    pub mod config {
        use crate::gpio::DriveMode;
        use crate::ledc::Speed;
        use crate::ledc::timer::TimerIFace;

        pub struct Config<'a, S: Speed> {
            pub timer: &'a dyn TimerIFace<S>,
            pub duty_pct: u8,
            pub drive_mode: DriveMode,
        }
    }

    pub trait ChannelIFace<'a, S: Speed + 'a> {
        fn configure(&mut self, config: config::Config<'a, S>) -> Result<(), Error>;
        fn set_duty(&self, duty_pct: u8) -> Result<(), Error>;
    }

    pub struct Channel<'d, S: Speed> {
        pub(crate) number: Number,
        pub(crate) pin: AnyPin<'d>,
        pub(crate) _speed: PhantomData<S>,
    }

    impl<'a, S: Speed + 'a> ChannelIFace<'a, S> for Channel<'a, S> {
        fn configure(&mut self, config: config::Config<'a, S>) -> Result<(), Error> {
            if config.timer.freq().is_none() {
                return Err(Error::Timer);
            }
            {
                let mut state = super::STATE.lock().unwrap();
                state.channels[self.number as usize] = Some(super::ChannelState {
                    pin: self.pin.number(),
                    timer: TimerIFace::number(config.timer) as u8,
                    duty_pct: 0,
                });
            }
            self.set_duty(config.duty_pct)
        }

        fn set_duty(&self, duty_pct: u8) -> Result<(), Error> {
            if duty_pct > 100 {
                return Err(Error::Duty);
            }
            let mut state = super::STATE.lock().unwrap();
            let channel = state.channels[self.number as usize]
                .as_mut()
                .ok_or(Error::Channel)?;
            channel.duty_pct = duty_pct;
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// Model

#[derive(Debug, Clone, Copy)]
pub(crate) struct ChannelState {
    pub pin: u8,
    pub timer: u8,
    pub duty_pct: u8,
}

pub(crate) struct State {
    pub timer_hz: [Option<u32>; 4],
    pub channels: [Option<ChannelState>; 8],
}

pub(crate) static STATE: Mutex<State> =
    Mutex::new(State { timer_hz: [None; 4], channels: [None; 8] });
