//! What the board drives, for the page to show: fan, buzzer, lights.

use serde_json::{Value, json};

use crate::panel::Widget;

/// An output's value.
pub enum OutputValue {
    /// On or off.
    Level(bool),
    /// A fraction of full power, 0.0 to 1.0.
    Fraction(f32),
    /// A tone's frequency while sounding, `None` while silent.
    Tone(Option<u32>),
}

pub struct Output<T> {
    pub label: &'static str,
    pub read: fn(&T) -> OutputValue,
}

pub struct Outputs<T> {
    outputs: Vec<Output<T>>,
}

impl<T> Outputs<T> {
    pub fn new(outputs: Vec<Output<T>>) -> Self {
        Self { outputs }
    }
}

impl<T> Widget<T> for Outputs<T> {
    fn kind(&self) -> &'static str {
        "outputs"
    }

    fn describe(&self) -> Value {
        let labels: Vec<&str> = self.outputs.iter().map(|o| o.label).collect();
        json!({ "outputs": labels })
    }

    fn state(&self, testbench: &T) -> Value {
        let values: Vec<Value> = self
            .outputs
            .iter()
            .map(|output| match (output.read)(testbench) {
                OutputValue::Level(on) => json!({ "level": on }),
                OutputValue::Fraction(fraction) => json!({ "fraction": fraction }),
                OutputValue::Tone(hz) => json!({ "tone_hz": hz }),
            })
            .collect();
        json!({ "values": values })
    }

    fn input(&mut self, _: &mut T, _: &Value) -> Result<(), String> {
        Err("outputs take no input".into())
    }
}
