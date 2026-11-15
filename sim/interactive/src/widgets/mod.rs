//! The kinds of widget a front panel is built from. Each is generic: it is
//! wired to a board's testbench with plain functions, and drawn on the page
//! by the renderer of the same name in `web/widgets/`.

mod buttons;
mod knob;
mod outputs;
mod segment_lcd;
mod switches;
mod temperatures;
mod tft;

pub use buttons::Buttons;
pub use knob::Knob;
pub use outputs::{Output, OutputValue, Outputs};
pub use segment_lcd::{SegmentLcd, SegmentLcdState};
pub use switches::{Switch, Switches};
pub use temperatures::{Sensor, SourceChoice, Temperatures};
pub use tft::{Tft, TftState};

use serde_json::Value;

/// Field `name` of an input, as a number.
fn number(input: &Value, name: &str) -> Result<f64, String> {
    input[name]
        .as_f64()
        .ok_or_else(|| format!("input needs a number `{name}`"))
}

/// Field `name` of an input, as an index below `len`.
fn index(input: &Value, name: &str, len: usize) -> Result<usize, String> {
    input[name]
        .as_u64()
        .map(|i| i as usize)
        .filter(|i| *i < len)
        .ok_or_else(|| format!("input needs `{name}` below {len}"))
}
