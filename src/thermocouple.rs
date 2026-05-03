use esp_hal::{
    gpio::{Input, InputConfig, Pull, AnyPin},
    spi::{
        master::{Config, Spi, AnySpi, Instance},
        Mode,
    },
    time::Rate,
    Blocking,
};
use esp32::spi2::RegisterBlock;
use log::info;

pub struct Termocouple<'d> {
    spi: Spi<'d, Blocking>,
    regs: &'static RegisterBlock,
    sda_pin: AnyPin<'d>,
}

impl<'d> Termocouple<'d> {
    pub fn new(spi_periph: AnySpi<'d>, scl_pin: AnyPin<'d>, sda_pin: AnyPin<'d>) -> Self {
        let regs: &'static RegisterBlock = unsafe { &*spi_periph.info().register_block };

        let spi = Spi::new(
            spi_periph,
            Config::default()
                .with_frequency(Rate::from_khz(200))
                .with_mode(Mode::_1)
                .with_read_bit_order(esp_hal::spi::BitOrder::MsbFirst)
                .with_write_bit_order(esp_hal::spi::BitOrder::MsbFirst)
        )
        .expect("SPI2 init failed")
        .with_sck(scl_pin);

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
    pub async fn run(mut self) -> ! {
        let mut is_first = true;
        loop {
            // Idle: wait for the remote IC to pull SDA low
            let mut sda = Input::new(self.sda_pin.reborrow(), InputConfig::default().with_pull(Pull::Up));
            info!("Waiting for negedge");
            sda.wait_for_falling_edge().await;
            info!("Got negedge, starting transfer");

            // Reconfigure sda_pin for use by SPI
            self.spi = self.spi.with_sio0(unsafe { self.sda_pin.clone_unchecked() });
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
            while self.regs.cmd().read().usr().bit_is_set() {}
            let data = (u32::from_be(self.regs.w(0).read().bits()) >> 6) & (0x7ffffff);
            let value_unsigned = data >> 2;
            let value = if (data>>23) == 0 { value_unsigned as i32 } else { (value_unsigned | 0xff000000u32) as i32 };
            let sts = data & 0x3;
            info!("Got p1 value: {} sts: {:x}", value, sts);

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
                while self.regs.cmd().read().usr().bit_is_set() {}
                esp_hal::gpio::OutputSignal::HSPID.disconnect_from(&mut self.sda_pin);

                is_first = false;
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
                while self.regs.cmd().read().usr().bit_is_set() {}
                esp_hal::gpio::OutputSignal::HSPID.disconnect_from(&mut self.sda_pin);
                let status = (u32::from_be(self.regs.w(0).read().bits()) >> 23) & 0xff;
                info!("Got status value: {:x}", status);
            }
        }
    }
}

