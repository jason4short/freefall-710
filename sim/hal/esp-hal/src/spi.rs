//! SPI master.
//!
//! Transfers go to whatever device model the testbench attached to the bus.
//! Two paths reach it:
//!
//! * the byte API (`write`, `transfer_in_place_async`), one chip-select frame
//!   per call;
//! * the register block. Firmware that programs a transaction by hand (the
//!   thermocouple driver does, for 3-wire half-duplex) writes a plain-memory
//!   copy of the ESP32 SPI registers. Nothing can react to a write to
//!   `CMD.USR` at the moment it happens, so the transaction is carried out at
//!   the next `flush`, which is where such code waits for it to finish.

use core::marker::PhantomData;
use std::sync::{LazyLock, Mutex};

use esp32::spi2::RegisterBlock;

use crate::gpio::AnyPin;
use crate::sim::spi::{RawTransaction, SpiDevice};
use crate::time::Rate;
use crate::{Async, Blocking};

pub const NUM_BUSES: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    _0,
    _1,
    _2,
    _3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BitOrder {
    #[default]
    MsbFirst,
    LsbFirst,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    FifoSizeExeeded,
    Unsupported,
    Unknown,
}

pub mod master {
    pub use super::{AnySpi, Config, ConfigError, Info, Instance, Spi};
}

#[derive(Debug)]
pub struct AnySpi<'d> {
    bus: usize,
    _lifetime: PhantomData<&'d mut ()>,
}

impl<'d> From<crate::peripherals::SPI2<'d>> for AnySpi<'d> {
    fn from(_: crate::peripherals::SPI2<'d>) -> Self {
        Self { bus: 0, _lifetime: PhantomData }
    }
}

impl<'d> From<crate::peripherals::SPI3<'d>> for AnySpi<'d> {
    fn from(_: crate::peripherals::SPI3<'d>) -> Self {
        Self { bus: 1, _lifetime: PhantomData }
    }
}

/// Static facts about one SPI controller.
pub struct Info {
    pub register_block: *const RegisterBlock,
}

// The pointer is to leaked, never-freed memory that is only touched from the
// (single) simulation thread.
unsafe impl Sync for Info {}
unsafe impl Send for Info {}

static INFO: LazyLock<[Info; NUM_BUSES]> = LazyLock::new(|| {
    core::array::from_fn(|_| {
        // All-zero is a valid value for every register in the block.
        let block: &'static mut RegisterBlock =
            Box::leak(unsafe { Box::new_zeroed().assume_init() });
        Info { register_block: block }
    })
});

pub trait Instance {
    fn info(&self) -> &'static Info;
}

impl Instance for AnySpi<'_> {
    fn info(&self) -> &'static Info {
        &INFO[self.bus]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Config {
    frequency: Rate,
    mode: Mode,
    read_bit_order: BitOrder,
    write_bit_order: BitOrder,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            frequency: Rate::from_mhz(1),
            mode: Mode::_0,
            read_bit_order: BitOrder::MsbFirst,
            write_bit_order: BitOrder::MsbFirst,
        }
    }
}

impl Config {
    pub fn with_frequency(mut self, frequency: Rate) -> Self {
        self.frequency = frequency;
        self
    }
    pub fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }
    pub fn with_read_bit_order(mut self, order: BitOrder) -> Self {
        self.read_bit_order = order;
        self
    }
    pub fn with_write_bit_order(mut self, order: BitOrder) -> Self {
        self.write_bit_order = order;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigError {
    FrequencyOutOfRange,
}

pub struct Spi<'d, Dm> {
    bus: usize,
    _lifetime: PhantomData<&'d mut Dm>,
}

impl<'d> Spi<'d, Blocking> {
    pub fn new(spi: impl Into<AnySpi<'d>>, config: Config) -> Result<Self, ConfigError> {
        if config.frequency.as_hz() == 0 || config.frequency.as_hz() > 80_000_000 {
            return Err(ConfigError::FrequencyOutOfRange);
        }
        let bus = spi.into().bus;
        BUSES.lock().unwrap()[bus].config = Some(config);
        Ok(Self { bus, _lifetime: PhantomData })
    }

    pub fn into_async(self) -> Spi<'d, Async> {
        Spi { bus: self.bus, _lifetime: PhantomData }
    }
}

impl<'d, Dm> Spi<'d, Dm> {
    fn route(self, f: impl FnOnce(&mut Pins)) -> Self {
        f(&mut BUSES.lock().unwrap()[self.bus].pins);
        self
    }

    pub fn with_sck(self, pin: impl Into<AnyPin<'d>>) -> Self {
        let pin = pin.into().number();
        self.route(|p| p.sck = Some(pin))
    }

    pub fn with_mosi(self, pin: impl Into<AnyPin<'d>>) -> Self {
        let pin = pin.into().number();
        self.route(|p| p.mosi = Some(pin))
    }

    pub fn with_miso(self, pin: impl Into<AnyPin<'d>>) -> Self {
        let pin = pin.into().number();
        self.route(|p| p.miso = Some(pin))
    }

    pub fn with_cs(self, pin: impl Into<AnyPin<'d>>) -> Self {
        let pin = pin.into().number();
        self.route(|p| p.cs = Some(pin))
    }

    /// Sends `words` as one chip-select frame, discarding what is read back.
    pub fn write(&mut self, words: &[u8]) -> Result<(), Error> {
        let mut rx = vec![0; words.len()];
        frame(self.bus, words, &mut rx);
        Ok(())
    }

    /// Sends `words` as one chip-select frame and replaces them with what was read.
    pub fn transfer(&mut self, words: &mut [u8]) -> Result<(), Error> {
        let tx = words.to_vec();
        frame(self.bus, &tx, words);
        Ok(())
    }

    pub fn flush(&mut self) -> Result<(), Error> {
        run_register_transaction(self.bus);
        Ok(())
    }
}

impl<'d> Spi<'d, Async> {
    pub async fn write_async(&mut self, words: &[u8]) -> Result<(), Error> {
        self.write(words)
    }

    pub async fn transfer_in_place_async(&mut self, words: &mut [u8]) -> Result<(), Error> {
        self.transfer(words)
    }

    pub async fn flush_async(&mut self) -> Result<(), Error> {
        self.flush()
    }
}

// ---------------------------------------------------------------------------
// Model

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Pins {
    pub sck: Option<u8>,
    pub mosi: Option<u8>,
    pub miso: Option<u8>,
    pub cs: Option<u8>,
}

pub(crate) struct Bus {
    pub config: Option<Config>,
    pub pins: Pins,
    pub device: Option<Box<dyn SpiDevice>>,
}

pub(crate) static BUSES: Mutex<[Bus; NUM_BUSES]> = Mutex::new(
    [const {
        Bus {
            config: None,
            pins: Pins { sck: None, mosi: None, miso: None, cs: None },
            device: None,
        }
    }; NUM_BUSES],
);

/// Level an undriven data line reads as.
const IDLE: u8 = 0xFF;

fn frame(bus: usize, tx: &[u8], rx: &mut [u8]) {
    rx.fill(IDLE);
    if let Some(device) = BUSES.lock().unwrap()[bus].device.as_mut() {
        device.transfer(tx, rx);
    }
}

/// Carries out the transaction described by the bus's register block, if
/// `CMD.USR` says one was started.
fn run_register_transaction(bus: usize) {
    let regs = unsafe { &*INFO[bus].register_block };
    if !regs.cmd().read().usr().bit_is_set() {
        return;
    }

    let user = regs.user().read();
    let user2 = regs.user2().read();
    let words: Vec<u8> = (0..16)
        .flat_map(|i| regs.w(i).read().bits().to_le_bytes())
        .collect();

    let mosi_bits = if user.usr_mosi().bit_is_set() {
        regs.mosi_dlen().read().usr_mosi_dbitlen().bits() as usize + 1
    } else {
        0
    };
    let transaction = RawTransaction {
        command: user.usr_command().bit_is_set().then(|| {
            (
                user2.usr_command_bitlen().bits() + 1,
                user2.usr_command_value().bits(),
            )
        }),
        mosi: words[..mosi_bits.div_ceil(8)].to_vec(),
        mosi_bits,
        miso_bits: if user.usr_miso().bit_is_set() {
            regs.miso_dlen().read().usr_miso_dbitlen().bits() as usize + 1
        } else {
            0
        },
        half_duplex: user.sio().bit_is_set(),
    };

    let mut miso = vec![IDLE; transaction.miso_bits.div_ceil(8)];
    if let Some(device) = BUSES.lock().unwrap()[bus].device.as_mut() {
        let reply = device.raw_transaction(&transaction);
        let n = reply.len().min(miso.len());
        miso[..n].copy_from_slice(&reply[..n]);
    }
    for (i, chunk) in miso.chunks(4).enumerate() {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        regs.w(i)
            .write(|w| unsafe { w.bits(u32::from_le_bytes(word)) });
    }

    regs.cmd().modify(|_, w| w.usr().clear_bit());
    regs.slave().modify(|_, w| w.trans_done().set_bit());
}
