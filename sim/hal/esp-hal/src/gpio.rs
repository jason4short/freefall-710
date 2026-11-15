//! GPIO pins.
//!
//! A pin's level is resolved from, in order: whatever the testbench drives
//! onto it, what the firmware drives onto it, and its pull resistor. An
//! undriven pin with no pull reads low.

use core::future::poll_fn;
use core::marker::PhantomData;
use core::task::{Poll, Waker};
use std::sync::Mutex;

pub(crate) const NUM_PINS: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pull {
    #[default]
    None,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Low,
    High,
}

impl From<bool> for Level {
    fn from(high: bool) -> Self {
        if high { Self::High } else { Self::Low }
    }
}

impl From<Level> for bool {
    fn from(level: Level) -> bool {
        level == Level::High
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DriveMode {
    #[default]
    PushPull,
    OpenDrain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DriveStrength {
    _5mA,
    _10mA,
    #[default]
    _20mA,
    _40mA,
}

#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct InputConfig {
    pull: Pull,
}

impl InputConfig {
    pub fn with_pull(mut self, pull: Pull) -> Self {
        self.pull = pull;
        self
    }
}

#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct OutputConfig {
    drive_mode: DriveMode,
    drive_strength: DriveStrength,
    pull: Pull,
}

impl OutputConfig {
    pub fn with_drive_mode(mut self, drive_mode: DriveMode) -> Self {
        self.drive_mode = drive_mode;
        self
    }
    pub fn with_drive_strength(mut self, drive_strength: DriveStrength) -> Self {
        self.drive_strength = drive_strength;
        self
    }
    pub fn with_pull(mut self, pull: Pull) -> Self {
        self.pull = pull;
        self
    }
}

#[derive(Debug)]
pub struct AnyPin<'d> {
    num: u8,
    _lifetime: PhantomData<&'d mut ()>,
}

impl<'d> AnyPin<'d> {
    pub(crate) fn new(num: u8) -> Self {
        Self { num, _lifetime: PhantomData }
    }

    pub fn number(&self) -> u8 {
        self.num
    }

    pub fn reborrow(&mut self) -> AnyPin<'_> {
        AnyPin::new(self.num)
    }

    /// # Safety
    /// The caller must make sure the two handles are not used to configure
    /// the pin in conflicting ways.
    pub unsafe fn clone_unchecked(&self) -> AnyPin<'d> {
        AnyPin::new(self.num)
    }

    /// The pin as a peripheral output, to route through the GPIO matrix.
    pub fn into_output_signal(self) -> interconnect::OutputSignal<'d> {
        interconnect::OutputSignal::new()
    }
}

/// Peripheral signals routed through the GPIO matrix.
pub mod interconnect {
    use core::marker::PhantomData;

    /// A pin a peripheral drives, possibly through the matrix's inverter.
    /// Nothing reads it: the only peripheral routed this way (I2S1, for the
    /// Gravity XT's TFT) isn't modelled.
    pub struct OutputSignal<'d> {
        _lifetime: PhantomData<&'d mut ()>,
    }

    impl OutputSignal<'_> {
        pub(crate) fn new() -> Self {
            Self { _lifetime: PhantomData }
        }

        pub fn with_output_inverter(self, _invert: bool) -> Self {
            self
        }
    }

    /// What a peripheral's output can be routed to.
    pub trait PeripheralOutput<'d> {
        fn into_output_signal(self) -> OutputSignal<'d>;
    }

    impl<'d> PeripheralOutput<'d> for super::AnyPin<'d> {
        fn into_output_signal(self) -> OutputSignal<'d> {
            OutputSignal::new()
        }
    }

    impl<'d> PeripheralOutput<'d> for OutputSignal<'d> {
        fn into_output_signal(self) -> OutputSignal<'d> {
            self
        }
    }
}

pub struct Input<'d> {
    pin: AnyPin<'d>,
}

impl<'d> Input<'d> {
    pub fn new(pin: impl Into<AnyPin<'d>>, config: InputConfig) -> Self {
        let pin = pin.into();
        update(pin.num, |p| p.pull = config.pull);
        Self { pin }
    }

    pub fn is_high(&self) -> bool {
        level(self.pin.num)
    }

    pub fn is_low(&self) -> bool {
        !self.is_high()
    }

    pub fn level(&self) -> Level {
        self.is_high().into()
    }

    pub async fn wait_for_any_edge(&mut self) {
        wait_for_edge(self.pin.num, true, true).await
    }

    pub async fn wait_for_rising_edge(&mut self) {
        wait_for_edge(self.pin.num, true, false).await
    }

    pub async fn wait_for_falling_edge(&mut self) {
        wait_for_edge(self.pin.num, false, true).await
    }
}

pub struct Output<'d> {
    pin: AnyPin<'d>,
}

impl<'d> Output<'d> {
    pub fn new(pin: impl Into<AnyPin<'d>>, initial_level: Level, config: OutputConfig) -> Self {
        let pin = pin.into();
        update(pin.num, |p| {
            p.pull = config.pull;
            p.out = Some(initial_level.into());
            // Making a pin a plain output disconnects any peripheral from it.
            p.peripheral_output = false;
        });
        Self { pin }
    }

    pub fn set_high(&mut self) {
        self.set_level(Level::High);
    }

    pub fn set_low(&mut self) {
        self.set_level(Level::Low);
    }

    pub fn set_level(&mut self, level: Level) {
        update(self.pin.num, |p| p.out = Some(level.into()));
    }

    pub fn toggle(&mut self) {
        update(self.pin.num, |p| p.out = Some(!p.out.unwrap_or(false)));
    }

    pub fn is_set_high(&self) -> bool {
        PINS.lock().unwrap()[self.pin.num as usize].out == Some(true)
    }
}

/// Peripheral inputs that can be routed to a pin through the GPIO matrix.
#[allow(clippy::upper_case_acronyms)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputSignal {
    HSPID,
    VSPID,
}

/// Peripheral outputs that can be routed to a pin through the GPIO matrix.
#[allow(clippy::upper_case_acronyms)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputSignal {
    HSPID,
    VSPID,
}

impl InputSignal {
    pub fn connect_to(self, pin: &AnyPin<'_>) {
        update(pin.num, |p| p.input_signal = Some(self));
    }
}

impl OutputSignal {
    pub fn connect_to(self, pin: &AnyPin<'_>) {
        update(pin.num, |p| p.output_signal = Some(self));
    }

    pub fn disconnect_from(self, pin: &AnyPin<'_>) {
        update(pin.num, |p| {
            if p.output_signal == Some(self) {
                p.output_signal = None;
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Pin model

#[derive(Default)]
pub(crate) struct PinState {
    /// Level driven by the testbench (the outside world), if any.
    pub ext: Option<bool>,
    /// Level driven by the firmware through `Output`, if any.
    pub out: Option<bool>,
    pub pull: Pull,
    pub input_signal: Option<InputSignal>,
    pub output_signal: Option<OutputSignal>,
    /// The pin's output is routed from a peripheral (a PWM generator, say)
    /// and not from the GPIO output register. Whichever was set up last wins.
    pub peripheral_output: bool,
    rising: u64,
    falling: u64,
    waiters: Vec<Waker>,
}

impl PinState {
    pub fn level(&self) -> bool {
        self.ext.or(self.out).unwrap_or(self.pull == Pull::Up)
    }
}

pub(crate) static PINS: Mutex<[PinState; NUM_PINS]> = Mutex::new(
    [const {
        PinState {
            ext: None,
            out: None,
            pull: Pull::None,
            input_signal: None,
            output_signal: None,
            peripheral_output: false,
            rising: 0,
            falling: 0,
            waiters: Vec::new(),
        }
    }; NUM_PINS],
);

pub(crate) fn level(pin: u8) -> bool {
    PINS.lock().unwrap()[pin as usize].level()
}

/// Applies `f` to a pin and, if its level changed, wakes edge waiters and
/// tells the peripherals that watch pins.
pub(crate) fn update(pin: u8, f: impl FnOnce(&mut PinState)) {
    let (changed, new_level, waiters) = {
        let mut pins = PINS.lock().unwrap();
        let state = &mut pins[pin as usize];
        let before = state.level();
        f(state);
        let after = state.level();
        if before == after {
            (false, after, Vec::new())
        } else {
            if after {
                state.rising += 1;
            } else {
                state.falling += 1;
            }
            (true, after, core::mem::take(&mut state.waiters))
        }
    };
    if changed {
        for waker in waiters {
            waker.wake();
        }
        crate::pcnt::on_pin_change(pin, new_level);
    }
}

pub(crate) async fn wait_for_edge(pin: u8, rising: bool, falling: bool) {
    let count =
        |p: &PinState| (if rising { p.rising } else { 0 }) + (if falling { p.falling } else { 0 });
    let start = count(&PINS.lock().unwrap()[pin as usize]);
    poll_fn(|cx| {
        let mut pins = PINS.lock().unwrap();
        let state = &mut pins[pin as usize];
        if count(state) != start {
            Poll::Ready(())
        } else {
            state.waiters.push(cx.waker().clone());
            Poll::Pending
        }
    })
    .await
}
