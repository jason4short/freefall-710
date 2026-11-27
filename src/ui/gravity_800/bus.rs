//! SPI link to the HT1621 that drives the segment LCD.

use esp_hal::Async;
use esp_hal::gpio::AnyPin;
use esp_hal::spi::master::{AnySpi, Config as SpiConfig, Spi};
use esp_hal::spi::{BitOrder as SpiBitOrder, Mode as SpiMode};
use esp_hal::time::Rate;

/// Number of bytes of segment data the LCD uses.
#[cfg(not(model = "electric_710"))]
pub const SEGMENT_BYTES: usize = 10;
/// The 710 glass uses the whole 32-nibble display RAM (stock firmware layout).
#[cfg(model = "electric_710")]
pub const SEGMENT_BYTES: usize = crate::electric_710::LCD_BYTES;

/// WR clock for the LCD driver. The 710's HT1621-class driver runs at 3.3 V, where the
/// datasheet limit is about 150 kHz; at 1 MHz it ignores every command (blank glass).
#[cfg(not(model = "electric_710"))]
const LCD_CLOCK: Rate = Rate::from_mhz(1);
#[cfg(model = "electric_710")]
const LCD_CLOCK: Rate = Rate::from_khz(100);

pub struct Bus<'a> {
    spi: Spi<'a, Async>,
}

impl<'a> Bus<'a> {
    pub fn new(
        spi_periph: AnySpi<'a>,
        sck_pin: AnyPin<'a>,
        mosi_pin: AnyPin<'a>,
        cs_pin: AnyPin<'a>,
    ) -> Self {
        let spi = Spi::new(
            spi_periph,
            SpiConfig::default()
                .with_frequency(LCD_CLOCK)
                .with_mode(SpiMode::_3) // Drive on fallint edge, sample on rising edge, clock idle high
                .with_write_bit_order(SpiBitOrder::MsbFirst),
        )
        .unwrap()
        .with_sck(sck_pin)
        .with_mosi(mosi_pin)
        .with_cs(cs_pin)
        .into_async();

        Bus { spi }
    }

    pub fn write_command(&mut self, command: [u8; 2]) {
        let _ = self.spi.write(&command);
    }

    /// Writes the state of every segment.
    #[cfg(model = "electric_710")]
    pub async fn write_segments(&mut self, segments: &[u8; SEGMENT_BYTES]) {
        let mut frame = crate::electric_710::ht1621_frame(segments);
        self.spi.transfer_in_place_async(&mut frame).await.unwrap();
        self.spi.flush_async().await.unwrap();
    }

    #[cfg(not(model = "electric_710"))]
    pub async fn write_segments(&mut self, segments: &[u8; SEGMENT_BYTES]) {
        let mut display_data = [0u8; 32];
        display_data[0] = 0xA0;
        display_data[17..27].copy_from_slice(segments);
        self.spi
            .transfer_in_place_async(&mut display_data)
            .await
            .unwrap();
        self.spi.flush_async().await.unwrap();
    }
}
