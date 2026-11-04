//! On/off switches the board senses, such as a lid switch.

use serde_json::{Value, json};

use crate::panel::Widget;

/// One switch.
pub struct Switch<T> {
    pub label: &'static str,
    /// What its states are called, off then on, such as `["closed", "open"]`.
    pub states: [&'static str; 2],
    pub get: fn(&T) -> bool,
    pub set: fn(&mut T, bool),
}

pub struct Switches<T> {
    switches: Vec<Switch<T>>,
}

impl<T> Switches<T> {
    pub fn new(switches: Vec<Switch<T>>) -> Self {
        Self { switches }
    }
}

impl<T> Widget<T> for Switches<T> {
    fn kind(&self) -> &'static str {
        "switches"
    }

    fn describe(&self) -> Value {
        let switches: Vec<Value> = self
            .switches
            .iter()
            .map(|switch| json!({ "label": switch.label, "states": switch.states }))
            .collect();
        json!({ "switches": switches })
    }

    fn state(&self, testbench: &T) -> Value {
        let on: Vec<bool> = self.switches.iter().map(|s| (s.get)(testbench)).collect();
        json!({ "on": on })
    }

    /// `{"switch": index, "on": bool}`.
    fn input(&mut self, testbench: &mut T, input: &Value) -> Result<(), String> {
        let switch = &self.switches[super::index(input, "switch", self.switches.len())?];
        let on = input["on"].as_bool().ok_or("input needs a bool `on`")?;
        (switch.set)(testbench, on);
        Ok(())
    }
}
