//! A pixel display, such as a TFT: an RGB565 image, and a backlight.
//!
//! The image is too big to send at each poll, so the state carries its
//! version, and the renderer fetches it as a PNG when the version changes.

use std::cell::RefCell;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::panel::{Widget, WidgetData};

/// What the display shows.
pub struct TftState {
    /// Whether the backlight is on.
    pub backlight: bool,
    /// The image, RGB565, row major, `None` while the display shows nothing.
    pub pixels: Option<Vec<u16>>,
}

pub struct Tft<T> {
    width: usize,
    height: usize,
    read: Box<dyn Fn(&T) -> TftState>,
    /// The image last read, and the data sent for it.
    shown: RefCell<(Option<Vec<u16>>, WidgetData)>,
}

impl<T> Tft<T> {
    /// A `width` by `height` display; `read` says what it shows.
    pub fn new(width: usize, height: usize, read: impl Fn(&T) -> TftState + 'static) -> Self {
        Self {
            width,
            height,
            read: Box::new(read),
            shown: RefCell::new((
                None,
                WidgetData { version: 0, content_type: "image/png", bytes: Arc::default() },
            )),
        }
    }

    /// `pixels` as a PNG.
    fn encode(&self, pixels: &[u16]) -> Vec<u8> {
        // Each RGB565 component scaled to eight bits.
        let expand = |value: u16, bits: u32| ((u32::from(value) * 255) / ((1 << bits) - 1)) as u8;
        let rgb: Vec<u8> = pixels
            .iter()
            .flat_map(|&pixel| {
                [
                    expand(pixel >> 11, 5),
                    expand((pixel >> 5) & 0x3F, 6),
                    expand(pixel & 0x1F, 5),
                ]
            })
            .collect();
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, self.width as u32, self.height as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        // Writing to memory cannot fail, and the image is the size given.
        encoder
            .write_header()
            .and_then(|mut writer| writer.write_image_data(&rgb))
            .expect("cannot encode the display image");
        png
    }
}

impl<T> Widget<T> for Tft<T> {
    fn kind(&self) -> &'static str {
        "tft"
    }

    fn describe(&self) -> Value {
        json!({ "width": self.width, "height": self.height })
    }

    fn state(&self, testbench: &T) -> Value {
        let state = (self.read)(testbench);
        if let Some(pixels) = &state.pixels {
            assert_eq!(
                pixels.len(),
                self.width * self.height,
                "image is the wrong size"
            );
        }
        let mut shown = self.shown.borrow_mut();
        if shown.0 != state.pixels {
            let bytes = state
                .pixels
                .as_deref()
                .map_or_else(Vec::new, |pixels| self.encode(pixels));
            shown.1 =
                WidgetData { version: shown.1.version + 1, bytes: Arc::new(bytes), ..shown.1 };
            shown.0 = state.pixels;
        }
        json!({
            "backlight": state.backlight,
            "on": shown.0.is_some(),
            "version": shown.1.version,
        })
    }

    fn input(&mut self, _: &mut T, _: &Value) -> Result<(), String> {
        Err("a display takes no input".into())
    }

    fn data(&self) -> Option<WidgetData> {
        Some(self.shown.borrow().1.clone())
    }
}
