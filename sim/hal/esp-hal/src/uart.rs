//! UART receiver. Bytes arrive when the testbench pushes them; there is no
//! bit-level timing, so the baud rate is recorded but not enforced.

use core::future::poll_fn;
use core::marker::PhantomData;
use core::task::{Poll, Waker};
use std::collections::VecDeque;
use std::sync::Mutex;

use crate::gpio::AnyPin;
use crate::{Async, Blocking};

pub const NUM_UARTS: usize = 3;

#[derive(Debug)]
pub struct AnyUart<'d> {
    num: u8,
    _lifetime: PhantomData<&'d mut ()>,
}

macro_rules! any_uart {
    ($($periph:ident = $num:literal),*) => {$(
        impl<'d> From<crate::peripherals::$periph<'d>> for AnyUart<'d> {
            fn from(_: crate::peripherals::$periph<'d>) -> Self {
                Self { num: $num, _lifetime: PhantomData }
            }
        }
    )*};
}
any_uart!(UART0 = 0, UART1 = 1, UART2 = 2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BaudrateTolerance {
    #[default]
    Closest,
    Exact,
    ErrorPercent(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DataBits {
    _5,
    _6,
    _7,
    #[default]
    _8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Parity {
    #[default]
    None,
    Even,
    Odd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StopBits {
    #[default]
    _1,
    _1p5,
    _2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CtsConfig {
    Enabled,
    #[default]
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RtsConfig {
    Enabled(u8),
    #[default]
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HwFlowControl {
    pub cts: CtsConfig,
    pub rts: RtsConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClockSource {
    #[default]
    Apb,
    RefTick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Config {
    pub(crate) baudrate: u32,
    baudrate_tolerance: BaudrateTolerance,
    data_bits: DataBits,
    parity: Parity,
    stop_bits: StopBits,
    hw_flow_ctrl: HwFlowControl,
    clock_source: ClockSource,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            baudrate: 115_200,
            baudrate_tolerance: Default::default(),
            data_bits: Default::default(),
            parity: Default::default(),
            stop_bits: Default::default(),
            hw_flow_ctrl: Default::default(),
            clock_source: Default::default(),
        }
    }
}

macro_rules! with {
    ($($method:ident: $field:ident: $ty:ty),* $(,)?) => {
        impl Config {$(
            pub fn $method(mut self, $field: $ty) -> Self {
                self.$field = $field;
                self
            }
        )*}
    };
}
with! {
    with_baudrate: baudrate: u32,
    with_baudrate_tolerance: baudrate_tolerance: BaudrateTolerance,
    with_data_bits: data_bits: DataBits,
    with_parity: parity: Parity,
    with_stop_bits: stop_bits: StopBits,
    with_hw_flow_ctrl: hw_flow_ctrl: HwFlowControl,
    with_clock_source: clock_source: ClockSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigError {
    BaudrateNotAchievable,
    BaudrateNotSupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RxError {
    FifoOverflowed,
    GlitchOccurred,
    FrameFormatViolated,
    ParityMismatch,
}

pub struct UartRx<'d, Dm> {
    num: u8,
    _lifetime: PhantomData<&'d mut Dm>,
}

impl<'d> UartRx<'d, Blocking> {
    pub fn new(uart: impl Into<AnyUart<'d>>, config: Config) -> Result<Self, ConfigError> {
        let num = uart.into().num;
        if config.baudrate == 0 {
            return Err(ConfigError::BaudrateNotSupported);
        }
        PORTS.lock().unwrap()[num as usize].baudrate = Some(config.baudrate);
        Ok(Self { num, _lifetime: PhantomData })
    }

    pub fn with_rx(self, rx: impl Into<AnyPin<'d>>) -> Self {
        PORTS.lock().unwrap()[self.num as usize].rx_pin = Some(rx.into().number());
        self
    }

    pub fn into_async(self) -> UartRx<'d, Async> {
        UartRx { num: self.num, _lifetime: PhantomData }
    }
}

impl<'d> UartRx<'d, Async> {
    /// Waits for at least one byte, then returns as many as are buffered and fit.
    pub async fn read_async(&mut self, buf: &mut [u8]) -> Result<usize, RxError> {
        if buf.is_empty() {
            return Ok(0);
        }
        poll_fn(|cx| {
            let mut ports = PORTS.lock().unwrap();
            let port = &mut ports[self.num as usize];
            if port.rx.is_empty() {
                port.rx_waker = Some(cx.waker().clone());
                return Poll::Pending;
            }
            let n = buf.len().min(port.rx.len());
            for (slot, byte) in buf.iter_mut().zip(port.rx.drain(..n)) {
                *slot = byte;
            }
            Poll::Ready(Ok(n))
        })
        .await
    }
}

// ---------------------------------------------------------------------------
// Model

pub(crate) struct Port {
    pub baudrate: Option<u32>,
    pub rx_pin: Option<u8>,
    pub rx: VecDeque<u8>,
    pub rx_waker: Option<Waker>,
}

pub(crate) static PORTS: Mutex<[Port; NUM_UARTS]> = Mutex::new(
    [const { Port { baudrate: None, rx_pin: None, rx: VecDeque::new(), rx_waker: None } };
        NUM_UARTS],
);
