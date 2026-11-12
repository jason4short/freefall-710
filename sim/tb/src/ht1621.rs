//! An HT1621 segment LCD controller on an SPI bus, write-only.
//!
//! Each chip-select frame starts with a 3-bit mode ID, most significant bit
//! first:
//!
//! * `100` command mode: one or more 9-bit commands follow (8 command bits
//!   and a don't-care bit). This model tracks system enable and LCD on/off;
//!   the other commands (bias, clock source, watchdog, tone, ...) are
//!   accepted and ignored.
//! * `101` write mode: a 6-bit RAM address follows, then 4-bit data words
//!   (D0 first) for that address and the ones after it. The address
//!   increments after each word and wraps around the 32-address RAM. A
//!   trailing partial word is dropped.
//!
//! Other modes (read, read-modify-write) are ignored.
//!
//! What each RAM bit lights up depends on the panel; that is up to the board.

use std::sync::{Arc, Mutex};

use esp_hal::sim::spi::{self, Bus, SpiDevice};

/// Number of 4-bit RAM addresses.
pub const RAM_SIZE: usize = 32;

/// The controller model.
pub struct Ht1621 {
    /// SPI bus the controller was attached to.
    bus: Bus,
    /// Display RAM, one 4-bit word per address (bit 0 is D0).
    ram: [u8; RAM_SIZE],
    system_enabled: bool,
    lcd_on: bool,
    /// Write-mode frames received.
    writes: u64,
}

impl Ht1621 {
    /// Attaches a controller to `bus`, as at power-on: system disabled,
    /// LCD off, RAM cleared.
    pub fn new(bus: Bus) -> Arc<Mutex<Self>> {
        let controller = Arc::new(Mutex::new(Self {
            bus,
            ram: [0; RAM_SIZE],
            system_enabled: false,
            lcd_on: false,
            writes: 0,
        }));
        spi::attach(bus, Box::new(Device(controller.clone())));
        controller
    }

    /// SPI bus the controller was attached to.
    pub fn bus(&self) -> Bus {
        self.bus
    }

    /// The display RAM, one 4-bit word per address (bit 0 is D0).
    pub fn ram(&self) -> [u8; RAM_SIZE] {
        self.ram
    }

    /// Whether the system oscillator is enabled (SYS EN / SYS DIS).
    pub fn system_enabled(&self) -> bool {
        self.system_enabled
    }

    /// Whether the LCD bias generator is on (LCD ON / LCD OFF).
    pub fn lcd_on(&self) -> bool {
        self.lcd_on
    }

    /// Number of write-mode frames received so far.
    pub fn writes(&self) -> u64 {
        self.writes
    }

    fn frame(&mut self, bytes: &[u8]) {
        let mut bits = Bits::new(bytes);
        match bits.take(3) {
            Some(0b100) => {
                while let Some(command) = bits.take(9) {
                    // The last bit is don't-care.
                    self.command((command >> 1) as u8);
                }
            }
            Some(0b101) => {
                let Some(mut address) = bits.take(6) else {
                    return;
                };
                self.writes += 1;
                while let Some(word) = bits.take_lsb_first(4) {
                    self.ram[address as usize % RAM_SIZE] = word as u8;
                    address += 1;
                }
            }
            _ => {}
        }
    }

    fn command(&mut self, command: u8) {
        match command {
            0b0000_0000 => self.system_enabled = false,
            0b0000_0001 => self.system_enabled = true,
            0b0000_0010 => self.lcd_on = false,
            0b0000_0011 => self.lcd_on = true,
            _ => {}
        }
    }
}

/// Attaches a shared [`Ht1621`] to an SPI bus: the stand-in owns its devices
/// as `Box<dyn SpiDevice>`.
struct Device(Arc<Mutex<Ht1621>>);

impl SpiDevice for Device {
    fn transfer(&mut self, tx: &[u8], _rx: &mut [u8]) {
        self.0.lock().unwrap().frame(tx);
    }
}

/// Reads a frame bit by bit, most significant bit of byte 0 first.
struct Bits<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Bits<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    fn bit(&mut self) -> Option<u32> {
        let byte = self.bytes.get(self.position / 8)?;
        let bit = (byte >> (7 - self.position % 8)) & 1;
        self.position += 1;
        Some(bit as u32)
    }

    fn has(&self, count: usize) -> bool {
        self.position + count <= self.bytes.len() * 8
    }

    /// The next `count` bits as a number, the first bit most significant.
    fn take(&mut self, count: usize) -> Option<u32> {
        if !self.has(count) {
            return None;
        }
        (0..count).try_fold(0, |value, _| Some(value << 1 | self.bit()?))
    }

    /// The next `count` bits as a number, the first bit least significant.
    fn take_lsb_first(&mut self, count: usize) -> Option<u32> {
        if !self.has(count) {
            return None;
        }
        (0..count).try_fold(0, |value, i| Some(value | self.bit()? << i))
    }
}
