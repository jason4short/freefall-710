//! The Gravity 800, 560 and 1150 controller: a four-character segment LCD, five
//! buttons and a knob, one lid switch, a pit thermocouple and four meat
//! probes.

use std::path::Path;

use freefall_800_fw::device_config::DeviceConfig;
use freefall_sim_kernel::Sim;
use freefall_tb::gravity_800::{self as tb, Button, TempSource};

use crate::panel::{Area, Panel};
use crate::widgets::{
    Buttons, Knob, Output, OutputValue, Outputs, SegmentLcd, SegmentLcdState, Sensor,
    SourceChoice, Switch, Switches, Temperatures,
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

/// The panel's drawing, measured from the real display.
const LCD_DRAWING: &str = include_str!("gravity_800_lcd.svg");

#[cfg(model = "gravity_800")]
const TITLE: &str = "Gravity 800";
#[cfg(model = "gravity_560")]
const TITLE: &str = "Gravity 560";
#[cfg(model = "gravity_1150")]
const TITLE: &str = "Gravity 1150";

pub fn panel() -> Panel<Testbench> {
    Panel::new(TITLE)
        .with("lcd", Area::Display, lcd())
        .with(
            "buttons",
            Area::Controls,
            Buttons::<Testbench, _>::new(
                vec![
                    ("Timer", Button::Timer),
                    ("Probe", Button::Probe),
                    ("Temp", Button::Temp),
                    ("Enter", Button::Enter),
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
            Switches::<Testbench>::new(vec![Switch {
                label: "Lid",
                states: ["closed", "open"],
                get: |tb| tb.lid_open(),
                set: |tb, open| tb.set_lid_open(open),
            }]),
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
const SOURCES: [(&str, TempSource); 2] =
    [("static", TempSource::Static), ("fire", TempSource::FireModel)];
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

/// The LCD, drawn by `gravity_800_lcd.svg`: its segments are named as the
/// firmware names them, so the testbench's list of lit segments lights them.
fn lcd() -> SegmentLcd<Testbench> {
    SegmentLcd::new(LCD_DRAWING, |tb: &Testbench| SegmentLcdState {
        backlight: tb.backlight_on(),
        lit: tb
            .display_state()
            .lit_segments()
            .into_iter()
            .map(String::from)
            .collect(),
    })
}
