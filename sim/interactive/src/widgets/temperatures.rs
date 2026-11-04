//! Temperature sensors the board reads, some of which can be unplugged.

use serde_json::{Value, json};

use crate::panel::Widget;

/// One sensor.
pub struct Sensor<T> {
    pub label: &'static str,
    /// Whether it can be unplugged, reading `None`.
    pub pluggable: bool,
    /// Temperature the page offers when it is plugged in.
    pub suggested_c: f32,
    pub get: fn(&T) -> Option<f32>,
    pub set: fn(&mut T, Option<f32>),
}

pub struct Temperatures<T> {
    sensors: Vec<Sensor<T>>,
}

impl<T> Temperatures<T> {
    pub fn new(sensors: Vec<Sensor<T>>) -> Self {
        Self { sensors }
    }
}

impl<T> Widget<T> for Temperatures<T> {
    fn kind(&self) -> &'static str {
        "temperatures"
    }

    fn describe(&self) -> Value {
        let sensors: Vec<Value> = self
            .sensors
            .iter()
            .map(|s| json!({ "label": s.label, "pluggable": s.pluggable, "suggested_c": s.suggested_c }))
            .collect();
        json!({ "sensors": sensors })
    }

    fn state(&self, testbench: &T) -> Value {
        let temps: Vec<Option<f32>> = self.sensors.iter().map(|s| (s.get)(testbench)).collect();
        json!({ "temp_c": temps })
    }

    /// `{"sensor": index, "temp_c": number}`, or `"temp_c": null` to unplug.
    fn input(&mut self, testbench: &mut T, input: &Value) -> Result<(), String> {
        let sensor = &self.sensors[super::index(input, "sensor", self.sensors.len())?];
        let temp_c = match &input["temp_c"] {
            Value::Null if sensor.pluggable => None,
            Value::Null => return Err(format!("{} cannot be unplugged", sensor.label)),
            _ => Some(super::number(input, "temp_c")?.clamp(-50.0, 1000.0) as f32),
        };
        (sensor.set)(testbench, temp_c);
        Ok(())
    }
}
