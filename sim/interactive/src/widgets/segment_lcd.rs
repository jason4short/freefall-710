//! A segment LCD: an SVG drawing of the panel, whose segments are the
//! elements of class `seg`, each named by its `id` and lit or not.

use serde_json::{Value, json};

use crate::panel::Widget;

/// What the display shows.
pub struct SegmentLcdState {
    /// Whether the backlight is on: the glass glows, and unlit segments show
    /// faintly.
    pub backlight: bool,
    /// The ids of the segments lit.
    pub lit: Vec<String>,
}

pub struct SegmentLcd<T> {
    svg: &'static str,
    read: Box<dyn Fn(&T) -> SegmentLcdState>,
}

impl<T> SegmentLcd<T> {
    /// The panel drawn by `svg`; `read` says which segments are lit.
    pub fn new(svg: &'static str, read: impl Fn(&T) -> SegmentLcdState + 'static) -> Self {
        Self { svg, read: Box::new(read) }
    }
}

impl<T> Widget<T> for SegmentLcd<T> {
    fn kind(&self) -> &'static str {
        "segment_lcd"
    }

    fn describe(&self) -> Value {
        json!({ "svg": self.svg })
    }

    fn state(&self, testbench: &T) -> Value {
        let state = (self.read)(testbench);
        json!({ "backlight": state.backlight, "lit": state.lit })
    }

    fn input(&mut self, _: &mut T, _: &Value) -> Result<(), String> {
        Err("a display takes no input".into())
    }
}
