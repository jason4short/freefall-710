//! A row of push buttons, at most one held at a time.

use serde_json::{Value, json};

use crate::panel::Widget;

pub struct Buttons<T, B> {
    /// Each button's label, and the board's value for it held.
    buttons: Vec<(&'static str, B)>,
    get: fn(&T) -> Option<B>,
    set: fn(&mut T, Option<B>),
}

impl<T, B: Copy + PartialEq> Buttons<T, B> {
    /// `buttons` with their labels; `get` says which is held, `set` holds one
    /// (`None` releases them all).
    pub fn new(
        buttons: Vec<(&'static str, B)>,
        get: fn(&T) -> Option<B>,
        set: fn(&mut T, Option<B>),
    ) -> Self {
        Self { buttons, get, set }
    }
}

impl<T, B: Copy + PartialEq> Widget<T> for Buttons<T, B> {
    fn kind(&self) -> &'static str {
        "buttons"
    }

    fn describe(&self) -> Value {
        let labels: Vec<&str> = self.buttons.iter().map(|(label, _)| *label).collect();
        json!({ "buttons": labels })
    }

    fn state(&self, testbench: &T) -> Value {
        let held = (self.get)(testbench);
        let held = self
            .buttons
            .iter()
            .position(|(_, button)| Some(*button) == held);
        json!({ "held": held })
    }

    /// `{"held": index}` holds a button, `{"held": null}` releases.
    fn input(&mut self, testbench: &mut T, input: &Value) -> Result<(), String> {
        let button = match &input["held"] {
            Value::Null => None,
            _ => Some(self.buttons[super::index(input, "held", self.buttons.len())?].1),
        };
        (self.set)(testbench, button);
        Ok(())
    }
}
