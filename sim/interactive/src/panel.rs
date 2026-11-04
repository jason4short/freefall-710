//! A controller's front panel, as the page shows it: widgets, each a kind
//! the page knows how to draw (a segment LCD, a row of buttons, a knob, ...)
//! wired to the board's testbench `T`.
//!
//! The widget kinds are generic (see [`crate::widgets`]); a board module puts
//! a panel together from them (see [`crate::boards`]). Another controller
//! with a different display, buttons or switches gets a panel of its own
//! without anything else changing.

use serde_json::{Map, Value, json};

/// One element of the panel.
pub trait Widget<T> {
    /// Which of the page's renderers draws it (`web/widgets/<kind>.js`).
    fn kind(&self) -> &'static str;

    /// What the renderer needs to draw it, sent once when the page loads.
    fn describe(&self) -> Value;

    /// What it shows now, sent each time the page polls.
    fn state(&self, testbench: &T) -> Value;

    /// Applies something the user did to it.
    fn input(&mut self, testbench: &mut T, input: &Value) -> Result<(), String>;
}

/// Where on the page a widget goes.
#[derive(Debug, Clone, Copy)]
pub enum Area {
    /// The front panel's display.
    Display,
    /// The front panel's buttons, knob and the like.
    Controls,
    /// The rest of the physical world the board senses: temperatures,
    /// switches.
    Inputs,
    /// What the board drives: fan, buzzer, ...
    Outputs,
}

impl Area {
    fn name(self) -> &'static str {
        match self {
            Area::Display => "display",
            Area::Controls => "controls",
            Area::Inputs => "inputs",
            Area::Outputs => "outputs",
        }
    }
}

/// The front panel: named widgets, in page order.
pub struct Panel<T> {
    pub title: String,
    widgets: Vec<(String, Area, Box<dyn Widget<T>>)>,
}

impl<T> Panel<T> {
    pub fn new(title: &str) -> Self {
        Self { title: title.into(), widgets: Vec::new() }
    }

    /// Adds a widget, called `id` on the page.
    pub fn with(mut self, id: &str, area: Area, widget: impl Widget<T> + 'static) -> Self {
        assert!(
            self.widgets.iter().all(|(other, ..)| other != id),
            "two widgets called {id}"
        );
        self.widgets.push((id.into(), area, Box::new(widget)));
        self
    }

    /// The panel for the page to build: title, then each widget's id, area,
    /// kind and description.
    pub fn describe(&self) -> Value {
        let widgets: Vec<Value> = self
            .widgets
            .iter()
            .map(|(id, area, widget)| {
                json!({
                    "id": id,
                    "area": area.name(),
                    "kind": widget.kind(),
                    "description": widget.describe(),
                })
            })
            .collect();
        json!({ "title": self.title, "widgets": widgets })
    }

    /// Each widget's state, by id.
    pub fn state(&self, testbench: &T) -> Value {
        let states: Map<String, Value> = self
            .widgets
            .iter()
            .map(|(id, _, widget)| (id.clone(), widget.state(testbench)))
            .collect();
        Value::Object(states)
    }

    /// Hands `input` to widget `id`.
    pub fn input(&mut self, testbench: &mut T, id: &str, input: &Value) -> Result<(), String> {
        let (_, _, widget) = self
            .widgets
            .iter_mut()
            .find(|(other, ..)| other == id)
            .ok_or_else(|| format!("no widget called {id}"))?;
        widget.input(testbench, input)
    }
}
