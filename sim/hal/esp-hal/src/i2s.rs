//! I2S in parallel (LCD) mode: only what the Gravity XT's TFT driver needs to
//! set the bus up. The driver starts transfers through the I2S registers
//! itself, which isn't modelled; in the simulator its transfers go to the
//! testbench through [`crate::sim::parallel_bus`] instead. So we only implement
//! the peripheral  constructor here.

use core::marker::PhantomData;

use crate::Blocking;
use crate::gpio::interconnect::PeripheralOutput;
use crate::peripherals::{DMA_I2S1, I2S1};
use crate::time::Rate;

pub mod parallel {
    use super::*;

    /// Eight data pins, D0 first.
    pub struct TxEightBits<'d> {
        _lifetime: PhantomData<&'d mut ()>,
    }

    impl<'d> TxEightBits<'d> {
        #[allow(clippy::too_many_arguments)]
        pub fn new(
            _d0: impl PeripheralOutput<'d>,
            _d1: impl PeripheralOutput<'d>,
            _d2: impl PeripheralOutput<'d>,
            _d3: impl PeripheralOutput<'d>,
            _d4: impl PeripheralOutput<'d>,
            _d5: impl PeripheralOutput<'d>,
            _d6: impl PeripheralOutput<'d>,
            _d7: impl PeripheralOutput<'d>,
        ) -> Self {
            Self { _lifetime: PhantomData }
        }
    }

    pub struct I2sParallel<'d, Dm> {
        _lifetime: PhantomData<&'d mut Dm>,
    }

    impl<'d> I2sParallel<'d, Blocking> {
        pub fn new(
            _i2s: I2S1<'d>,
            _channel: DMA_I2S1<'d>,
            _frequency: Rate,
            _pins: TxEightBits<'d>,
            _clock_pin: impl PeripheralOutput<'d>,
        ) -> Self {
            Self { _lifetime: PhantomData }
        }
    }
}
