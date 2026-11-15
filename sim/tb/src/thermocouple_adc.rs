//! The thermocouple ADC: a 24-bit converter on a two-wire interface.
//! It converts periodically (every 100 ms on the real hardware) and pulls its
//! data line low when a result is ready. The master then clocks out 27 bits,
//! the first 24 of which are the signed result. Anything else on the bus is
//! configuration which this model accepts but ignores.
//!
//! What the converter measures is up to the board: it samples an input
//! function at each conversion.

use std::sync::{Arc, Mutex};

use embassy_time::{Duration, Instant, Timer};
use esp_hal::sim::gpio;
use esp_hal::sim::spi::{self, Bus, RawTransaction, SpiDevice};
use freefall_sim_kernel::Sim;

/// Smallest code a conversion can produce.
pub const MIN_CODE: i32 = -0x80_0000;

/// Largest code a conversion can produce.
pub const MAX_CODE: i32 = 0x7F_FFFF;

/// Thermocouple ADC model
pub struct ThermocoupleAdc {
    /// Pin the converter's data-ready line drives.
    pub data_ready_pin: u8,
    /// Time from one conversion to the next.
    pub conversion_period: Duration,
    /// SPI bus the converter was attached to.
    bus: Bus,
    /// Result of the latest conversion.
    sampled_code: i32,
}

/// What the converter measures: the code a conversion produces, called at
/// each conversion. Codes outside 24 bits saturate.
pub type Input = Box<dyn FnMut() -> i32>;

impl ThermocoupleAdc {
    pub fn new(sim: &mut Sim, bus: Bus, data_ready_pin: u8, input: Input) -> Arc<Mutex<Self>> {
        let adc = Arc::new(Mutex::new(Self {
            data_ready_pin,
            conversion_period: Duration::from_millis(100),
            bus,
            sampled_code: 0,
        }));
        // No result ready yet.
        gpio::drive(data_ready_pin, true);
        spi::attach(bus, Box::new(Device(adc.clone())));
        sim.register_task(convert(adc.clone(), input));
        adc
    }

    /// SPI bus the converter was attached to.
    pub fn bus(&self) -> Bus {
        self.bus
    }
}

/// Attaches a shared [`ThermocoupleAdc`] to an SPI bus: the stand-in owns
/// its devices as `Box<dyn SpiDevice>`.
struct Device(Arc<Mutex<ThermocoupleAdc>>);

impl SpiDevice for Device {
    fn raw_transaction(&mut self, transaction: &RawTransaction) -> Vec<u8> {
        if transaction.command.is_some() || transaction.mosi_bits > 0 {
            // Configuration.
            return Vec::new();
        }
        let (result, data_ready_pin) = {
            let adc = self.0.lock().unwrap();
            (adc.sampled_code, adc.data_ready_pin)
        };
        // Reading the result releases the data-ready line.
        gpio::drive(data_ready_pin, true);
        (((result as u32) & 0xFF_FFFF) << 8).to_be_bytes().to_vec()
    }
}

/// Converts every conversion period and signals each result as ready.
async fn convert(adc: Arc<Mutex<ThermocoupleAdc>>, mut input: Input) {
    let mut next_conversion = Instant::now() + adc.lock().unwrap().conversion_period;
    loop {
        Timer::at(next_conversion).await;
        let code = input().clamp(MIN_CODE, MAX_CODE);
        let data_ready_pin = {
            let mut adc = adc.lock().unwrap();
            adc.sampled_code = code;
            next_conversion += adc.conversion_period;
            adc.data_ready_pin
        };
        // Data ready: a falling edge, even if the last result was never read.
        gpio::drive(data_ready_pin, true);
        gpio::drive(data_ready_pin, false);
    }
}
