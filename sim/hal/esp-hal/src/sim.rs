//! Testbench side of the peripheral models: drive what the board would drive,
//! observe what the firmware outputs. Nothing here exists in the real crate.

pub use crate::system::SoftwareReset;

/// Sets the factory MAC address reported by the eFuses.
pub fn set_mac(mac: [u8; 6]) {
    *crate::efuse::MAC.lock().unwrap() = mac;
}

/// Seeds the stand-in for the hardware random number generator.
pub fn seed_rng(seed: u64) {
    crate::rng::STATE.store(seed | 1, std::sync::atomic::Ordering::Relaxed);
}

pub mod gpio {
    use crate::gpio::{PINS, update};

    /// Drives a pin from outside the chip. Overrides the firmware's own drive
    /// and the pull resistor until [`release`]d.
    pub fn drive(pin: u8, high: bool) {
        update(pin, |p| p.ext = Some(high));
    }

    /// Stops driving a pin from outside.
    pub fn release(pin: u8) {
        update(pin, |p| p.ext = None);
    }

    /// The level currently on the pin.
    pub fn level(pin: u8) -> bool {
        crate::gpio::level(pin)
    }

    /// What the firmware is driving onto the pin, if it is an output.
    pub fn output(pin: u8) -> Option<bool> {
        PINS.lock().unwrap()[pin as usize].out
    }

    /// Waits for the level on the pin to change, whoever changes it.
    pub async fn wait_for_change(pin: u8) {
        crate::gpio::wait_for_edge(pin, true, true).await
    }
}

pub mod uart {
    use crate::uart::PORTS;

    /// Delivers bytes to a UART's receiver, as if they had just arrived on
    /// its RX pin.
    pub fn push_rx(uart: u8, bytes: &[u8]) {
        let waker = {
            let mut ports = PORTS.lock().unwrap();
            let port = &mut ports[uart as usize];
            port.rx.extend(bytes);
            port.rx_waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// The baud rate the firmware configured, once it has opened the port.
    pub fn baudrate(uart: u8) -> Option<u32> {
        PORTS.lock().unwrap()[uart as usize].baudrate
    }

    /// The pin the firmware routed the receiver to.
    pub fn rx_pin(uart: u8) -> Option<u8> {
        PORTS.lock().unwrap()[uart as usize].rx_pin
    }
}

pub mod spi {
    use crate::spi::BUSES;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Bus {
        Spi2 = 0,
        Spi3 = 1,
    }

    /// A transaction the firmware set up by writing the SPI registers
    /// directly. Data is in wire order, most significant bit of byte 0 first.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct RawTransaction {
        /// Command phase: number of bits and their value.
        pub command: Option<(u8, u16)>,
        pub mosi: Vec<u8>,
        pub mosi_bits: usize,
        /// Number of bits the master clocks in after the output phases.
        pub miso_bits: usize,
        /// Input and output share one data line.
        pub half_duplex: bool,
    }

    /// A device on an SPI bus.
    pub trait SpiDevice: Send {
        /// One chip-select frame from the byte API. `rx` is pre-filled with
        /// the idle level; write to it what the device shifts out.
        fn transfer(&mut self, tx: &[u8], rx: &mut [u8]) {
            let _ = (tx, rx);
        }

        /// A register-programmed transaction. Returns the bits shifted out
        /// during the input phase, most significant bit of byte 0 first.
        fn raw_transaction(&mut self, transaction: &RawTransaction) -> Vec<u8> {
            let _ = transaction;
            Vec::new()
        }
    }

    /// Connects a device model to a bus, replacing any previous one.
    pub fn attach(bus: Bus, device: Box<dyn SpiDevice>) {
        BUSES.lock().unwrap()[bus as usize].device = Some(device);
    }

    /// The pins the firmware routed the bus to: (sck, mosi, miso, cs).
    pub fn pins(bus: Bus) -> (Option<u8>, Option<u8>, Option<u8>, Option<u8>) {
        let p = BUSES.lock().unwrap()[bus as usize].pins;
        (p.sck, p.mosi, p.miso, p.cs)
    }
}

/// Fake 8-bit parallel output bus interface.
/// This is used for Gravity XT TFT simulations in place of the I2S peripheral
/// model. Since we can't use the HAL as an interface boundary, that boundary
/// is defined in the firmware itself, and the sim side of that interface
/// interfaces with the simulation through this API.
pub mod parallel_bus {
    use std::sync::Mutex;

    /// A device on the bus.
    pub trait ParallelDevice: Send {
        /// Bytes clocked out by one transfer, in the order they were on the
        /// bus. Control lines (chip select, data/command) are plain GPIOs the
        /// device reads for itself.
        fn write(&mut self, bytes: &[u8]);
    }

    static DEVICE: Mutex<Option<Box<dyn ParallelDevice>>> = Mutex::new(None);

    /// Connects a device model to the bus, replacing any previous one.
    pub fn attach(device: Box<dyn ParallelDevice>) {
        *DEVICE.lock().unwrap() = Some(device);
    }

    /// Clocks `bytes` out on the bus, to the attached device if there is one.
    pub fn write(bytes: &[u8]) {
        if let Some(device) = DEVICE.lock().unwrap().as_mut() {
            device.write(bytes);
        }
    }
}

pub mod mcpwm {
    use crate::mcpwm::STATE;

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct PwmOutput {
        pub pin: u8,
        pub frequency_hz: u32,
        /// Fraction of the period the output is high, 0.0 to 1.0.
        pub duty: f32,
    }

    /// The waveform on an MCPWM0 operator's A output, once it is configured
    /// and its timer is running.
    pub fn output_a(operator: usize) -> Option<PwmOutput> {
        let state = STATE.lock().unwrap();
        let op = state.operators[operator];
        let timer = state.timers[op.timer as usize];
        if !timer.running {
            return None;
        }
        let ticks = timer.period as f32 + 1.0;
        let pin = op.pin_a?;
        // Only while the pin is still routed to the generator.
        if !crate::gpio::PINS.lock().unwrap()[pin as usize].peripheral_output {
            return None;
        }
        Some(PwmOutput {
            pin,
            frequency_hz: timer.frequency_hz,
            duty: (op.timestamp_a as f32 / ticks).min(1.0),
        })
    }
}

pub mod ledc {
    use crate::ledc::STATE;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct PwmOutput {
        pub pin: u8,
        pub frequency_hz: u32,
        pub duty_pct: u8,
    }

    /// The waveform on an LEDC channel, once it is configured.
    pub fn channel(channel: usize) -> Option<PwmOutput> {
        let state = STATE.lock().unwrap();
        let ch = state.channels[channel]?;
        Some(PwmOutput {
            pin: ch.pin,
            frequency_hz: state.timer_hz[ch.timer as usize]?,
            duty_pct: ch.duty_pct,
        })
    }
}

pub mod pcnt {
    /// A pulse counter unit's current count.
    pub fn count(unit: usize) -> i16 {
        crate::pcnt::UNITS.lock().unwrap()[unit].count
    }
}
