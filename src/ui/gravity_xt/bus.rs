//! 8080 parallel bus to the TFT, driven by the I2S peripheral in LCD mode.
//!
//! The I2S DMA works in 32-bit words and sends the bytes of each word in the order 2, 3, 0, 1.
//! Every transfer is therefore a multiple of four bytes, and a byte that should be the `i`th one
//! on the wire is stored at index `i ^ 2`.

use embassy_futures::yield_now;
use esp_hal::Blocking;
use esp_hal::gpio::{AnyPin, Level, Output, OutputConfig};
use esp_hal::i2s::parallel::{I2sParallel, TxEightBits};
use esp_hal::peripherals::{DMA_I2S1, I2S1};
use esp_hal::time::Rate;
use static_cell::ConstStaticCell;

const WR_FREQUENCY: Rate = Rate::from_mhz(10);
/// The I2S clock idles low, the panel wants WR to idle high and latches data on its rising edge.
const WR_INVERTED: bool = true;
/// Bytes sent per DMA transfer. A multiple of four that fits in one DMA descriptor.
const CHUNK_LEN: usize = 4000;
const NOP: u8 = 0x00;

/// A DMA descriptor and the buffer it points to. Both have to be word aligned internal RAM.
#[repr(C, align(4))]
struct DmaMemory {
    /// Size and flags, buffer address, next descriptor address.
    descriptor: [u32; 3],
    buffer: [u8; CHUNK_LEN],
}

#[derive(Debug)]
pub struct BusError;

pub struct BusPins<'d> {
    /// D0 to D7
    pub data: [AnyPin<'d>; 8],
    pub wr: AnyPin<'d>,
    pub dc: AnyPin<'d>,
    pub cs: AnyPin<'d>,
    pub rd: AnyPin<'d>,
}

pub struct Bus<'d> {
    /// I2S1 peripheral is used to set up clocks and pin modes, but the HAL APIs are unreliable
    /// for small transfers used for display commands. So once we have used the I2sParallel HAL
    /// driver to set up the peripheral, we drive the hardware directly through register writes.
    _i2s: I2sParallel<'d, Blocking>,
    memory: &'static mut DmaMemory,
    dc: Output<'d>,
    _cs: Output<'d>,
    _rd: Output<'d>,
}

impl<'d> Bus<'d> {
    /// Must only be called once, the DMA memory is a static.
    pub fn new(i2s: I2S1<'d>, dma: DMA_I2S1<'d>, pins: BusPins<'d>) -> Self {
        static MEMORY: ConstStaticCell<DmaMemory> =
            ConstStaticCell::new(DmaMemory { descriptor: [0; 3], buffer: [0; CHUNK_LEN] });

        let [d0, d1, d2, d3, d4, d5, d6, d7] = pins.data;
        let data = TxEightBits::new(d0, d1, d2, d3, d4, d5, d6, d7);
        let wr = pins
            .wr
            .into_output_signal()
            .with_output_inverter(WR_INVERTED);

        Bus {
            _i2s: I2sParallel::new(i2s, dma, WR_FREQUENCY, data, wr),
            memory: MEMORY.take(),
            dc: Output::new(pins.dc, Level::High, OutputConfig::default()),
            // The panel is the only device on the bus, so it stays selected.
            _cs: Output::new(pins.cs, Level::Low, OutputConfig::default()),
            // Nothing is ever read from the panel.
            _rd: Output::new(pins.rd, Level::High, OutputConfig::default()),
        }
    }

    fn buffer(&mut self) -> &mut [u8] {
        &mut self.memory.buffer
    }

    pub fn write_command(&mut self, command: u8, params: &[u8]) -> Result<(), BusError> {
        // Padded with NOPs before the command, since any command sent after it would end it.
        self.buffer()[..4].copy_from_slice(&[NOP, command, NOP, NOP]);
        self.transfer(Level::Low, 4)?;

        if params.is_empty() {
            return Ok(());
        }

        // Padded with zeros after the parameters, the panel ignores parameters it doesn't expect.
        let len = params.len().next_multiple_of(4);
        let buf = self.buffer().get_mut(..len).ok_or(BusError)?;
        buf.fill(0);
        for (i, &param) in params.iter().enumerate() {
            buf[i ^ 2] = param;
        }
        self.transfer(Level::High, len)
    }

    /// Sends pixel data following a memory write command. Each pixel must already be in wire
    /// byte order (big endian), and there must be an even number of them.
    pub async fn write_pixels(
        &mut self,
        mut pixels: impl Iterator<Item = u16>,
    ) -> Result<(), BusError> {
        loop {
            let mut len = 0;
            for word in self.buffer().chunks_exact_mut(4) {
                let Some(first) = pixels.next() else {
                    break;
                };
                let second = pixels.next().unwrap_or(first);
                word[..2].copy_from_slice(&second.to_ne_bytes());
                word[2..].copy_from_slice(&first.to_ne_bytes());
                len += 4;
            }
            if len == 0 {
                return Ok(());
            }
            self.transfer(Level::High, len)?;

            // A full frame is around 80 transfers, let other tasks run between them.
            yield_now().await;
        }
    }
}

/// Transfers on the hardware: started and waited for through the I2S1 and DMA registers.
#[cfg(not(freefall_sim))]
mod hardware {
    use esp_hal::delay::Delay;
    use esp_hal::gpio::Level;
    use log::error;

    use super::{Bus, BusError, CHUNK_LEN, WR_FREQUENCY};

    /// Register reads to wait for the peripheral before giving up, a few milliseconds.
    const WAIT_SPINS: u32 = 100_000;

    const DESCRIPTOR_OWNER_DMA: u32 = 1 << 31;
    const DESCRIPTOR_EOF: u32 = 1 << 30;
    const DESCRIPTOR_LENGTH_SHIFT: u32 = 12;
    const LC_STATE0_OUT_EMPTY: u32 = 1 << 31;

    fn wait_for(mut condition: impl FnMut() -> bool) -> bool {
        (0..WAIT_SPINS).any(|_| condition())
    }

    impl Bus<'_> {
        fn regs(&self) -> &esp32::i2s0::RegisterBlock {
            // SAFETY: `_i2s` owns I2S1 and its DMA channel, and is not used after construction.
            unsafe { &*esp32::I2S1::ptr() }
        }

        fn fail(&mut self, stage: &str, len: usize) -> BusError {
            error!(
                "TFT bus transfer of {} bytes timed out waiting for {}",
                len, stage
            );
            BusError
        }

        /// Sends the first `len` bytes of the DMA buffer and waits for them to be clocked out.
        pub(super) fn transfer(&mut self, dc: Level, len: usize) -> Result<(), BusError> {
            debug_assert!(len.is_multiple_of(4) && len <= CHUNK_LEN);
            self.dc.set_level(dc);

            let descriptor = [
                DESCRIPTOR_OWNER_DMA
                    | DESCRIPTOR_EOF
                    | ((len as u32) << DESCRIPTOR_LENGTH_SHIFT)
                    | len as u32,
                self.memory.buffer.as_ptr() as u32,
                0,
            ];
            // SAFETY: Writing to memory this owns. Volatile as only the DMA reads it.
            unsafe { (&raw mut self.memory.descriptor).write_volatile(descriptor) };
            let descriptor_address = (&raw const self.memory.descriptor) as u32;

            let delay = Delay::new();
            let regs = self.regs();

            // Reset the transmitter, its FIFO and the DMA from whatever the last transfer left.
            regs.conf().modify(|_, w| w.tx_start().clear_bit());
            regs.conf().modify(|_, w| w.tx_reset().set_bit());
            delay.delay_micros(1);
            regs.conf().modify(|_, w| w.tx_reset().clear_bit());
            regs.conf().modify(|_, w| w.tx_fifo_reset().set_bit());
            regs.conf().modify(|_, w| w.tx_fifo_reset().clear_bit());
            regs.lc_conf().modify(|_, w| w.out_rst().set_bit());
            regs.lc_conf().modify(|_, w| w.out_rst().clear_bit());
            regs.lc_conf().modify(|_, w| {
                w.out_data_burst_en().clear_bit();
                w.outdscr_burst_en().set_bit();
                w.out_auto_wrback().clear_bit();
                w.check_owner().set_bit()
            });
            regs.int_clr().write(|w| {
                w.out_done().clear_bit_by_one();
                w.out_eof().clear_bit_by_one();
                w.out_dscr_err().clear_bit_by_one();
                w.out_total_eof().clear_bit_by_one()
            });

            // Start the DMA and wait for it to have moved data towards the transmit FIFO.
            regs.out_link()
                .modify(|_, w| unsafe { w.outlink_addr().bits(descriptor_address) });
            regs.out_link().modify(|_, w| w.outlink_start().set_bit());
            let dma_started = wait_for(|| {
                let int_raw = regs.int_raw().read();
                regs.lc_state0().read().bits() & LC_STATE0_OUT_EMPTY == 0
                    || int_raw.out_done().bit_is_set()
                    || int_raw.out_eof().bit_is_set()
                    || int_raw.out_total_eof().bit_is_set()
            });
            if !dma_started {
                return Err(self.fail("DMA start", len));
            }
            if regs.int_raw().read().out_dscr_err().bit_is_set() {
                return Err(self.fail("DMA descriptor", len));
            }
            delay.delay_micros(1);

            // Start clocking the data out. It takes a known time, so wait that long before checking
            // that the transmitter has gone idle rather than trying to catch it being busy.
            regs.conf().modify(|_, w| w.tx_start().set_bit());
            let byte_nanos = 1_000_000_000 / WR_FREQUENCY.as_hz();
            delay.delay_micros(len as u32 * byte_nanos / 1000 + 2);
            let finished = wait_for(|| regs.state().read().tx_idle().bit_is_set());
            regs.conf().modify(|_, w| w.tx_start().clear_bit());
            if !finished {
                return Err(self.fail("transmit idle", len));
            }
            Ok(())
        }
    }
}

/// Transfers in the simulator, which has no I2S peripheral to drive: the bytes go straight to the
/// testbench's panel model, in the order the I2S peripheral would put them on the bus.
#[cfg(freefall_sim)]
mod simulated {
    use esp_hal::gpio::Level;

    use super::{Bus, BusError, CHUNK_LEN};

    impl Bus<'_> {
        /// Sends the first `len` bytes of the DMA buffer.
        pub(super) fn transfer(&mut self, dc: Level, len: usize) -> Result<(), BusError> {
            debug_assert!(len.is_multiple_of(4) && len <= CHUNK_LEN);
            self.dc.set_level(dc);
            let mut wire = [0; CHUNK_LEN];
            for (i, byte) in wire[..len].iter_mut().enumerate() {
                *byte = self.memory.buffer[i ^ 2];
            }
            esp_hal::sim::parallel_bus::write(&wire[..len]);
            Ok(())
        }
    }
}
