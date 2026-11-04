//! A rotary knob, turned a detent at a time.

use embassy_time::Duration;
use serde_json::{Value, json};

use crate::panel::Widget;

/// Fastest a person turns a knob: a detent every this long.
const FASTEST_DETENT: Duration = Duration::from_millis(10);

pub struct Knob<T> {
    turn: fn(&T, i32, Duration),
}

impl<T> Knob<T> {
    /// `turn` turns the knob by some detents, one every so long.
    pub fn new(turn: fn(&T, i32, Duration)) -> Self {
        Self { turn }
    }
}

impl<T> Widget<T> for Knob<T> {
    fn kind(&self) -> &'static str {
        "knob"
    }

    fn describe(&self) -> Value {
        json!({})
    }

    fn state(&self, _: &T) -> Value {
        Value::Null
    }

    /// `{"detents": n, "interval_ms": t}`: `n` detents, positive up, one
    /// every `t`, as fast as the user turned it.
    fn input(&mut self, testbench: &mut T, input: &Value) -> Result<(), String> {
        let detents = super::number(input, "detents")?.clamp(-100.0, 100.0) as i32;
        let interval = super::number(input, "interval_ms")?.clamp(0.0, 10_000.0);
        let interval = Duration::from_millis(interval as u64).max(FASTEST_DETENT);
        (self.turn)(testbench, detents, interval);
        Ok(())
    }
}
