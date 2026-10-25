//! Models the "UART ADC" used on the Gravity controllers.
//! Likely not a real ADC chip, but every 36ms it drives out a 16 byte frame
//! composed of a start byte 7 2-byte (12 bit) sample values, followed by a
//! check byte.

use std::sync::{Arc, Mutex};

use embassy_time::{Duration, Instant, Timer};
use esp_hal::sim::uart;
use freefall_sim_kernel::Sim;

/// Number of channels in a frame
pub const CHANNELS: usize = 7;

/// Largest value a channel can report (12 bits)
pub const FULL_SCALE: u16 = 4095;

/// The ADC model.
pub struct Adc {
    /// UART whose receiver the frames are sent to.
    pub uart: u8,
    /// What each channel reports.
    channels: [u16; CHANNELS],
    /// Time from the start of one frame to the start of the next.
    pub frame_period: Duration,
    /// Time to send one byte of a frame.
    pub byte_time: Duration,
}

impl Adc {
    pub fn new(sim: &mut Sim, uart: u8) -> Arc<Mutex<Self>> {
        let adc = Arc::new(Mutex::new(Self {
            uart,
            channels: [0; CHANNELS],
            frame_period: Duration::from_millis(36),
            // One byte at 9600 baud, 8N1.
            byte_time: Duration::from_micros(1042),
        }));
        sim.register_task(report(adc.clone()));
        adc
    }

    pub fn channel(&self, channel: usize) -> u16 {
        self.channels[channel]
    }

    pub fn set_channel(&mut self, channel: usize, value: u16) {
        assert!(value <= FULL_SCALE, "ADC value {value} is above full scale");
        self.channels[channel] = value;
    }

    /// Serialize `channel` values into the raw uart bytes
    fn frame(&self) -> [u8; 16] {
        let mut frame = [0u8; 16];
        frame[0] = 0xE1;
        for (bytes, value) in frame[1..15].chunks_mut(2).zip(self.channels) {
            bytes.copy_from_slice(&value.to_be_bytes());
        }
        frame[15] = frame[..15].iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
        frame
    }
}

/// Sends a frame every frame period, one byte at a time.
async fn report(adc: Arc<Mutex<Adc>>) {
    let mut next_frame = Instant::now() + adc.lock().unwrap().frame_period;
    loop {
        Timer::at(next_frame).await;
        let (uart, frame, frame_period, byte_time) = {
            let adc = adc.lock().unwrap();
            (adc.uart, adc.frame(), adc.frame_period, adc.byte_time)
        };
        next_frame += frame_period;
        for byte in frame {
            uart::push_rx(uart, &[byte]);
            Timer::after(byte_time).await;
        }
    }
}
