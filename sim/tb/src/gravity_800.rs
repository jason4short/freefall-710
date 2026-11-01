//! The Gravity 800 controller board testbench model, also used in the 1150.
//! The ESP32 module, controller board components, and grill model.

pub mod display;

use std::path::Path;
use std::sync::{Arc, Mutex};

pub use display::{Character, DisplayState, Indicators};

pub use crate::adc::Adc;
pub use crate::encoder::QuadratureEncoder;
pub use crate::esp32::Esp32;
pub use crate::flash::Flash;
pub use crate::ht1621::Ht1621;
pub use crate::pwm::PwmProbe;
pub use crate::thermocouple_adc::ThermocoupleAdc;
use embassy_time::Duration;
use esp_hal::sim::gpio;
use esp_hal::sim::spi::Bus;
use freefall_sim_kernel::Sim;

/// Size of the flash chip on the board's ESP32 module.
pub const FLASH_SIZE: usize = 8 * 1024 * 1024;

/// UART the front-panel ADC reports on.
const ADC_UART: u8 = 1;

/// Pin the thermocouple ADC's data-ready line is wired to.
const THERMOCOUPLE_DATA_READY_PIN: u8 = 4;

/// Pin driving the display backlight. Active low.
const BACKLIGHT_PIN: u8 = 13;

/// Pin the lid switch drives: high while the lid is open.
const LID_SWITCH_PIN: u8 = 25;

/// Pin driving the fan.
const FAN_PIN: u8 = 17;

/// Pin driving the buzzer.
const BUZZER_PIN: u8 = 16;

/// Pins the knob encoder's A and B contacts are wired to.
const ENCODER_A_PIN: u8 = 18;
const ENCODER_B_PIN: u8 = 5;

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
    pub display: Arc<Mutex<Ht1621>>,
    pub encoder: Arc<Mutex<QuadratureEncoder>>,
    pub fan: PwmProbe,
    pub buzzer: PwmProbe,

    // The physical inputs to the controller,
    board_temp_c: f32,
    thermocouple_c: Option<f32>,
    probe_c: [Option<f32>; 4],
    button: Button,
    lid_open: bool,
}

impl TestBench {
    /// Constructs the board on `sim`: initializes hardware model state, and
    /// registers any runtime tasks that are needed.
    ///
    /// The path of a partition table CSV must be provided so that the flash
    /// model can be initialized with a valid partition table.
    ///
    /// The board starts at 25 C, with the thermocouple at 25 C, no probes
    /// plugged in, no button held, and the lid closed.
    pub fn new(sim: &mut Sim, partition_table: impl AsRef<Path>) -> Self {
        let flash = Flash::new(FLASH_SIZE);
        flash.write_partition_table(partition_table);
        let testbench = Self {
            esp32: Esp32::new(),
            flash,
            adc: Adc::new(sim, ADC_UART),
            thermocouple_adc: ThermocoupleAdc::new(sim, Bus::Spi2, THERMOCOUPLE_DATA_READY_PIN),
            display: Ht1621::new(Bus::Spi3),
            encoder: QuadratureEncoder::new(sim, ENCODER_A_PIN, ENCODER_B_PIN),
            fan: PwmProbe::new(FAN_PIN),
            buzzer: PwmProbe::new(BUZZER_PIN),
            board_temp_c: 25.0,
            thermocouple_c: Some(25.0),
            probe_c: [None; 4],
            button: Button::None,
            lid_open: false,
        };
        testbench.update_adcs();
        gpio::drive(LID_SWITCH_PIN, testbench.lid_open);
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

    /// Whether the grill lid is open.
    pub fn lid_open(&self) -> bool {
        self.lid_open
    }

    pub fn set_lid_open(&mut self, open: bool) {
        self.lid_open = open;
        gpio::drive(LID_SWITCH_PIN, open);
    }

    /// Turns the knob by `detents` clicks, one every `interval`. Positive is
    /// the direction the firmware reports as "up". The turn plays out over
    /// simulated time, after any turns already queued.
    pub fn turn_knob(&self, detents: i32, interval: Duration) {
        // On this board, B leading A counts up.
        self.encoder.lock().unwrap().turn(detents, interval);
    }

    /// Fraction of the time the fan is powered, 0.0 to 1.0.
    pub fn fan_duty(&self) -> f32 {
        self.fan.duty()
    }

    /// The buzzer's tone while it is sounding, `None` while it is silent.
    pub fn buzzer_frequency_hz(&self) -> Option<u32> {
        self.buzzer
            .waveform()
            .filter(|waveform| waveform.duty > 0.0)
            .map(|waveform| waveform.frequency_hz)
    }

    /// What the display shows.
    pub fn display_state(&self) -> DisplayState {
        DisplayState::from_controller(&self.display.lock().unwrap())
    }

    /// Whether the display backlight is lit.
    pub fn backlight_on(&self) -> bool {
        // Active low.
        gpio::output(BACKLIGHT_PIN) == Some(false)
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
