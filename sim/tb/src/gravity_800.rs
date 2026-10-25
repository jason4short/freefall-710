//! The Gravity 800 controller board testbench model, also used in the 1150.
//! The ESP32 module, controller board components, and grill model.

use std::path::Path;
use std::sync::{Arc, Mutex};

pub use crate::adc::Adc;
pub use crate::esp32::Esp32;
pub use crate::flash::Flash;
pub use crate::thermocouple_adc::ThermocoupleAdc;
use esp_hal::sim::spi::Bus;
use freefall_sim_kernel::Sim;

/// Size of the flash chip on the board's ESP32 module.
pub const FLASH_SIZE: usize = 8 * 1024 * 1024;

/// UART the front-panel ADC reports on.
const ADC_UART: u8 = 1;

/// Pin the thermocouple ADC's data-ready line is wired to.
const THERMOCOUPLE_DATA_READY_PIN: u8 = 4;

/// Front-panel buttons
/// None indicates no buttons are pressed
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    None,
    Timer,
    Probe,
    Temp,
    Enter,
    Connect,
}

impl Button {
    /// ADC reading the resistor ladder produces with this button held.
    fn adc_code(self) -> u16 {
        match self {
            Button::None => 4095,
            Button::Timer => 3690,
            Button::Probe => 2890,
            Button::Temp => 1820,
            Button::Enter => 950,
            Button::Connect => 290,
        }
    }
}

/// An NTC thermistor on the low side of a divider, read by a 12-bit ADC.
struct NtcDivider {
    r0_ohm: f32,
    t0_c: f32,
    beta: f32,
    r_high_ohm: f32,
}

impl NtcDivider {
    /// The 10k NTC on the controller board.
    const BOARD: Self = Self { r0_ohm: 10_000.0, t0_c: 25.0, beta: 4104.0, r_high_ohm: 10_000.0 };
    /// A meat probe.
    const PROBE: Self = Self { r0_ohm: 230_795.0, t0_c: 25.0, beta: 4331.0, r_high_ohm: 47_000.0 };

    fn adc_code(&self, temp_c: f32) -> u16 {
        let r = self.r0_ohm
            * (self.beta * (1.0 / (temp_c + 273.15) - 1.0 / (self.t0_c + 273.15))).exp();
        (4096.0 * r / (r + self.r_high_ohm))
            .round()
            .clamp(0.0, 4095.0) as u16
    }
}

/// ADC reading of an empty probe jack: the input floats to full scale.
const PROBE_UNPLUGGED: u16 = 4095;

/// Thermocouple amplifier output per degree C between the hot junction and
/// the board (the cold junction), in thermocouple ADC codes.
const THERMOCOUPLE_CODES_PER_C: f32 = 9.0 / (5.0 * 0.003_905_430_7);

/// What the thermocouple ADC reads with no thermocouple connected: the
/// input is pulled to positive full scale.
const THERMOCOUPLE_OPEN: i32 = crate::thermocouple_adc::MAX_CODE;

/// Handle onto the board's models. There can only be one per process.
pub struct TestBench {
    // Hardware model structs
    pub esp32: Esp32,
    pub flash: Flash,
    pub adc: Arc<Mutex<Adc>>,
    pub thermocouple_adc: Arc<Mutex<ThermocoupleAdc>>,

    // The physical inputs to the controller,
    board_temp_c: f32,
    thermocouple_c: Option<f32>,
    probe_c: [Option<f32>; 4],
    button: Button,
}

impl TestBench {
    /// Constructs the board on `sim`: initializes hardware model state, and
    /// registers any runtime tasks that are needed.
    ///
    /// The path of a partition table CSV must be provided so that the flash
    /// model can be initialized with a valid partition table.
    ///
    /// The board starts at 25 C, with the thermocouple at 25 C, no probes
    /// plugged in, and no button held.
    pub fn new(sim: &mut Sim, partition_table: impl AsRef<Path>) -> Self {
        let flash = Flash::new(FLASH_SIZE);
        flash.write_partition_table(partition_table);
        let testbench = Self {
            esp32: Esp32::new(),
            flash,
            adc: Adc::new(sim, ADC_UART),
            thermocouple_adc: ThermocoupleAdc::new(sim, Bus::Spi2, THERMOCOUPLE_DATA_READY_PIN),
            board_temp_c: 25.0,
            thermocouple_c: Some(25.0),
            probe_c: [None; 4],
            button: Button::None,
        };
        testbench.update_adcs();
        testbench
    }

    /// Temperature of the controller board, which is also the thermocouple's
    /// cold junction.
    pub fn board_temp_c(&self) -> f32 {
        self.board_temp_c
    }

    pub fn set_board_temp_c(&mut self, temp_c: f32) {
        self.board_temp_c = temp_c;
        self.update_adcs();
    }

    /// Current thermocouple temperature. `None` when unplugged.
    pub fn thermocouple_c(&self) -> Option<f32> {
        self.thermocouple_c
    }

    pub fn set_thermocouple_c(&mut self, temp_c: Option<f32>) {
        self.thermocouple_c = temp_c;
        self.update_adcs();
    }

    /// Current probe thermistor values (0 to 3). `None` when unplugged.
    pub fn probe_c(&self, probe: usize) -> Option<f32> {
        self.probe_c[probe]
    }

    pub fn set_probe_c(&mut self, probe: usize, temp_c: Option<f32>) {
        self.probe_c[probe] = temp_c;
        self.update_adcs();
    }

    /// The current front-panel button state.
    pub fn button(&self) -> Button {
        self.button
    }

    /// Set a front-panel button state.
    /// Held until next set call.
    pub fn set_button(&mut self, button: Button) {
        self.button = button;
        self.update_adcs();
    }

    /// Encodes the inputs into the values the two ADCs report.
    /// A common function is used to update both ADCs because the target
    /// thermocouple temperature is a function of both the cold junction
    /// temperature from the board NTC and the thermocouple ADC value.
    fn update_adcs(&self) {
        {
            let mut adc = self.adc.lock().unwrap();
            adc.set_channel(0, self.button.adc_code());
            for (probe, temp_c) in self.probe_c.iter().enumerate() {
                adc.set_channel(
                    1 + probe,
                    temp_c.map_or(PROBE_UNPLUGGED, |t| NtcDivider::PROBE.adc_code(t)),
                );
            }
            adc.set_channel(5, NtcDivider::BOARD.adc_code(self.board_temp_c));
        }

        let code = match self.thermocouple_c {
            None => THERMOCOUPLE_OPEN,
            Some(hot_c) => {
                let code: i32 =
                    ((hot_c - self.board_temp_c) * THERMOCOUPLE_CODES_PER_C).round() as i32;
                // One below full scale, so it never reads as open.
                code.clamp(crate::thermocouple_adc::MIN_CODE, THERMOCOUPLE_OPEN - 1)
            }
        };
        self.thermocouple_adc.lock().unwrap().set_code(code);
    }
}
