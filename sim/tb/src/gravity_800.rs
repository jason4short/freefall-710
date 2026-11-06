//! The Gravity 800 controller board testbench model, also used in the 1150.
//! The ESP32 module, controller board components, and grill model.

pub mod display;

use std::path::Path;
use std::sync::{Arc, Mutex};

pub use display::{Character, DisplayState, Indicators};

pub use crate::adc::Adc;
pub use crate::calibration::{CorrectionCurve, CurvePoint};
pub use crate::encoder::QuadratureEncoder;
pub use crate::esp32::Esp32;
pub use crate::fire::{FireConfig, FireModel};
pub use crate::flash::Flash;
pub use crate::ht1621::Ht1621;
pub use crate::pwm::PwmProbe;
pub use crate::thermocouple_adc::ThermocoupleAdc;
use embassy_time::{Duration, Instant, Timer};
use esp_hal::sim::gpio;
use esp_hal::sim::spi::Bus;
use rand::rngs::SmallRng;
use rand::{Rng, SeedableRng};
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

/// Time between steps of the fire model.
const FIRE_STEP: Duration = Duration::from_millis(100);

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

/// Typical noise on the thermocouple's reading: each conversion off by up to
/// this much either way. The testbench starts without noise, so that tests
/// see exactly the temperatures they set.
pub const DEFAULT_THERMOCOUPLE_NOISE_C: f32 = 1.5;

/// Where a temperature sensor's temperature comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TempSource {
    /// Held wherever it is set.
    Static,
    /// The fire model's: the fire task sets it at each step.
    FireModel,
}

/// A temperature sensor, which may be unplugged.
struct TempInput {
    temp_c: f32,
    plugged_in: bool,
    source: TempSource,
}

impl TempInput {
    fn new(temp_c: f32, plugged_in: bool) -> Self {
        Self { temp_c, plugged_in, source: TempSource::Static }
    }

    /// The temperature, `None` when unplugged.
    fn temp_c(&self) -> Option<f32> {
        self.plugged_in.then_some(self.temp_c)
    }

    /// Plugs the sensor in at `temp_c`, or unplugs it with `None`.
    fn set_temp_c(&mut self, temp_c: Option<f32>) {
        self.plugged_in = temp_c.is_some();
        if let Some(temp_c) = temp_c {
            self.temp_c = temp_c;
        }
    }
}

/// The thermocouple in the grill, as the thermocouple ADC measures it:
/// against the controller board as its cold junction.
struct ThermocoupleInput {
    input: TempInput,
    /// The correction the thermocouple's readings need: they are off by its
    /// inverse.
    correction: CorrectionCurve,
    /// Most a conversion is off by, either way.
    noise_c: f32,
    /// Seeded, so a test's noise is the same on every run.
    noise: SmallRng,
}

impl ThermocoupleInput {
    /// The code a conversion produces, with the board at `board_temp_c`.
    fn code(&mut self, board_temp_c: f32) -> i32 {
        let Some(temp_c) = self.input.temp_c() else {
            return THERMOCOUPLE_OPEN;
        };
        let noise_c = if self.noise_c > 0.0 {
            self.noise.random_range(-self.noise_c..=self.noise_c)
        } else {
            0.0
        };
        let raw_c = self.correction.uncorrect(temp_c) + noise_c;
        let code = ((raw_c - board_temp_c) * THERMOCOUPLE_CODES_PER_C).round() as i32;
        // One below full scale, so it never reads as open.
        code.clamp(crate::thermocouple_adc::MIN_CODE, THERMOCOUPLE_OPEN - 1)
    }
}

/// The board's temperature sensors. Shared with the fire task, which sets
/// those following the fire, and with the thermocouple ADC, which samples
/// the thermocouple.
struct TempInputs {
    /// The controller board's own temperature, also the thermocouple's cold
    /// junction.
    board_temp_c: f32,
    thermocouple: ThermocoupleInput,
    probes: [TempInput; 4],
}

impl TempInputs {
    /// Sets the sensors following the fire to `fire_temp_c`.
    fn update_from_fire(&mut self, fire_temp_c: f32) {
        let inputs = std::iter::once(&mut self.thermocouple.input).chain(&mut self.probes);
        for input in inputs.filter(|input| input.source == TempSource::FireModel) {
            input.temp_c = fire_temp_c;
        }
    }

    /// Encodes the temperatures into the front-panel ADC's channels. (The
    /// thermocouple ADC samples the thermocouple itself, at each conversion.)
    fn encode(&self, adc: &mut Adc) {
        for (probe, input) in self.probes.iter().enumerate() {
            adc.set_channel(
                1 + probe,
                input.temp_c().map_or(PROBE_UNPLUGGED, |t| NtcDivider::PROBE.adc_code(t)),
            );
        }
        adc.set_channel(5, NtcDivider::BOARD.adc_code(self.board_temp_c));
    }
}

/// Steps the fire every [`FIRE_STEP`], fanned by the fan, and sets the
/// sensors following it to its temperature.
async fn fire_task(
    fire: Arc<Mutex<FireModel>>,
    temps: Arc<Mutex<TempInputs>>,
    adc: Arc<Mutex<Adc>>,
    fan: PwmProbe,
) {
    let mut step_time = Instant::now();
    loop {
        let fire_temp_c = {
            let mut fire = fire.lock().unwrap();
            fire.advance(step_time, fan.duty());
            fire.temp_c()
        };
        let mut temps = temps.lock().unwrap();
        temps.update_from_fire(fire_temp_c);
        temps.encode(&mut adc.lock().unwrap());
        drop(temps);
        step_time += FIRE_STEP;
        Timer::at(step_time).await;
    }
}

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

    /// The fire in the grill.
    fire: Arc<Mutex<FireModel>>,

    // The physical inputs to the controller,
    temps: Arc<Mutex<TempInputs>>,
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
    /// The board starts at 25 C, with the thermocouple at 25 C (reading true,
    /// with no noise), no probes plugged in, no button held, and the lid
    /// closed. Every sensor's source is [`TempSource::Static`]; the fire,
    /// with the default [`FireConfig`], is cold at 25 C.
    pub fn new(sim: &mut Sim, partition_table: impl AsRef<Path>) -> Self {
        let flash = Flash::new(FLASH_SIZE);
        flash.write_partition_table(partition_table);
        let fire = Arc::new(Mutex::new(FireModel::new(FireConfig::default(), 25.0)));
        let temps = Arc::new(Mutex::new(TempInputs {
            board_temp_c: 25.0,
            thermocouple: ThermocoupleInput {
                input: TempInput::new(25.0, true),
                correction: CorrectionCurve::default(),
                noise_c: 0.0,
                noise: SmallRng::seed_from_u64(0),
            },
            probes: std::array::from_fn(|_| TempInput::new(25.0, false)),
        }));
        let thermocouple_input = {
            let temps = temps.clone();
            Box::new(move || {
                let mut temps = temps.lock().unwrap();
                let board_temp_c = temps.board_temp_c;
                temps.thermocouple.code(board_temp_c)
            })
        };
        let adc = Adc::new(sim, ADC_UART);
        sim.register_task(fire_task(
            fire.clone(),
            temps.clone(),
            adc.clone(),
            PwmProbe::new(FAN_PIN),
        ));
        let testbench = Self {
            esp32: Esp32::new(),
            flash,
            adc,
            thermocouple_adc: ThermocoupleAdc::new(
                sim,
                Bus::Spi2,
                THERMOCOUPLE_DATA_READY_PIN,
                thermocouple_input,
            ),
            display: Ht1621::new(Bus::Spi3),
            encoder: QuadratureEncoder::new(sim, ENCODER_A_PIN, ENCODER_B_PIN),
            fan: PwmProbe::new(FAN_PIN),
            buzzer: PwmProbe::new(BUZZER_PIN),
            fire,
            temps,
            button: Button::None,
            lid_open: false,
        };
        testbench.update_temp_channels();
        testbench.set_button_channel();
        gpio::drive(LID_SWITCH_PIN, testbench.lid_open);
        testbench
    }

    /// Temperature of the controller board, which is also the thermocouple's
    /// cold junction.
    pub fn board_temp_c(&self) -> f32 {
        self.temps.lock().unwrap().board_temp_c
    }

    pub fn set_board_temp_c(&mut self, temp_c: f32) {
        self.temps.lock().unwrap().board_temp_c = temp_c;
        self.update_temp_channels();
    }

    /// The fire in the grill.
    pub fn fire(&self) -> FireModel {
        self.fire.lock().unwrap().clone()
    }

    /// Changes the fire model configuration
    pub fn set_fire_config(&mut self, config: FireConfig) {
        self.fire.lock().unwrap().set_config(config);
    }

    /// Moves the fire to `temp_c`, holding steady there. Sensors following
    /// it follow at the fire task's next step.
    pub fn set_fire_temp_c(&mut self, temp_c: f32) {
        self.fire.lock().unwrap().set_temp_c(temp_c);
    }

    /// Current thermocouple temperature. `None` when unplugged.
    pub fn thermocouple_c(&self) -> Option<f32> {
        self.temps.lock().unwrap().thermocouple.input.temp_c()
    }

    /// Plugs the thermocouple in at `temp_c`, or unplugs it with `None`.
    pub fn set_thermocouple_c(&mut self, temp_c: Option<f32>) {
        self.temps.lock().unwrap().thermocouple.input.set_temp_c(temp_c);
    }

    /// Where the thermocouple's temperature comes from.
    pub fn thermocouple_source(&self) -> TempSource {
        self.temps.lock().unwrap().thermocouple.input.source
    }

    /// Sets where the thermocouple's temperature comes from. Following the
    /// fire, it takes the fire's temperature straight away.
    pub fn set_thermocouple_source(&mut self, source: TempSource) {
        let fire_temp_c = self.fire.lock().unwrap().temp_c();
        let mut temps = self.temps.lock().unwrap();
        temps.thermocouple.input.source = source;
        temps.update_from_fire(fire_temp_c);
    }

    /// The correction the thermocouple's readings need.
    pub fn thermocouple_correction(&self) -> CorrectionCurve {
        self.temps.lock().unwrap().thermocouple.correction.clone()
    }

    /// Set correction curve the firmware will use so that the testbench can
    /// apply an inverse correction so the set temperature is measured.
    pub fn set_thermocouple_correction(&mut self, correction: CorrectionCurve) {
        self.temps.lock().unwrap().thermocouple.correction = correction;
    }

    /// Most each thermocouple conversion is off by, either way.
    pub fn thermocouple_noise_c(&self) -> f32 {
        self.temps.lock().unwrap().thermocouple.noise_c
    }

    /// Sets the most each thermocouple conversion is off by, either way: 0
    /// for none. The noise is uniform.
    pub fn set_thermocouple_noise_c(&mut self, noise_c: f32) {
        assert!(noise_c >= 0.0, "noise must not be negative");
        self.temps.lock().unwrap().thermocouple.noise_c = noise_c;
    }

    /// Current probe thermistor values (0 to 3). `None` when unplugged.
    pub fn probe_c(&self, probe: usize) -> Option<f32> {
        self.temps.lock().unwrap().probes[probe].temp_c()
    }

    /// Plugs probe `probe` in at `temp_c`, or unplugs it with `None`.
    pub fn set_probe_c(&mut self, probe: usize, temp_c: Option<f32>) {
        self.temps.lock().unwrap().probes[probe].set_temp_c(temp_c);
        self.update_temp_channels();
    }

    /// Where probe `probe`'s temperature comes from.
    pub fn probe_source(&self, probe: usize) -> TempSource {
        self.temps.lock().unwrap().probes[probe].source
    }

    /// Sets where probe `probe`'s temperature comes from. Following the fire,
    /// it takes the fire's temperature straight away.
    pub fn set_probe_source(&mut self, probe: usize, source: TempSource) {
        let fire_temp_c = self.fire.lock().unwrap().temp_c();
        {
            let mut temps = self.temps.lock().unwrap();
            temps.probes[probe].source = source;
            temps.update_from_fire(fire_temp_c);
        }
        self.update_temp_channels();
    }

    /// The current front-panel button state.
    pub fn button(&self) -> Button {
        self.button
    }

    /// Set a front-panel button state.
    /// Held until next set call.
    pub fn set_button(&mut self, button: Button) {
        self.button = button;
        self.set_button_channel();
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

    /// Encodes the temperatures into the front-panel ADC's channels.
    fn update_temp_channels(&self) {
        self.temps.lock().unwrap().encode(&mut self.adc.lock().unwrap());
    }

    /// Encodes the button held into the front-panel ADC's channel.
    fn set_button_channel(&self) {
        self.adc.lock().unwrap().set_channel(0, self.button.adc_code());
    }
}
