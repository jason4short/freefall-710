//! Turns the UI state into segments on the LCD.

use esp_hal::time::{Duration as HalDuration, Instant as HalInstant};

use super::display::{Display, SegmentState};
use super::state::{UIIdleState, UIOnState, UIPowerState, UIState};
use crate::DoorState;
use crate::thermistor::degrees_c_to_unit;

pub fn render(ui: &UIState, display: &mut Display) {
    let temp_unit = ui.temp_unit;
    display.clear();

    if ui.power_state == UIPowerState::On {
        display.set_backlight(true);

        if ui.device_state.lid_state == DoorState::Open {
            display.set_smoke(SegmentState::On);
        }

        match ui.on_state {
            UIOnState::Idle => match ui.idle_state {
                UIIdleState::Temp => {
                    display.set_temp(SegmentState::On);
                    match ui.device_state.current_temp {
                        Some(temp) => {
                            if ui.device_state.fan_pause {
                                display.set_characters(['P', ' ', '-', '-'], [false; 4]);
                            } else {
                                display.set_characters_number_signed(
                                    degrees_c_to_unit(temp, temp_unit) as i16,
                                    [false; 4],
                                );
                            }
                        },
                        None => display.set_characters(['E', 'R', 'R', '0'], [true; 4]),
                    }
                }
                UIIdleState::Timer => {
                    display.set_time(SegmentState::On);
                    match ui.device_state.timer {
                        Some((dur, start)) => {
                            let time_elapsed = HalInstant::now() - start;
                            if time_elapsed < dur {
                                let time_remaining = dur - time_elapsed;
                                display.set_characters_time(
                                    time_remaining.as_hours() as u8,
                                    (time_remaining
                                        - HalDuration::from_hours(time_remaining.as_hours()))
                                    .as_millis()
                                    .div_ceil(60000) as u8,
                                    false,
                                    SegmentState::On,
                                    [false; 4],
                                );
                            } else {
                                display.set_characters_time(
                                    0,
                                    0,
                                    false,
                                    SegmentState::On,
                                    [false; 4],
                                );
                            }
                        }
                        None => {
                            display.set_characters_time(0, 0, false, SegmentState::On, [false; 4]);
                        }
                    }
                }
                UIIdleState::ProbeTemp(probe) => {
                    display.set_probe(probe, SegmentState::On);
                    match ui.device_state.probe_temp[probe as usize] {
                        Some(temp) => display.set_characters_number_signed(
                            degrees_c_to_unit(temp, temp_unit) as i16,
                            [false; 4],
                        ),
                        None => display.set_characters(['E', 'R', 'R', '1'], [true; 4]),
                    };
                }
            },
            UIOnState::SetTemp => {
                display.set_temp(SegmentState::Blink);
                display.set_characters_number(ui.set_temp_cur, false, [false; 4]);
            }
            UIOnState::SetTimer => {
                display.set_time(SegmentState::Blink);
                display.set_characters_time(
                    ui.set_timer_cur.as_hours() as u8,
                    (ui.set_timer_cur - HalDuration::from_hours(ui.set_timer_cur.as_hours()))
                        .as_minutes() as u8,
                    false,
                    SegmentState::Blink,
                    [false; 4],
                );
            }
            UIOnState::SetProbeTemp(probe) => {
                display.set_probe(probe, SegmentState::Blink);
                display.set_characters_number(ui.set_probe_cur, false, [false; 4]);
            }
        }

        if ui.timer_alarm_active {
            display.set_time(SegmentState::BlinkFast);
        }
        for (probe, &probe_alarm) in ui.probe_alarm_active.iter().enumerate() {
            if probe_alarm {
                display.set_probe(probe as u8, SegmentState::BlinkFast);
            }
        }
    }
}
