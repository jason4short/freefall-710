use core::cell::RefCell;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::Duration;
use esp_hal::{
    Async,
    gpio::{AnyPin, Input, InputConfig, Pull},
    spi::{
        Mode,
        master::{AnySpi, Config, Instance, Spi},
    },
    time::Rate,
};
use esp32::spi2::RegisterBlock;
use heapless::Vec;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::{error, info};

use crate::adc;
use crate::device_config::{self, DeviceConfig, ThermocoupleCalibration};
pub static THERMOCOUPLE_VALUE: Signal<CriticalSectionRawMutex, Option<f32>> = Signal::new();
pub static RAW_VALUE: Mutex<CriticalSectionRawMutex, RefCell<Option<i32>>> =
    Mutex::new(RefCell::new(None));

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
                .with_write_bit_order(esp_hal::spi::BitOrder::MsbFirst),
        )
        .unwrap()
        .with_sck(scl_pin)
        .into_async();

        regs.user().modify(|_, w| {
            w.usr_command()
                .clear_bit()
                .usr_addr()
                .clear_bit()
                .usr_dummy()
                .clear_bit()
                .usr_mosi()
                .clear_bit()
                .usr_miso()
                .clear_bit()
                .sio()
                .set_bit() // Enable half duplex mode
                .doutdin()
                .clear_bit()
        });
        regs.user1().reset(); // zero dummy cycle count
        regs.user2().reset(); // zero command phase length/value

        Self { spi, regs, sda_pin }
    }

    pub async fn read_sample(&mut self, is_first: bool) -> Option<i32> {
        // Wait for negedge on sda to start sample
        let mut sda = Input::new(
            self.sda_pin.reborrow(),
            InputConfig::default().with_pull(Pull::Up),
        );
        match embassy_time::with_timeout(Duration::from_secs(1), sda.wait_for_falling_edge()).await
        {
            Ok(()) => {}
            Err(_) => {
                error!("Trigger wait timeout");
                return None;
            }
        }

        // Reconfigure sda_pin for use by SPI
        //self.spi = self.spi.with_sio0(unsafe { self.sda_pin.clone_unchecked() });
        esp_hal::gpio::InputSignal::HSPID.connect_to(&self.sda_pin);
        esp_hal::gpio::OutputSignal::HSPID.connect_to(&self.sda_pin);

        // Setup for data phase
        self.regs
            .miso_dlen()
            .write(|w| unsafe { w.usr_miso_dbitlen().bits(26) });
        self.regs
            .mosi_dlen()
            .write(|w| unsafe { w.usr_mosi_dbitlen().bits(26) });
        self.regs.user().modify(|_, w| {
            w.sio()
                .set_bit()
                .usr_miso()
                .set_bit()
                .doutdin()
                .clear_bit()
                .usr_mosi()
                .clear_bit()
                .usr_dummy()
                .clear_bit()
                .usr_addr()
                .clear_bit()
                .usr_command()
                .clear_bit()
        });

        // Start transfer
        self.regs.slave().modify(|_, w| w.trans_done().clear_bit());
        self.regs.cmd().modify(|_, w| w.usr().set_bit());
        match embassy_time::with_timeout(Duration::from_secs(1), self.spi.flush_async()).await {
            Ok(result) => {
                result.unwrap();
            }
            Err(_) => {
                error!("SPI flush timeout (data phase)");
                esp_hal::gpio::OutputSignal::HSPID.disconnect_from(&self.sda_pin);
                return None;
            }
        }
        let value_unsigned = ((u32::from_be(self.regs.w(0).read().bits()) >> 6) & (0x7ffffff)) >> 2;
        let result = if value_unsigned == 0x7fffff {
            None
        } else if (value_unsigned >> 23) == 0 {
            Some(value_unsigned as i32)
        } else {
            Some((value_unsigned | 0xff000000u32) as i32)
        };

        // Setup for command phase
        if is_first {
            self.regs.user2().modify(|_, w| unsafe {
                w.usr_command_bitlen().bits(1).usr_command_value().bits(0)
            });
            self.regs.w(0).write(|w| unsafe { w.bits(0x04cbu32) });
            self.regs
                .mosi_dlen()
                .write(|w| unsafe { w.usr_mosi_dbitlen().bits(15) });
            self.regs
                .miso_dlen()
                .write(|w| unsafe { w.usr_miso_dbitlen().bits(15) });
            self.regs.user().modify(|_, w| {
                w.sio()
                    .set_bit()
                    .usr_mosi()
                    .set_bit()
                    .usr_miso()
                    .set_bit()
                    .usr_command()
                    .set_bit()
                    .usr_dummy()
                    .clear_bit()
                    .usr_addr()
                    .clear_bit()
                    .doutdin()
                    .clear_bit()
            });

            // Start the transfer
            self.regs.slave().modify(|_, w| w.trans_done().clear_bit());
            self.regs.cmd().modify(|_, w| w.usr().set_bit());
            match embassy_time::with_timeout(Duration::from_secs(1), self.spi.flush_async()).await {
                Ok(result) => {
                    result.unwrap();
                }
                Err(_) => {
                    error!("SPI flush timeout (first cmd phase)");
                    esp_hal::gpio::OutputSignal::HSPID.disconnect_from(&self.sda_pin);
                    return None;
                }
            }
            esp_hal::gpio::OutputSignal::HSPID.disconnect_from(&self.sda_pin);
        } else {
            self.regs.user2().modify(|_, w| unsafe {
                w.usr_command_bitlen().bits(1).usr_command_value().bits(0)
            });
            self.regs.w(0).write(|w| unsafe { w.bits(0xacu32) });
            self.regs
                .mosi_dlen()
                .write(|w| unsafe { w.usr_mosi_dbitlen().bits(6) });
            self.regs
                .miso_dlen()
                .write(|w| unsafe { w.usr_miso_dbitlen().bits(9) });
            self.regs.user().modify(|_, w| {
                w.sio()
                    .set_bit()
                    .usr_mosi()
                    .set_bit()
                    .usr_miso()
                    .set_bit()
                    .usr_command()
                    .set_bit()
                    .usr_dummy()
                    .clear_bit()
                    .usr_addr()
                    .clear_bit()
                    .doutdin()
                    .clear_bit()
            });

            // Start the transfer
            self.regs.slave().modify(|_, w| w.trans_done().clear_bit());
            self.regs.cmd().modify(|_, w| w.usr().set_bit());
            match embassy_time::with_timeout(Duration::from_secs(1), self.spi.flush_async()).await {
                Ok(result) => {
                    result.unwrap();
                }
                Err(_) => {
                    error!("SPI flush timeout (cmd phase)");
                    esp_hal::gpio::OutputSignal::HSPID.disconnect_from(&self.sda_pin);
                    return None;
                }
            }
            let _status = (u32::from_be(self.regs.w(0).read().bits()) >> 23) & 0xff;
            esp_hal::gpio::OutputSignal::HSPID.disconnect_from(&self.sda_pin);
        }

        result
    }

    fn value_to_degrees_c(value: i32, cold_temp: f32, cal: &ThermocoupleCalibration) -> f32 {
        let uncorrected_temp_c = (value as f32 * cal.scale) + cal.offset + cold_temp;

        uncorrected_temp_c
            + match cal
                .cal_curve
                .iter()
                .position(|p| uncorrected_temp_c < p.temp_c)
            {
                None => {
                    // Above last point (or empty curve), fixed at last offset (of zero if empty)
                    cal.cal_curve.last().map_or(0.0, |p| p.offset_c)
                }
                Some(0) => {
                    // Below first point, fixed at first offset
                    cal.cal_curve[0].offset_c
                }
                Some(i) => {
                    // In between two points, interpolate
                    let slope = (cal.cal_curve[i].offset_c - cal.cal_curve[i - 1].offset_c)
                        / (cal.cal_curve[i].temp_c - cal.cal_curve[i - 1].temp_c);
                    cal.cal_curve[i - 1].offset_c
                        + slope * (uncorrected_temp_c - cal.cal_curve[i - 1].temp_c)
                }
            }
    }
}

#[embassy_executor::task]
pub async fn thermocouple_task(mut thermo: Thermocouple<'static>) {
    let mut is_first = true;
    let mut samples = Vec::<i32, 12>::new();
    let mut last_sample_bad = false;

    // Latest device config, read fresh on each calculation so calibration
    // changes take effect without restarting the task.
    let mut config_rcvr = device_config::DEVICE_CONFIG.anon_receiver();
    loop {
        let sample = thermo.read_sample(is_first).await;
        RAW_VALUE.lock(|raw| raw.replace(sample));
        match sample {
            Some(sample) => {
                _ = samples.push(sample);
                last_sample_bad = false;
            }
            None => {
                if !last_sample_bad {
                    error!("Thermocouple read error");
                }
                last_sample_bad = true;
                THERMOCOUPLE_VALUE.signal(None);
                samples.clear();
            }
        };

        if samples.is_full() {
            let (min, max, sum) = samples
                .iter()
                .fold((i32::MAX, i32::MIN, 0i64), |(min, max, sum), &v| {
                    (min.min(v), max.max(v), sum + v as i64)
                });
            let avg = ((sum - min as i64 - max as i64) / (samples.len() as i64 - 2)) as i32;
            let config = config_rcvr.try_get().unwrap_or_else(DeviceConfig::default);
            let grill_temp = Thermocouple::value_to_degrees_c(
                avg,
                adc::BOARD_TEMP.lock(|temp| *temp.borrow()),
                &config.thermocouple_cal,
            );
            THERMOCOUPLE_VALUE.signal(Some(grill_temp));
            samples.clear();
        }
        is_first = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_config::ThermistorCalCurvePoint;

    fn cal(scale: f32, offset: f32, curve: &[(f32, f32)]) -> ThermocoupleCalibration {
        let curve: Vec<ThermistorCalCurvePoint, 16> = curve
            .iter()
            .map(|&(temp_c, offset_c)| ThermistorCalCurvePoint { temp_c, offset_c })
            .collect();
        ThermocoupleCalibration { scale, offset, cal_curve: curve }
    }

    #[track_caller]
    fn assert_near(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() <= 1e-3,
            "got {actual}, expected {expected}"
        );
    }

    #[freefall_test::test]
    fn scale_offset_and_cold_junction_applied() {
        let cal = cal(0.01, 2.0, &[]);
        // 10000 counts at 0.01 C each, plus the offset, plus the cold junction.
        assert_near(Thermocouple::value_to_degrees_c(10000, 25.0, &cal), 127.0);
        assert_near(Thermocouple::value_to_degrees_c(-1000, 25.0, &cal), 17.0);
        assert_near(Thermocouple::value_to_degrees_c(0, 30.0, &cal), 32.0);
    }

    #[freefall_test::test]
    fn calibration_curve_is_piecewise_linear_and_flat_outside() {
        let cal = cal(1.0, 0.0, &[(100.0, 10.0), (200.0, 20.0), (300.0, 0.0)]);
        let read = |raw_c: i32| Thermocouple::value_to_degrees_c(raw_c, 0.0, &cal);
        // Below the first point: the first offset.
        assert_near(read(50), 60.0);
        // On and between points: interpolated.
        assert_near(read(100), 110.0);
        assert_near(read(150), 165.0);
        assert_near(read(200), 220.0);
        assert_near(read(250), 260.0);
        // At and above the last point: the last offset.
        assert_near(read(300), 300.0);
        assert_near(read(400), 400.0);
    }

    #[freefall_test::test]
    fn curve_applies_to_the_reading_after_offset_and_cold_junction() {
        // The raw reading is 90 C, but with the cold junction it is 110 C,
        // so the curve point at 100 C is passed.
        let cal = cal(1.0, 0.0, &[(100.0, 0.0), (200.0, 100.0)]);
        assert_near(Thermocouple::value_to_degrees_c(90, 20.0, &cal), 120.0);
    }

    #[freefall_test::test]
    fn default_curve_matches_the_testbench_model() {
        // The testbench drives temperatures through its own copy of the
        // curve; both must agree for the system tests to mean anything.
        let config = DeviceConfig::default();
        let curve = crate::tests::thermocouple_correction(&config);
        let cal = ThermocoupleCalibration { scale: 1.0, offset: 0.0, ..config.thermocouple_cal };
        for raw_c in [0, 50, 107, 150, 204, 250, 316, 360, 400] {
            assert_near(
                Thermocouple::value_to_degrees_c(raw_c, 0.0, &cal),
                curve.correct(raw_c as f32),
            );
        }
    }
}
