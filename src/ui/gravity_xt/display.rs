//! TFT of the Gravity XT: an ILI9488 panel, the framebuffer that is drawn into, and the task
//! that keeps the panel up to date.

use core::convert::Infallible;

use embassy_time::{Duration, Instant, Timer};
use embedded_graphics::Pixel;
use embedded_graphics::draw_target::DrawTarget;
use embedded_graphics::geometry::{Dimensions, OriginDimensions, Size};
use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::pixelcolor::raw::{RawData, RawU16};
use embedded_graphics::primitives::Rectangle;
use esp_hal::gpio::{AnyPin, Level, Output, OutputConfig};
use esp_hal::peripherals::{DMA_I2S1, I2S1, PSRAM};
use esp_hal::psram::{Psram, PsramConfig};
use log::{error, info};

use super::bus::{Bus, BusError, BusPins};
use super::render::Renderer;
use super::state::{UI_STATE, UIState};

pub const WIDTH: usize = 480;
pub const HEIGHT: usize = 320;

const SLEEP_OUT: u8 = 0x11;
const DISPLAY_ON: u8 = 0x29;
const SET_COLUMN_ADDRESS: u8 = 0x2A;
const SET_PAGE_ADDRESS: u8 = 0x2B;
const WRITE_MEMORY_START: u8 = 0x2C;

/// Configuration the factory firmware sends before sleep out.
const INIT_SEQUENCE: [(u8, &[u8]); 13] = [
    (0xF7, &[0xA9, 0x51, 0x2C, 0x82]), // Adjust control 3
    (0x36, &[0xE8]),                   // Landscape, 480 wide by 320 high, BGR
    (0x3A, &[0x55]),                   // 16-bit RGB565
    (0xB4, &[0x02]),                   // Inversion control
    (0xB1, &[0xA0, 0x11]),             // Frame rate
    (0xC0, &[0x0F, 0x0F]),             // Power control 1
    (0xC1, &[0x41]),                   // Power control 2
    (0xC2, &[0x22]),                   // Power control 3
    (0xB7, &[0xC6]),                   // Entry mode
    (0xC5, &[0x00, 0x53, 0x80]),       // VCOM
    (
        0xE0, // Positive gamma
        &[
            0x00, 0x08, 0x0C, 0x02, 0x0E, 0x04, 0x30, 0x45, 0x47, 0x04, 0x0C, 0x0A, 0x2E, 0x34,
            0x0F,
        ],
    ),
    (
        0xE1, // Negative gamma
        &[
            0x00, 0x11, 0x0D, 0x01, 0x0F, 0x05, 0x39, 0x36, 0x51, 0x06, 0x0F, 0x0D, 0x33, 0x37,
            0x0F,
        ],
    ),
    (0x21, &[]), // Inversion on
];

pub struct DisplayPins<'d> {
    pub bus: BusPins<'d>,
    pub reset: AnyPin<'d>,
    pub backlight: AnyPin<'d>,
}

/// A rectangle of pixels. `x1` and `y1` are exclusive.
#[derive(Clone, Copy)]
pub struct Area {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

pub struct Display<'d> {
    bus: Bus<'d>,
    reset: Output<'d>,
    backlight_pin: Output<'d>,
    backlight: bool,
    /// The framebuffer, row major. Pixels are stored big endian to be consistent with display.
    pixels: &'static mut [u16],
    /// The area of the framebuffer changed since it was last written to the panel.
    dirty: Option<Area>,
    _psram: Psram,
}

fn to_stored(color: Rgb565) -> u16 {
    RawU16::from(color).into_inner().to_be()
}

/// Takes the start of PSRAM as the framebuffer, after checking that it holds what is written
/// to it. The XT's module always has PSRAM, so a failed check is a hardware fault.
fn psram_framebuffer(psram: &Psram) -> &'static mut [u16] {
    const LEN: usize = WIDTH * HEIGHT;

    let (start, size) = psram.raw_parts();
    assert!(
        size >= LEN * size_of::<u16>() && start.cast::<u16>().is_aligned(),
        "PSRAM is missing or too small for the TFT framebuffer"
    );

    // SAFETY: The range is mapped PSRAM, which nothing else uses as it is not given to the
    // heap. `Psram` owns the PSRAM peripheral so this can only be reached once, and the caller
    // keeps it alive for as long as the slice is used.
    let pixels = unsafe { core::slice::from_raw_parts_mut(start.cast::<u16>(), LEN) };

    let pattern = |i: usize| (i as u16) ^ ((i >> 16) as u16) ^ 0xA5A5;
    for (i, pixel) in pixels.iter_mut().enumerate() {
        *pixel = pattern(i);
    }
    assert!(
        pixels
            .iter()
            .enumerate()
            .all(|(i, &pixel)| pixel == pattern(i)),
        "PSRAM failed its write/read check"
    );

    pixels
}

impl Display<'static> {
    pub fn new(
        i2s: I2S1<'static>,
        dma: DMA_I2S1<'static>,
        psram: PSRAM<'static>,
        pins: DisplayPins<'static>,
    ) -> Self {
        let bus = Bus::new(i2s, dma, pins.bus);
        let reset = Output::new(pins.reset, Level::High, OutputConfig::default());
        // Backlight is active low, start with it off.
        let backlight_pin = Output::new(pins.backlight, Level::High, OutputConfig::default());
        let psram = Psram::new(psram, PsramConfig::default());
        let pixels = psram_framebuffer(&psram);

        Display {
            bus,
            reset,
            backlight_pin,
            backlight: false,
            pixels,
            dirty: None,
            _psram: psram,
        }
    }
}

impl Display<'_> {
    async fn init(&mut self) -> Result<(), BusError> {
        self.reset.set_low();
        Timer::after(Duration::from_millis(10)).await;
        self.reset.set_high();
        Timer::after(Duration::from_millis(120)).await;

        for (command, params) in INIT_SEQUENCE {
            self.bus.write_command(command, params)?;
        }
        self.bus.write_command(SLEEP_OUT, &[])?;
        Timer::after(Duration::from_millis(120)).await;
        self.bus.write_command(DISPLAY_ON, &[])
    }

    /// Sets whether the backlight is on. Takes effect on the next `update`.
    pub fn set_backlight(&mut self, on: bool) {
        self.backlight = on;
    }

    fn drive_backlight(&mut self, on: bool) {
        self.backlight_pin
            .set_level(if on { Level::Low } else { Level::High });
    }

    fn mark_dirty(&mut self, area: Area) {
        self.dirty = Some(match self.dirty {
            Some(dirty) => Area {
                x0: dirty.x0.min(area.x0),
                y0: dirty.y0.min(area.y0),
                x1: dirty.x1.max(area.x1),
                y1: dirty.y1.max(area.y1),
            },
            None => area,
        });
    }

    /// Writes the area of the framebuffer that has changed since the last flush to the panel.
    async fn flush(&mut self) -> Result<(), BusError> {
        let Some(area) = self.dirty.take() else {
            return Ok(());
        };
        // Widened to start on an even column and have an even width, as the bus sends pixels
        // in pairs.
        let area = Area { x0: area.x0 & !1, x1: area.x1.next_multiple_of(2), ..area };

        // Start and inclusive end, each as a big endian u16.
        let range = |start: usize, end: usize| {
            let [start_hi, start_lo] = (start as u16).to_be_bytes();
            let [end_hi, end_lo] = ((end - 1) as u16).to_be_bytes();
            [start_hi, start_lo, end_hi, end_lo]
        };
        self.bus
            .write_command(SET_COLUMN_ADDRESS, &range(area.x0, area.x1))?;
        self.bus
            .write_command(SET_PAGE_ADDRESS, &range(area.y0, area.y1))?;
        self.bus.write_command(WRITE_MEMORY_START, &[])?;

        let pixels = self
            .pixels
            .chunks_exact(WIDTH)
            .take(area.y1)
            .skip(area.y0)
            .flat_map(|row| row[area.x0..area.x1].iter().copied());
        self.bus.write_pixels(pixels).await
    }

    /// Writes what has been drawn to the panel and applies the backlight setting.
    async fn update(&mut self) -> Result<(), BusError> {
        // Turn off backlight before updating display
        if !self.backlight {
            self.drive_backlight(false);
        }

        self.flush().await?;

        // Turn on backlight after updating display
        if self.backlight {
            self.drive_backlight(true);
        }
        Ok(())
    }
}

impl OriginDimensions for Display<'_> {
    fn size(&self) -> Size {
        Size::new(WIDTH as u32, HEIGHT as u32)
    }
}

impl DrawTarget for Display<'_> {
    type Color = Rgb565;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        let mut changed: Option<Area> = None;
        for Pixel(point, color) in pixels {
            let (Ok(x), Ok(y)) = (usize::try_from(point.x), usize::try_from(point.y)) else {
                continue;
            };
            if x >= WIDTH || y >= HEIGHT {
                continue;
            }
            self.pixels[y * WIDTH + x] = to_stored(color);
            changed = Some(match changed {
                Some(area) => Area {
                    x0: area.x0.min(x),
                    y0: area.y0.min(y),
                    x1: area.x1.max(x + 1),
                    y1: area.y1.max(y + 1),
                },
                None => Area { x0: x, y0: y, x1: x + 1, y1: y + 1 },
            });
        }
        if let Some(area) = changed {
            self.mark_dirty(area);
        }
        Ok(())
    }

    fn fill_solid(&mut self, area: &Rectangle, color: Self::Color) -> Result<(), Self::Error> {
        let area = area.intersection(&self.bounding_box());
        if area.is_zero_sized() {
            return Ok(());
        }
        // The intersection with the bounding box is never negative or out of range.
        let area = Area {
            x0: area.top_left.x as usize,
            y0: area.top_left.y as usize,
            x1: area.top_left.x as usize + area.size.width as usize,
            y1: area.top_left.y as usize + area.size.height as usize,
        };

        let stored = to_stored(color);
        for row in self
            .pixels
            .chunks_exact_mut(WIDTH)
            .take(area.y1)
            .skip(area.y0)
        {
            row[area.x0..area.x1].fill(stored);
        }
        self.mark_dirty(area);
        Ok(())
    }
}

#[embassy_executor::task]
pub async fn display_task(mut display: Display<'static>) {
    if display.init().await.is_err() {
        error!("TFT init failed, display disabled");
        return;
    }
    info!("TFT initialized");
    let mut renderer = Renderer::new();
    let mut last_blink_time = Instant::now();
    let mut blink_cnt = 0u8;
    let mut ui_state = UIState::idle();

    loop {
        let new_state = embassy_time::with_deadline(
            last_blink_time + Duration::from_millis(250),
            UI_STATE.wait(),
        )
        .await;
        match new_state {
            Ok(new_state) => {
                ui_state = new_state;
            }
            Err(_) => {
                blink_cnt = (blink_cnt + 1) % 4;
                last_blink_time = Instant::now();
            }
        };
        renderer.draw(
            &mut display,
            &ui_state,
            blink_cnt >= 2,
            (blink_cnt & 1) == 1,
        );
        if display.update().await.is_err() {
            // The panel no longer matches the framebuffer, so redraw everything next time.
            renderer = Renderer::new();
        }
    }
}
