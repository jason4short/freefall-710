use esp_hal::{
    gpio::{Input, InputConfig, Pull, AnyPin},
    spi::{
        master::{Config, Spi, AnySpi, Instance},
        Mode,
    },
    time::Rate,
    Async,
};
use esp32::spi2::RegisterBlock;
use embassy_sync::signal::Signal;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;

#[allow(unused_imports)] // Allow unused log::info import we don't need to add every time for debugging
use log::info;

use crate::adc;
pub static THERMOCOUPLE_VALUE: Signal<CriticalSectionRawMutex, Option<f32>> = Signal::new();


pub struct Thermocouple<'d> {
    spi: Spi<'d, Async>,
    regs: &'static RegisterBlock,
    sda_pin: AnyPin<'d>,
}

impl<'d> Thermocouple<'d> {
    pub fn new(spi_periph: AnySpi<'d>, scl_pin: AnyPin<'d>, sda_pin: AnyPin<'d>) -> Self {
        let regs: &'static RegisterBlock = unsafe { &*spi_periph.info().register_block };

        let spi = Spi::new(
            spi_periph,
            Config::default()
                .with_frequency(Rate::from_khz(200))
                .with_mode(Mode::_1)
                .with_read_bit_order(esp_hal::spi::BitOrder::MsbFirst)
                .with_write_bit_order(esp_hal::spi::BitOrder::MsbFirst)
        ).unwrap()
        .with_sck(scl_pin)
        .into_async();

        regs.user().modify(|_, w| { w
            .usr_command().clear_bit()
            .usr_addr().clear_bit()
            .usr_dummy().clear_bit()
            .usr_mosi().clear_bit()
            .usr_miso().clear_bit()
            .sio().set_bit() // Enable half duplex mode
            .doutdin().clear_bit()
        });
        regs.user1().reset(); // zero dummy cycle count
        regs.user2().reset(); // zero command phase length/value

        Self {
            spi,
            regs,
            sda_pin: sda_pin
        }
    }

    /// Protocol loop — never returns.
    pub async fn read_sample(&mut self, is_first: bool) -> Option<i32> {
        // Wait for negedge on sda to start sample
        let mut sda = Input::new(self.sda_pin.reborrow(), InputConfig::default().with_pull(Pull::Up));
        sda.wait_for_falling_edge().await;

        // Reconfigure sda_pin for use by SPI
        //self.spi = self.spi.with_sio0(unsafe { self.sda_pin.clone_unchecked() });
        esp_hal::gpio::InputSignal::HSPID.connect_to(&mut self.sda_pin);
        esp_hal::gpio::OutputSignal::HSPID.connect_to(&mut self.sda_pin);

        // Setup for data phase
        self.regs.miso_dlen().write(|w| unsafe { w.usr_miso_dbitlen().bits(26) });
        self.regs.user().modify(|_, w| {w
            .sio().set_bit()
            .usr_miso().set_bit()
            .doutdin().clear_bit()
            .usr_mosi().clear_bit()
            .usr_dummy().clear_bit()
            .usr_addr().clear_bit()
            .usr_command().clear_bit()
        });

        // Start transfer
        self.regs.cmd().modify(|_, w| w.usr().set_bit());
        self.spi.flush_async().await.unwrap();
        while self.regs.cmd().read().usr().bit_is_set() {}
        let value_unsigned = ((u32::from_be(self.regs.w(0).read().bits()) >> 6) & (0x7ffffff)) >> 2;
        let result = if value_unsigned == 0x7fffff {
            None
        } else if (value_unsigned>>23) == 0 {
            Some(value_unsigned as i32)
        } else {
            Some((value_unsigned | 0xff000000u32) as i32)
        };

        // Setup for command phase
        if is_first {
            self.regs.user2().modify(|_, w| unsafe { w
                .usr_command_bitlen().bits(1)
                .usr_command_value().bits(0)
            });
            self.regs.w(0).write(|w| unsafe { w.bits(0x04cbu32) });
            self.regs.mosi_dlen().write(|w| unsafe { w.usr_mosi_dbitlen().bits(15) });
            self.regs.miso_dlen().write(|w| unsafe { w.usr_miso_dbitlen().bits(0) });
            self.regs.user().modify(|_, w| { w
                .sio().set_bit()
                .usr_mosi().set_bit()
                .usr_miso().set_bit()
                .usr_command().set_bit()
                .usr_dummy().clear_bit()
                .usr_addr().clear_bit()
                .doutdin().clear_bit()
            });

            // Start the transfer
            self.regs.cmd().modify(|_, w| w.usr().set_bit());
            self.spi.flush_async().await.unwrap();
            esp_hal::gpio::OutputSignal::HSPID.disconnect_from(&mut self.sda_pin);
        } else {
            self.regs.user2().modify(|_, w| unsafe { w
                .usr_command_bitlen().bits(1)
                .usr_command_value().bits(0)
            });
            self.regs.w(0).write(|w| unsafe { w.bits(0xacu32) });
            self.regs.mosi_dlen().write(|w| unsafe { w.usr_mosi_dbitlen().bits(6) });
            self.regs.miso_dlen().write(|w| unsafe { w.usr_miso_dbitlen().bits(9) });
            self.regs.user().modify(|_, w| { w
                .sio().set_bit()
                .usr_mosi().set_bit()
                .usr_miso().set_bit()
                .usr_command().set_bit()
                .usr_dummy().clear_bit()
                .usr_addr().clear_bit()
                .doutdin().clear_bit()
            });

            // Start the transfer
            self.regs.cmd().modify(|_, w| w.usr().set_bit());
            self.spi.flush_async().await.unwrap();
            let _status = (u32::from_be(self.regs.w(0).read().bits()) >> 23) & 0xff;
        }

        result
    }

    fn value_to_degrees_c(value: i32, cold_temp: f32) -> f32 {
        ((value as f32) * 0.0025) + cold_temp
    }
}

#[embassy_executor::task]
pub async fn thermocouple_task(mut thermo: Thermocouple<'static>) {
    let mut is_first = true;
    loop {
        let result = thermo.read_sample(is_first).await;
        THERMOCOUPLE_VALUE.signal(result.map(|val|
            Thermocouple::value_to_degrees_c(val, adc::BOARD_TEMP.lock(|temp| temp.borrow().clone()))
        ));
        is_first = false;
    }
}
