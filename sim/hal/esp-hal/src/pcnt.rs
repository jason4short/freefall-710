//! Pulse counter. Each unit counts edges on its edge-signal pin; the level of
//! the control pin can reverse or inhibit the count. Threshold events call
//! the registered interrupt handler directly.

use core::marker::PhantomData;
use std::sync::Mutex;

use crate::peripherals::PCNT;

pub const NUM_UNITS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidFilterThreshold;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidLowLimit;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidHighLimit;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Events {
    pub low_limit: bool,
    pub high_limit: bool,
    pub threshold0: bool,
    pub threshold1: bool,
    pub zero: bool,
}

pub mod channel {
    use core::marker::PhantomData;

    use crate::gpio::AnyPin;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub enum CtrlMode {
        #[default]
        Keep,
        Reverse,
        Disable,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub enum EdgeMode {
        #[default]
        Hold,
        Increment,
        Decrement,
    }

    pub struct Channel<'d, const UNIT: usize, const NUM: usize> {
        pub(crate) _lifetime: PhantomData<&'d ()>,
    }

    impl<'d, const UNIT: usize, const NUM: usize> Channel<'d, UNIT, NUM> {
        fn with<R>(&self, f: impl FnOnce(&mut super::ChannelState) -> R) -> R {
            f(&mut super::UNITS.lock().unwrap()[UNIT].channels[NUM])
        }

        pub fn set_ctrl_signal<'a>(&self, pin: impl Into<AnyPin<'a>>) -> &Self {
            let pin = pin.into().number();
            self.with(|c| c.ctrl_pin = Some(pin));
            self
        }

        pub fn set_edge_signal<'a>(&self, pin: impl Into<AnyPin<'a>>) -> &Self {
            let pin = pin.into().number();
            self.with(|c| c.edge_pin = Some(pin));
            self
        }

        pub fn set_ctrl_mode(&self, low: CtrlMode, high: CtrlMode) -> &Self {
            self.with(|c| {
                c.ctrl_low = low;
                c.ctrl_high = high;
            });
            self
        }

        pub fn set_input_mode(&self, neg_edge: EdgeMode, pos_edge: EdgeMode) -> &Self {
            self.with(|c| {
                c.neg_edge = neg_edge;
                c.pos_edge = pos_edge;
            });
            self
        }
    }
}

use channel::{Channel, CtrlMode, EdgeMode};

pub mod unit {
    pub use super::Unit;
}

pub struct Unit<'d, const NUM: usize> {
    pub channel0: Channel<'d, NUM, 0>,
    pub channel1: Channel<'d, NUM, 1>,
}

impl<'d, const NUM: usize> Unit<'d, NUM> {
    fn new() -> Self {
        Self {
            channel0: Channel { _lifetime: PhantomData },
            channel1: Channel { _lifetime: PhantomData },
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut UnitState) -> R) -> R {
        f(&mut UNITS.lock().unwrap()[NUM])
    }

    pub fn set_low_limit(&self, value: Option<i16>) -> Result<(), InvalidLowLimit> {
        if value.is_some_and(|v| v >= 0) {
            return Err(InvalidLowLimit);
        }
        self.with(|u| u.low_limit = value);
        Ok(())
    }

    pub fn set_high_limit(&self, value: Option<i16>) -> Result<(), InvalidHighLimit> {
        if value.is_some_and(|v| v <= 0) {
            return Err(InvalidHighLimit);
        }
        self.with(|u| u.high_limit = value);
        Ok(())
    }

    pub fn set_threshold0(&self, value: Option<i16>) {
        self.with(|u| u.threshold0 = value);
    }

    pub fn set_threshold1(&self, value: Option<i16>) {
        self.with(|u| u.threshold1 = value);
    }

    /// Glitch filter. Accepted and range-checked, but edges driven by the
    /// testbench are never treated as glitches.
    pub fn set_filter(&self, threshold: Option<u16>) -> Result<(), InvalidFilterThreshold> {
        if threshold.is_some_and(|t| t > 1023) {
            return Err(InvalidFilterThreshold);
        }
        Ok(())
    }

    pub fn clear(&self) {
        self.with(|u| u.count = 0);
    }

    pub fn pause(&self) {
        self.with(|u| u.running = false);
    }

    pub fn resume(&self) {
        self.with(|u| u.running = true);
    }

    pub fn value(&self) -> i16 {
        self.with(|u| u.count)
    }

    pub fn events(&self) -> Events {
        self.with(|u| u.events)
    }

    pub fn listen(&self) {
        self.with(|u| u.listening = true);
    }

    pub fn unlisten(&self) {
        self.with(|u| u.listening = false);
    }

    pub fn interrupt_is_set(&self) -> bool {
        self.with(|u| u.interrupt)
    }

    pub fn reset_interrupt(&self) {
        self.with(|u| u.interrupt = false);
    }
}

pub struct Pcnt<'d> {
    _pcnt: PCNT<'d>,
    pub unit0: Unit<'d, 0>,
    pub unit1: Unit<'d, 1>,
    pub unit2: Unit<'d, 2>,
    pub unit3: Unit<'d, 3>,
}

impl<'d> Pcnt<'d> {
    pub fn new(pcnt: PCNT<'d>) -> Self {
        Self {
            _pcnt: pcnt,
            unit0: Unit::new(),
            unit1: Unit::new(),
            unit2: Unit::new(),
            unit3: Unit::new(),
        }
    }

    pub fn set_interrupt_handler(&mut self, handler: fn()) {
        *HANDLER.lock().unwrap() = Some(handler);
    }
}

// ---------------------------------------------------------------------------
// Model

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ChannelState {
    pub edge_pin: Option<u8>,
    pub ctrl_pin: Option<u8>,
    pub ctrl_low: CtrlMode,
    pub ctrl_high: CtrlMode,
    pub neg_edge: EdgeMode,
    pub pos_edge: EdgeMode,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct UnitState {
    pub channels: [ChannelState; 2],
    pub count: i16,
    pub running: bool,
    pub low_limit: Option<i16>,
    pub high_limit: Option<i16>,
    pub threshold0: Option<i16>,
    pub threshold1: Option<i16>,
    pub events: Events,
    pub listening: bool,
    pub interrupt: bool,
}

const IDLE_CHANNEL: ChannelState = ChannelState {
    edge_pin: None,
    ctrl_pin: None,
    ctrl_low: CtrlMode::Keep,
    ctrl_high: CtrlMode::Keep,
    neg_edge: EdgeMode::Hold,
    pos_edge: EdgeMode::Hold,
};

pub(crate) static UNITS: Mutex<[UnitState; NUM_UNITS]> = Mutex::new(
    [UnitState {
        channels: [IDLE_CHANNEL; 2],
        count: 0,
        running: false,
        low_limit: None,
        high_limit: None,
        threshold0: None,
        threshold1: None,
        events: Events {
            low_limit: false,
            high_limit: false,
            threshold0: false,
            threshold1: false,
            zero: false,
        },
        listening: false,
        interrupt: false,
    }; NUM_UNITS],
);

static HANDLER: Mutex<Option<fn()>> = Mutex::new(None);

/// Called by the GPIO model whenever a pin changes level.
pub(crate) fn on_pin_change(pin: u8, level: bool) {
    let mut raise = false;
    {
        // The GPIO model has released its lock by now, so reading the control
        // pin's level from in here cannot deadlock.
        let mut units = UNITS.lock().unwrap();
        for unit in units.iter_mut().filter(|u| u.running) {
            let mut delta = 0i16;
            for ch in unit.channels.iter().filter(|c| c.edge_pin == Some(pin)) {
                let step = match if level { ch.pos_edge } else { ch.neg_edge } {
                    EdgeMode::Hold => 0,
                    EdgeMode::Increment => 1,
                    EdgeMode::Decrement => -1,
                };
                let ctrl_high = ch.ctrl_pin.is_some_and(crate::gpio::level);
                delta += match if ctrl_high { ch.ctrl_high } else { ch.ctrl_low } {
                    CtrlMode::Keep => step,
                    CtrlMode::Reverse => -step,
                    CtrlMode::Disable => 0,
                };
            }
            if delta == 0 {
                continue;
            }
            unit.count = unit.count.wrapping_add(delta);
            let mut events = Events::default();
            if unit.high_limit == Some(unit.count) {
                events.high_limit = true;
                unit.count = 0;
            }
            if unit.low_limit == Some(unit.count) {
                events.low_limit = true;
                unit.count = 0;
            }
            events.threshold0 = unit.threshold0 == Some(unit.count);
            events.threshold1 = unit.threshold1 == Some(unit.count);
            events.zero = unit.count == 0;
            if events.threshold0 || events.threshold1 || events.high_limit || events.low_limit {
                unit.events = events;
                unit.interrupt = true;
                raise |= unit.listening;
            }
        }
    }
    if raise {
        let handler = *HANDLER.lock().unwrap();
        if let Some(handler) = handler {
            handler();
        }
    }
}
