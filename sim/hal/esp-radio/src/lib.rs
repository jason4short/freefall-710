//! Host stand-in for `esp-radio`.
//!
//! There is no radio. The controller joins networks the testbench declared
//! visible, or runs an access point, and the two network interfaces exchange
//! Ethernet frames with the testbench through queues.

pub mod sim;
pub mod wifi;
