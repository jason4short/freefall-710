//! Front panel of the Gravity XT: buttons, a knob and a TFT.
//!
//! `state` runs the UI state machine (see doc/front_panel_ui_xt.puml) and publishes it,
//! `render` draws that state on the `display`, which sends what changed over the `bus`.

mod bus;
mod display;
mod render;
mod state;

pub use bus::BusPins;
pub use display::{Display, DisplayPins, display_task};
pub use state::ui_task;
