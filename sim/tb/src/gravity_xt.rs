//! The Gravity XT controller board testbench model.
//! The ESP32 module, controller board components, and grill model.


use std::path::Path;
use std::sync::{Arc, Mutex};

pub use crate::adc::Adc;
pub use crate::calibration::{CorrectionCurve, CurvePoint};
pub use crate::encoder::QuadratureEncoder;
pub use crate::esp32::Esp32;
pub use crate::fire::{FireConfig, FireModel};
pub use crate::flash::Flash;
use crate::ili9488;
pub use crate::ili9488::{Ili9488, SCREEN_HEIGHT, SCREEN_WIDTH, Screen};
pub use crate::pwm::PwmProbe;
pub use crate::sensors::{DEFAULT_THERMOCOUPLE_NOISE_C, TempSource};
use crate::sensors::{NtcDivider, PROBE_UNPLUGGED, TempInput, ThermocoupleInput};
pub use crate::thermocouple_adc::ThermocoupleAdc;
use embassy_time::{Duration, Instant, Timer};
use esp_hal::sim::gpio;
use esp_hal::sim::spi::Bus;
use freefall_sim_kernel::Sim;

/// Size of the flash chip on the board's ESP32 module.
pub const FLASH_SIZE: usize = 16 * 1024 * 1024;

/// UART the front-panel ADC reports on.
const ADC_UART: u8 = 1;

/// Front-panel ADC channel the buttons' resistor ladder is on.
const BUTTON_CHANNEL: usize = 0;

/// Front-panel ADC channel the door switches' resistor ladder is on.
const DOOR_CHANNEL: usize = 3;

/// Front-panel ADC channels probes 0 to 3 are on.
const PROBE_CHANNELS: [usize; 4] = [6, 4, 2, 1];

/// Front-panel ADC channel the board's own NTC is on.
const BOARD_TEMP_CHANNEL: usize = 5;

/// Time between steps of the fire model.
const FIRE_STEP: Duration = Duration::from_millis(100);

/// Pin the thermocouple ADC's data-ready line is wired to.
const THERMOCOUPLE_DATA_READY_PIN: u8 = 14;

/// Pin driving the display backlight. Active low.
const BACKLIGHT_PIN: u8 = 32;

/// The TFT controller's control lines.
const TFT_PINS: ili9488::Pins = ili9488::Pins { dc: 5, cs: 2, reset: 4 };

/// Pin driving the fan.
const FAN_PIN: u8 = 13;

/// Pin driving the buzzer.
const BUZZER_PIN: u8 = 15;

/// Pins the knob encoder's A and B contacts are wired to.
const ENCODER_A_PIN: u8 = 34;
const ENCODER_B_PIN: u8 = 39;

/// Front-panel buttons
/// None indicates no buttons are pressed
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    None,
    Timer,
    Disp,
    Temp,
    Power,
    Connect,
}

impl Button {
    /// ADC reading the resistor ladder produces with this button held: the
    /// middle of the range the firmware reads as that button.
    fn adc_code(self) -> u16 {
        match self {
            Button::None => 4095,
            Button::Timer => 3690,
            Button::Disp => 2870,
            Button::Temp => 1780,
            Button::Power => 920,
            Button::Connect => 290,
        }
    }
}

/// ADC reading the door switches' resistor ladder produces: the middle of
/// the range the firmware reads as that combination.
fn door_adc_code(hopper_lid_open: bool, ash_door_open: bool) -> u16 {
    match (hopper_lid_open, ash_door_open) {
        (false, false) => 900,
        (false, true) => 2050,
        (true, false) => 2725,
        (true, true) => 4095,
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
        for (&channel, input) in PROBE_CHANNELS.iter().zip(&self.probes) {
            adc.set_channel(
                channel,
                input
                    .temp_c()
                    .map_or(PROBE_UNPLUGGED, |t| NtcDivider::PROBE.adc_code(t)),
            );
        }
        adc.set_channel(
            BOARD_TEMP_CHANNEL,
            NtcDivider::BOARD.adc_code(self.board_temp_c),
        );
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
    pub tft: Arc<Mutex<Ili9488>>,
    pub encoder: Arc<Mutex<QuadratureEncoder>>,
    pub fan: PwmProbe,
    pub buzzer: PwmProbe,

    /// The fire in the grill.
    fire: Arc<Mutex<FireModel>>,

    // The physical inputs to the controller,
    temps: Arc<Mutex<TempInputs>>,
    button: Button,
    hopper_lid_open: bool,
    ash_door_open: bool,
}

impl TestBench {
    /// Constructs the board on `sim`: initializes hardware model state, and
    /// registers any runtime tasks that are needed.
    ///
    /// The path of a partition table CSV must be provided so that the flash
    /// model can be initialized with a valid partition table.
    ///
    /// The board starts at 25 C, with the thermocouple at 25 C (reading true,
    /// with no noise), no probes plugged in, no button held, and both doors
    /// closed. Every sensor's source is [`TempSource::Static`]; the fire,
    /// with the default [`FireConfig`], is cold at 25 C. The TFT is as at
    /// power-on, asleep with its display off.
    pub fn new(sim: &mut Sim, partition_table: impl AsRef<Path>) -> Self {
        let flash = Flash::new(FLASH_SIZE);
        flash.write_partition_table(partition_table);
        let fire = Arc::new(Mutex::new(FireModel::new(FireConfig::default(), 25.0)));
        let temps = Arc::new(Mutex::new(TempInputs {
            board_temp_c: 25.0,
            thermocouple: ThermocoupleInput::new(25.0),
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
            tft: Ili9488::new(sim, TFT_PINS),
            encoder: QuadratureEncoder::new(sim, ENCODER_A_PIN, ENCODER_B_PIN),
            fan: PwmProbe::new(FAN_PIN),
            buzzer: PwmProbe::new(BUZZER_PIN),
            fire,
            temps,
            button: Button::None,
            hopper_lid_open: false,
            ash_door_open: false,
        };
        testbench.update_temp_channels();
        testbench.set_button_channel();
        testbench.set_door_channel();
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
        self.temps
            .lock()
            .unwrap()
            .thermocouple
            .input
            .set_temp_c(temp_c);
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
        self.temps.lock().unwrap().thermocouple.noise_c()
    }

    /// Sets the most each thermocouple conversion is off by, either way: 0
    /// for none. The noise is uniform.
    pub fn set_thermocouple_noise_c(&mut self, noise_c: f32) {
        self.temps.lock().unwrap().thermocouple.set_noise_c(noise_c);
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

    /// Whether the hopper lid is open.
    pub fn hopper_lid_open(&self) -> bool {
        self.hopper_lid_open
    }

    pub fn set_hopper_lid_open(&mut self, open: bool) {
        self.hopper_lid_open = open;
        self.set_door_channel();
    }

    /// Whether the ash door is open.
    pub fn ash_door_open(&self) -> bool {
        self.ash_door_open
    }

    pub fn set_ash_door_open(&mut self, open: bool) {
        self.ash_door_open = open;
        self.set_door_channel();
    }

    /// Turns the knob by `detents` clicks, one every `interval`. Positive is
    /// the direction the firmware reports as "up". The turn plays out over
    /// simulated time, after any turns already queued.
    pub fn turn_knob(&self, detents: i32, interval: Duration) {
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

    /// What the TFT shows, `None` while it shows nothing (asleep or with its
    /// display off). Independent of the backlight.
    pub fn screen(&self) -> Option<Screen> {
        self.tft.lock().unwrap().screen()
    }

    /// Whether the display backlight is lit.
    pub fn backlight_on(&self) -> bool {
        // Active low.
        gpio::output(BACKLIGHT_PIN) == Some(false)
    }

    /// Encodes the temperatures into the front-panel ADC's channels.
    fn update_temp_channels(&self) {
        self.temps
            .lock()
            .unwrap()
            .encode(&mut self.adc.lock().unwrap());
    }

    /// Encodes the button held into the front-panel ADC's channel.
    fn set_button_channel(&self) {
        self.adc
            .lock()
            .unwrap()
            .set_channel(BUTTON_CHANNEL, self.button.adc_code());
    }

    /// Encodes the door switches into the front-panel ADC's channel.
    fn set_door_channel(&self) {
        self.adc.lock().unwrap().set_channel(
            DOOR_CHANNEL,
            door_adc_code(self.hopper_lid_open, self.ash_door_open),
        );
    }
}
