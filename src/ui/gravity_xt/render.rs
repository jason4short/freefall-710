//! Draws the UI state on the display.

use core::fmt::Write;
use embedded_graphics::draw_target::DrawTarget;
use embedded_graphics::geometry::{Dimensions, Point, Size};
use embedded_graphics::pixelcolor::{Rgb565, RgbColor, WebColors};
use embedded_graphics::primitives::Rectangle;

use heapless::{String, Vec};
use u8g2_fonts::types::{FontColor, HorizontalAlignment, VerticalPosition};
use u8g2_fonts::{FontRenderer, fonts};

use esp_hal::time::{Duration as HalDuration, Instant as HalInstant};

use super::display::Display;
use super::state::{UIIdleState, UIOnState, UIPowerState, UIState, to_display_temp};
use crate::DoorState;

const BACKGROUND: Rgb565 = Rgb565::BLACK;
const VALUE_COLOR: Rgb565 = Rgb565::WHITE;
const STATUS_COLOR: Rgb565 = Rgb565::CSS_ORANGE;
const SECONDARY_COLOR: Rgb565 = Rgb565::CSS_SILVER;
const SELECTED_COLOR: Rgb565 = Rgb565::WHITE;
const UNSELECTED_COLOR: Rgb565 = Rgb565::new(6, 12, 6);

/// Digits and punctuation only.
const NUMBER_FONT: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso92_tn>();
/// Largest size of the same face that has letters, for values like `ERR0`.
const TEXT_FONT: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso58_tr>();
/// For the secondary value shown beside the main one.
const SECONDARY_FONT: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso38_tn>();
const LABEL_FONT: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso24_tr>();

const VALUE_AREA: Rectangle = Rectangle::new(Point::new(0, 64), Size::new(480, 192));
/// Space between the main value and the secondary one, and to the edge of the display.
const SECONDARY_GAP: i32 = 16;
const STATUS_ROW_Y: i32 = 8;
const STATUS_CELL: Size = Size::new(120, 48);
const SELECT_ROW_Y: i32 = 264;
const SELECT_CELL: Size = Size::new(80, 48);

/// Indicators along the top, which are only drawn while on.
const STATUS_LABELS: [&str; 1] = ["DOOR"];
/// Indicators along the bottom showing what the value is. Drawn dimmed while off.
const SELECT_LABELS: [&str; 6] = ["TEMP", "TIME", "P1", "P2", "P3", "P4"];

/// How an element is shown.
#[derive(Clone, Copy, PartialEq)]
enum Lit {
    Off,
    On,
    Blink,
    BlinkFast,
}

#[derive(Clone, Copy, PartialEq)]
struct Glyph {
    ch: char,
    /// False while blinked off. The glyph still takes up its space so the others don't move.
    visible: bool,
}

/// A second, smaller value shown beside the main one.
#[derive(Clone, Copy, PartialEq)]
enum SecondaryValue {
    Number(u16),
    Time { hours: u8, minutes: u8 },
}

/// What is visible on the display at one instant, with blinking resolved.
#[derive(Clone, PartialEq)]
struct Frame {
    /// The main value, left to right.
    value: Vec<Glyph, 5>,
    secondary: Option<SecondaryValue>,
    status: [bool; 1],
    select: [bool; 6],
}

/// Splits a duration into hours and minutes, with the minutes rounded down.
fn hours_minutes(duration: HalDuration) -> (u8, u8) {
    let hours = duration.as_hours();
    let minutes = (duration - HalDuration::from_hours(hours)).as_minutes();
    (hours as u8, minutes as u8)
}

impl Frame {
    fn new(ui: &UIState, blink_on: bool, blink_fast_on: bool) -> Self {
        let mut frame = Frame {
            value: Vec::new(),
            secondary: None,
            status: [false; 1],
            select: [false; 6],
        };
        if ui.power_state != UIPowerState::On {
            return frame;
        }

        let is_on = |lit: Lit| match lit {
            Lit::Off => false,
            Lit::On => true,
            Lit::Blink => blink_on,
            Lit::BlinkFast => blink_fast_on,
        };
        let device = &ui.device_state;
        // Index into `select` of each probe's label.
        let probe_label = |probe: u8| 2 + probe as usize;
        let mut select = [Lit::Off; 6];

        match ui.on_state {
            UIOnState::Idle => match ui.idle_state {
                UIIdleState::Temp => {
                    select[0] = Lit::On;
                    frame.secondary = device
                        .set_temp
                        .map(|temp| SecondaryValue::Number(to_display_temp(temp, ui.temp_unit)));
                    match device.current_temp {
                        Some(temp) => frame.set_number(to_display_temp(temp, ui.temp_unit)),
                        None => frame.set_text("ERR0", blink_on),
                    }
                }
                UIIdleState::Timer => {
                    select[1] = Lit::On;
                    frame.secondary = device.timer.map(|(duration, _)| {
                        let (hours, minutes) = hours_minutes(duration);
                        SecondaryValue::Time { hours, minutes }
                    });
                    // Time remaining, with the minutes rounded up.
                    let (hours, minutes) = match device.timer {
                        Some((duration, start)) if (HalInstant::now() - start) < duration => {
                            let remaining = duration - (HalInstant::now() - start);
                            let hours = remaining.as_hours();
                            let minutes = (remaining - HalDuration::from_hours(hours))
                                .as_millis()
                                .div_ceil(60000);
                            (hours as u8, minutes as u8)
                        }
                        _ => (0, 0),
                    };
                    frame.set_time(hours, minutes, true);
                }
                UIIdleState::ProbeTemp(probe) => {
                    select[probe_label(probe)] = Lit::On;
                    frame.secondary = device.probe_set_temp[probe as usize]
                        .map(|temp| SecondaryValue::Number(to_display_temp(temp, ui.temp_unit)));
                    match device.probe_temp[probe as usize] {
                        Some(temp) => frame.set_number(to_display_temp(temp, ui.temp_unit)),
                        None => frame.set_text("ERR1", blink_on),
                    }
                }
            },
            UIOnState::SetTemp => {
                select[0] = Lit::Blink;
                frame.set_number(ui.set_temp_cur);
            }
            UIOnState::SetTimer => {
                select[1] = Lit::Blink;
                let (hours, minutes) = hours_minutes(ui.set_timer_cur);
                frame.set_time(hours, minutes, blink_on);
            }
            UIOnState::SetProbeTemp(probe) => {
                select[probe_label(probe)] = Lit::Blink;
                frame.set_number(ui.set_probe_cur);
            }
        }

        if ui.timer_alarm_active {
            select[1] = Lit::BlinkFast;
        }
        for (probe, &alarm) in ui.probe_alarm_active.iter().enumerate() {
            if alarm {
                select[probe_label(probe as u8)] = Lit::BlinkFast;
            }
        }

        frame.select = select.map(is_on);
        frame.status =
            [device.hopper_lid_state == DoorState::Open
                || device.ash_door_state == DoorState::Open];
        frame
    }

    fn set_text(&mut self, text: &str, visible: bool) {
        self.value.clear();
        for ch in text.chars() {
            // Longer text than fits is cut short.
            let _ = self.value.push(Glyph { ch, visible });
        }
    }

    fn set_number(&mut self, number: u16) {
        let mut text = String::<5>::new();
        // A u16 is at most five digits.
        let _ = write!(text, "{number}");
        self.set_text(&text, true);
    }

    fn set_time(&mut self, hours: u8, minutes: u8, colon_visible: bool) {
        let mut text = String::<5>::new();
        // Only cut short if either is over 99, which a timer never is.
        let _ = write!(text, "{hours}:{minutes:02}");
        self.set_text(&text, true);
        if let Some(colon) = self.value.iter_mut().find(|glyph| glyph.ch == ':') {
            colon.visible = colon_visible;
        }
    }
}

fn cell(index: usize, row_y: i32, size: Size) -> Rectangle {
    Rectangle::new(Point::new(index as i32 * size.width as i32, row_y), size)
}

fn draw_label(display: &mut Display, area: Rectangle, label: &str, color: Option<Rgb565>) {
    // Drawing to the display cannot fail, and the labels only use characters in the font.
    let _ = display.fill_solid(&area, BACKGROUND);
    if let Some(color) = color {
        let _ = LABEL_FONT.render_aligned(
            label,
            area.center(),
            VerticalPosition::Center,
            HorizontalAlignment::Center,
            FontColor::Transparent(color),
            display,
        );
    }
}

fn draw_value(display: &mut Display, value: &[Glyph], secondary: Option<SecondaryValue>) {
    let numeric = value
        .iter()
        .all(|glyph| matches!(glyph.ch, '0'..='9' | ':' | ' '));
    let font = if numeric { &NUMBER_FONT } else { &TEXT_FONT };
    // Characters the font doesn't have are skipped.
    let advance = |ch: char| {
        font.get_rendered_dimensions(ch, Point::zero(), VerticalPosition::Baseline)
            .map_or(0, |dimensions| dimensions.advance.x)
    };

    let mut secondary_text = String::<8>::new();
    // Formatting a u16 or two u8s always fits.
    let _ = match secondary {
        Some(SecondaryValue::Number(number)) => write!(secondary_text, "{number}"),
        Some(SecondaryValue::Time { hours, minutes }) => {
            write!(secondary_text, "{hours}:{minutes:02}")
        }
        None => Ok(()),
    };
    let secondary_width = SECONDARY_FONT
        .get_rendered_dimensions(
            secondary_text.as_str(),
            Point::zero(),
            VerticalPosition::Baseline,
        )
        .map_or(0, |dimensions| dimensions.advance.x);

    let _ = display.fill_solid(&VALUE_AREA, BACKGROUND);
    let width: i32 = value.iter().map(|glyph| advance(glyph.ch)).sum();
    let center = VALUE_AREA.center();
    // Both values sit on the same baseline, so that their bottoms line up.
    let baseline = center.y + font.get_ascent() as i32 / 2;

    // The main value is centred, unless that leaves no room for the secondary one to its right.
    let mut x = center.x - width / 2;
    if secondary.is_some() {
        let right_edge = VALUE_AREA.top_left.x + VALUE_AREA.size.width as i32 - SECONDARY_GAP;
        x = x.min(right_edge - secondary_width - SECONDARY_GAP - width);
    }
    for glyph in value {
        if glyph.visible {
            let _ = font.render(
                glyph.ch,
                Point::new(x, baseline),
                VerticalPosition::Baseline,
                FontColor::Transparent(VALUE_COLOR),
                display,
            );
        }
        x += advance(glyph.ch);
    }
    let _ = SECONDARY_FONT.render(
        secondary_text.as_str(),
        Point::new(x + SECONDARY_GAP, baseline),
        VerticalPosition::Baseline,
        FontColor::Transparent(SECONDARY_COLOR),
        display,
    );
}

pub struct Renderer {
    /// What has been drawn on the display, `None` before the first draw.
    drawn: Option<Frame>,
}

impl Default for Renderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Renderer {
    pub fn new() -> Self {
        Renderer { drawn: None }
    }

    /// Redraws the parts of the display that differ from what was last drawn.
    pub fn draw(
        &mut self,
        display: &mut Display,
        ui: &UIState,
        blink_on: bool,
        blink_fast_on: bool,
    ) {
        display.set_backlight(ui.power_state == UIPowerState::On);
        let frame = Frame::new(ui, blink_on, blink_fast_on);
        let drawn = self.drawn.as_ref();
        if drawn.is_none() {
            let _ = display.fill_solid(&display.bounding_box(), BACKGROUND);
        }

        if drawn
            .is_none_or(|drawn| drawn.value != frame.value || drawn.secondary != frame.secondary)
        {
            draw_value(display, &frame.value, frame.secondary);
        }
        for (i, (&on, label)) in frame.status.iter().zip(STATUS_LABELS).enumerate() {
            if drawn.is_none_or(|drawn| drawn.status[i] != on) {
                let area = cell(i, STATUS_ROW_Y, STATUS_CELL);
                draw_label(display, area, label, on.then_some(STATUS_COLOR));
            }
        }
        for (i, (&on, label)) in frame.select.iter().zip(SELECT_LABELS).enumerate() {
            if drawn.is_none_or(|drawn| drawn.select[i] != on) {
                let area = cell(i, SELECT_ROW_Y, SELECT_CELL);
                let color = if on { SELECTED_COLOR } else { UNSELECTED_COLOR };
                draw_label(display, area, label, Some(color));
            }
        }

        self.drawn = Some(frame);
    }
}
