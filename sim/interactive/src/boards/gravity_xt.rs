//! The Gravity XT controller: a 480x320 TFT, five buttons and a knob, a
//! hopper lid and an ash door switch, a pit thermocouple and four meat
//! probes.

use std::path::Path;

use freefall_800_fw::device_config::DeviceConfig;
use freefall_sim_kernel::Sim;
use freefall_tb::gravity_xt::{self as tb, Button, SCREEN_HEIGHT, SCREEN_WIDTH, TempSource};

use crate::panel::{Area, Panel};
use crate::widgets::{
    Buttons, Knob, Output, OutputValue, Outputs, Sensor, SourceChoice, Switch, Switches,
    Temperatures, Tft, TftState,
};

pub type Testbench = tb::TestBench;

/// The board, with a fire in the grill that the fan drives, and noise on the
/// thermocouple, as on a real grill. The thermocouple's readings are off by
/// what the firmware's default calibration corrects for, so the firmware
/// reads the temperature the page shows.
pub fn testbench(sim: &mut Sim, partition_table: impl AsRef<Path>) -> Testbench {
    let mut testbench = tb::TestBench::new(sim, partition_table);
    let calibration = DeviceConfig::default().thermocouple_cal.cal_curve;
    testbench.set_thermocouple_correction(tb::CorrectionCurve::new(
        calibration
            .iter()
            .map(|p| tb::CurvePoint { temp_c: p.temp_c, offset_c: p.offset_c })
            .collect(),
    ));
    testbench.set_thermocouple_source(tb::TempSource::FireModel);
    testbench.set_thermocouple_noise_c(tb::DEFAULT_THERMOCOUPLE_NOISE_C);
    testbench
}

pub fn panel() -> Panel<Testbench> {
    Panel::new("Gravity XT")
        .with(
            "tft",
            Area::Display,
            Tft::new(SCREEN_WIDTH, SCREEN_HEIGHT, |tb: &Testbench| TftState {
                backlight: tb.backlight_on(),
                pixels: tb.screen().map(|screen| screen.pixels().to_vec()),
            }),
        )
        .with(
            "buttons",
            Area::Controls,
            Buttons::<Testbench, _>::new(
                vec![
                    ("Timer", Button::Timer),
                    ("Disp", Button::Disp),
                    ("Temp", Button::Temp),
                    ("Power", Button::Power),
                    ("Connect", Button::Connect),
                ],
                |tb| Some(tb.button()).filter(|button| *button != Button::None),
                |tb, button| tb.set_button(button.unwrap_or(Button::None)),
            ),
        )
        .with(
            "knob",
            Area::Controls,
            Knob::<Testbench>::new(|tb, detents, interval| tb.turn_knob(detents, interval)),
        )
        .with(
            "temperatures",
            Area::Inputs,
            Temperatures::<Testbench>::new(vec![
                Sensor {
                    label: "Pit thermocouple",
                    pluggable: true,
                    suggested_c: 25.0,
                    get: |tb| tb.thermocouple_c(),
                    set: |tb, temp_c| {
                        move_fire_if_following(tb, tb.thermocouple_source(), temp_c);
                        tb.set_thermocouple_c(temp_c);
                    },
                    source: Some(SourceChoice {
                        names: &SOURCE_NAMES,
                        get: |tb| source_index(tb.thermocouple_source()),
                        set: |tb, index| tb.set_thermocouple_source(SOURCES[index].1),
                    }),
                },
                probe::<0>(),
                probe::<1>(),
                probe::<2>(),
                probe::<3>(),
                Sensor {
                    label: "Controller board",
                    pluggable: false,
                    suggested_c: 25.0,
                    get: |tb| Some(tb.board_temp_c()),
                    set: |tb, temp_c| tb.set_board_temp_c(temp_c.unwrap_or(25.0)),
                    source: None,
                },
            ]),
        )
        .with(
            "switches",
            Area::Inputs,
            Switches::<Testbench>::new(vec![
                Switch {
                    label: "Hopper lid",
                    states: ["closed", "open"],
                    get: |tb| tb.hopper_lid_open(),
                    set: |tb, open| tb.set_hopper_lid_open(open),
                },
                Switch {
                    label: "Ash door",
                    states: ["closed", "open"],
                    get: |tb| tb.ash_door_open(),
                    set: |tb, open| tb.set_ash_door_open(open),
                },
            ]),
        )
        .with(
            "outputs",
            Area::Outputs,
            Outputs::<Testbench>::new(vec![
                Output { label: "Fan", read: |tb| OutputValue::Fraction(tb.fan_duty()) },
                Output {
                    label: "Buzzer",
                    read: |tb| OutputValue::Tone(tb.buzzer_frequency_hz()),
                },
                Output { label: "Backlight", read: |tb| OutputValue::Level(tb.backlight_on()) },
            ]),
        )
}

fn probe<const N: usize>() -> Sensor<Testbench> {
    const LABELS: [&str; 4] = ["Probe 1", "Probe 2", "Probe 3", "Probe 4"];
    Sensor {
        label: LABELS[N],
        pluggable: true,
        suggested_c: 20.0 + 5.0 * N as f32,
        get: |tb| tb.probe_c(N),
        set: |tb, temp_c| {
            move_fire_if_following(tb, tb.probe_source(N), temp_c);
            tb.set_probe_c(N, temp_c);
        },
        source: Some(SourceChoice {
            names: &SOURCE_NAMES,
            get: |tb| source_index(tb.probe_source(N)),
            set: |tb, index| tb.set_probe_source(N, SOURCES[index].1),
        }),
    }
}

/// The sources a sensor can take its temperature from, as the page names
/// them.
const SOURCES: [(&str, TempSource); 2] = [
    ("static", TempSource::Static),
    ("fire", TempSource::FireModel),
];
const SOURCE_NAMES: [&str; 2] = [SOURCES[0].0, SOURCES[1].0];

fn source_index(source: TempSource) -> usize {
    SOURCES
        .iter()
        .position(|(_, s)| *s == source)
        .expect("every source is listed")
}

/// Setting a sensor that follows the fire moves the fire there: otherwise
/// the fire would set it straight back.
fn move_fire_if_following(tb: &mut Testbench, source: TempSource, temp_c: Option<f32>) {
    if let (TempSource::FireModel, Some(temp_c)) = (source, temp_c) {
        tb.set_fire_temp_c(temp_c);
    }
}
