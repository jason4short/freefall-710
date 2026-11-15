//! Temperature sensors the board reads, some of which can be unplugged, and
//! some of which can take their temperature from a choice of sources (held
//! where it is set, or following a model of the grill).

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
    /// Where its temperature can come from, if there is a choice.
    pub source: Option<SourceChoice<T>>,
}

/// The sources a sensor's temperature can come from.
pub struct SourceChoice<T> {
    /// The sources' names, as the page shows them.
    pub names: &'static [&'static str],
    /// Index into `names` of the source now.
    pub get: fn(&T) -> usize,
    pub set: fn(&mut T, usize),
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
            .map(|s| {
                json!({
                    "label": s.label,
                    "pluggable": s.pluggable,
                    "suggested_c": s.suggested_c,
                    "sources": s.source.as_ref().map(|source| source.names),
                })
            })
            .collect();
        json!({ "sensors": sensors })
    }

    fn state(&self, testbench: &T) -> Value {
        let temps: Vec<Option<f32>> = self.sensors.iter().map(|s| (s.get)(testbench)).collect();
        let sources: Vec<Option<usize>> = self
            .sensors
            .iter()
            .map(|s| s.source.as_ref().map(|source| (source.get)(testbench)))
            .collect();
        json!({ "temp_c": temps, "source": sources })
    }

    /// `{"sensor": index, "temp_c": number}`, or `"temp_c": null` to unplug;
    /// or `{"sensor": index, "source": index}` to choose its source.
    fn input(&mut self, testbench: &mut T, input: &Value) -> Result<(), String> {
        let sensor = &self.sensors[super::index(input, "sensor", self.sensors.len())?];
        if !input["source"].is_null() {
            let choice = sensor
                .source
                .as_ref()
                .ok_or_else(|| format!("{} has no choice of source", sensor.label))?;
            (choice.set)(testbench, super::index(input, "source", choice.names.len())?);
            return Ok(());
        }
        let temp_c = match &input["temp_c"] {
            Value::Null if sensor.pluggable => None,
            Value::Null => return Err(format!("{} cannot be unplugged", sensor.label)),
            _ => Some(super::number(input, "temp_c")?.clamp(-50.0, 1000.0) as f32),
        };
        (sensor.set)(testbench, temp_c);
        Ok(())
    }
}
