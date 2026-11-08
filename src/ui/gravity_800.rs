//! Front panel of the Gravity 800 and 1150: buttons, a knob and a segment LCD.
//!
//! `state` runs the UI state machine (see doc/front_panel_ui_800.puml) and publishes it,
//! `render` turns that state into segments on the `display`, which sends them over the `bus`.

mod bus;
mod display;
mod render;
mod state;

pub use display::{Display, display_task};
pub use state::ui_task;
