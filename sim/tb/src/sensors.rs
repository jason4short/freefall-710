//! Temperature sensor components the boards are built from: thermistors on
//! dividers into a 12-bit ADC, and a thermocouple read by the thermocouple
//! ADC against the board as its cold junction. Which sensors a board has, and
//! where each is wired, is up to the board.

use rand::rngs::SmallRng;
use rand::{Rng, SeedableRng};

use crate::calibration::CorrectionCurve;
use crate::thermocouple_adc;

/// An NTC thermistor on the low side of a divider, read by a 12-bit ADC.
pub(crate) struct NtcDivider {
    r0_ohm: f32,
    t0_c: f32,
    beta: f32,
    r_high_ohm: f32,
}

impl NtcDivider {
    /// The 10k NTC on the Gravity controller boards.
    pub(crate) const BOARD: Self =
        Self { r0_ohm: 10_000.0, t0_c: 25.0, beta: 4104.0, r_high_ohm: 10_000.0 };
    /// A meat probe.
    pub(crate) const PROBE: Self =
        Self { r0_ohm: 230_795.0, t0_c: 25.0, beta: 4331.0, r_high_ohm: 47_000.0 };

    pub(crate) fn adc_code(&self, temp_c: f32) -> u16 {
        let r = self.r0_ohm
            * (self.beta * (1.0 / (temp_c + 273.15) - 1.0 / (self.t0_c + 273.15))).exp();
        (4096.0 * r / (r + self.r_high_ohm))
            .round()
            .clamp(0.0, 4095.0) as u16
    }
}

/// ADC reading of an empty probe jack: the input floats to full scale.
pub(crate) const PROBE_UNPLUGGED: u16 = 4095;

/// Thermocouple amplifier output per degree C between the hot junction and
/// the board (the cold junction), in thermocouple ADC codes.
const THERMOCOUPLE_CODES_PER_C: f32 = 9.0 / (5.0 * 0.003_905_430_7);

/// What the thermocouple ADC reads with no thermocouple connected: the
/// input is pulled to positive full scale.
const THERMOCOUPLE_OPEN: i32 = thermocouple_adc::MAX_CODE;

/// Typical noise on the thermocouple's reading: each conversion off by up to
/// this much either way. The testbench starts without noise, so that tests
/// see exactly the temperatures they set.
pub const DEFAULT_THERMOCOUPLE_NOISE_C: f32 = 1.5;

/// Where a temperature sensor's temperature comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TempSource {
    /// Held wherever it is set.
    Static,
    /// The fire model's: the board's fire task sets it at each step.
    FireModel,
}

/// A temperature sensor, which may be unplugged.
pub(crate) struct TempInput {
    pub(crate) temp_c: f32,
    plugged_in: bool,
    pub(crate) source: TempSource,
}

impl TempInput {
    pub(crate) fn new(temp_c: f32, plugged_in: bool) -> Self {
        Self { temp_c, plugged_in, source: TempSource::Static }
    }

    /// The temperature, `None` when unplugged.
    pub(crate) fn temp_c(&self) -> Option<f32> {
        self.plugged_in.then_some(self.temp_c)
    }

    /// Plugs the sensor in at `temp_c`, or unplugs it with `None`.
    pub(crate) fn set_temp_c(&mut self, temp_c: Option<f32>) {
        self.plugged_in = temp_c.is_some();
        if let Some(temp_c) = temp_c {
            self.temp_c = temp_c;
        }
    }
}

/// A thermocouple, as the thermocouple ADC measures it: against the
/// controller board as its cold junction.
pub(crate) struct ThermocoupleInput {
    pub(crate) input: TempInput,
    /// The correction the thermocouple's readings need: they are off by its
    /// inverse.
    pub(crate) correction: CorrectionCurve,
    /// Most a conversion is off by, either way.
    noise_c: f32,
    /// Seeded, so a test's noise is the same on every run.
    noise: SmallRng,
}

impl ThermocoupleInput {
    /// Plugged in at `temp_c`, reading true: no correction needed, and no
    /// noise.
    pub(crate) fn new(temp_c: f32) -> Self {
        Self {
            input: TempInput::new(temp_c, true),
            correction: CorrectionCurve::default(),
            noise_c: 0.0,
            noise: SmallRng::seed_from_u64(0),
        }
    }

    /// Most each conversion is off by, either way.
    pub(crate) fn noise_c(&self) -> f32 {
        self.noise_c
    }

    /// Sets the most each conversion is off by, either way: 0 for none. The
    /// noise is uniform.
    pub(crate) fn set_noise_c(&mut self, noise_c: f32) {
        assert!(noise_c >= 0.0, "noise must not be negative");
        self.noise_c = noise_c;
    }

    /// The code a conversion produces, with the board at `board_temp_c`.
    pub(crate) fn code(&mut self, board_temp_c: f32) -> i32 {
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
        code.clamp(thermocouple_adc::MIN_CODE, THERMOCOUPLE_OPEN - 1)
    }
}
