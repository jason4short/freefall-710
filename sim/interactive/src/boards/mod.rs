//! The front panel of each controller, put together from the generic
//! widgets for that board's testbench. The one matching the model the
//! firmware is built for (`FREEFALL_MODEL`) is used.
//!
//! A board module provides:
//!
//! * `Testbench`, the board's testbench type, with a public `flash`;
//! * `testbench(sim, partition_table)`, which constructs it;
//! * `panel()`, its front panel: display, controls, sensors, switches and
//!   outputs, as widgets.

#[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
mod gravity_800;
#[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
pub use gravity_800::{panel, testbench};
#[cfg(model = "gravity_xt")]
mod gravity_xt;
#[cfg(model = "gravity_xt")]
pub use gravity_xt::{panel, testbench};
