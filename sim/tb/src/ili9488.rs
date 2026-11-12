//! An ILI9488 TFT controller and its panel, on an 8-bit 8080 parallel bus
//! (`esp_hal::sim::parallel_bus`). Write-only: nothing is read back.
//!
//! Each byte on the bus is a command while the data/command line is low, and
//! a parameter or pixel data while it is high. Bytes are ignored while chip
//! select is high or the reset line is held low. A falling edge on reset is a
//! hardware reset, as is power-on: the controller then sleeps, with its
//! display off and an 18-bit pixel format, until told otherwise. Frame memory
//! keeps its contents across resets.
//!
//! Modelled: software reset (`01h`), sleep in and out (`10h`, `11h`),
//! inversion off and on (`20h`, `21h`), display off and on (`28h`, `29h`),
//! the column and page address window (`2Ah`, `2Bh`), memory write and write
//! continue (`2Ch`, `3Ch`), memory access control (`36h`) and pixel format
//! (`3Ah`, 16 and 18 bits per pixel). Any command, NOP included, ends the one
//! before it. Others are accepted and their parameters ignored.
//!
//! The frame memory is 320 columns by 480 rows; memory access control maps
//! the window onto it (row/column exchange, column and row order).

use std::sync::{Arc, Mutex};

use esp_hal::sim::gpio;
use esp_hal::sim::parallel_bus::{self, ParallelDevice};
use freefall_sim_kernel::Sim;

/// Columns of frame memory.
const MEMORY_COLUMNS: usize = 320;
/// Rows of frame memory.
const MEMORY_ROWS: usize = 480;

/// Width of the visible image, as the panel is fitted.
pub const SCREEN_WIDTH: usize = 480;
/// Height of the visible image, as the panel is fitted.
pub const SCREEN_HEIGHT: usize = 320;

const NOP: u8 = 0x00;
const SOFTWARE_RESET: u8 = 0x01;
const SLEEP_IN: u8 = 0x10;
const SLEEP_OUT: u8 = 0x11;
const INVERSION_OFF: u8 = 0x20;
const INVERSION_ON: u8 = 0x21;
const DISPLAY_OFF: u8 = 0x28;
const DISPLAY_ON: u8 = 0x29;
const COLUMN_ADDRESS_SET: u8 = 0x2A;
const PAGE_ADDRESS_SET: u8 = 0x2B;
const MEMORY_WRITE: u8 = 0x2C;
const MEMORY_ACCESS_CONTROL: u8 = 0x36;
const PIXEL_FORMAT: u8 = 0x3A;
const MEMORY_WRITE_CONTINUE: u8 = 0x3C;

/// Memory access control bits.
const MADCTL_MY: u8 = 1 << 7;
const MADCTL_MX: u8 = 1 << 6;
const MADCTL_MV: u8 = 1 << 5;
const MADCTL_BGR: u8 = 1 << 3;

/// Memory access control the panel is fitted for.
const FITTED_MADCTL: u8 = MADCTL_MY | MADCTL_MX | MADCTL_MV | MADCTL_BGR;

/// Pixel format: the bus interface's bits per pixel.
const PIXEL_FORMAT_DBI_MASK: u8 = 0x07;
const PIXEL_FORMAT_DBI_16: u8 = 0x05;
const PIXEL_FORMAT_DBI_18: u8 = 0x06;

/// The control lines, wired to GPIOs.
#[derive(Debug, Clone, Copy)]
pub struct Pins {
    /// Data/command select: low for commands.
    pub dc: u8,
    /// Chip select, active low.
    pub cs: u8,
    /// Reset, active low.
    pub reset: u8,
}

/// The controller's registers, as a reset leaves them.
#[derive(Debug, Clone)]
struct Registers {
    sleeping: bool,
    display_on: bool,
    inverted: bool,
    memory_access_control: u8,
    pixel_format: u8,
    /// Start and end (inclusive) of the window.
    columns: (u16, u16),
    pages: (u16, u16),
    /// Where the next pixel goes, within the window.
    cursor: (u16, u16),
    /// The command the data bytes that follow belong to.
    command: Option<u8>,
    /// Parameters received for it so far.
    params: Vec<u8>,
    /// Bytes of the pixel being received.
    pixel: Vec<u8>,
}

impl Default for Registers {
    fn default() -> Self {
        Self {
            sleeping: true,
            display_on: false,
            inverted: false,
            memory_access_control: 0,
            pixel_format: 0x66,
            columns: (0, MEMORY_COLUMNS as u16 - 1),
            pages: (0, MEMORY_ROWS as u16 - 1),
            cursor: (0, 0),
            command: None,
            params: Vec::new(),
            pixel: Vec::new(),
        }
    }
}

/// The controller model.
pub struct Ili9488 {
    pins: Pins,
    registers: Registers,
    /// RGB565, as received, row major.
    memory: Vec<u16>,
    /// Pixels written since power-on.
    pixels_written: u64,
}

impl Ili9488 {
    /// Attaches a controller to the parallel bus, as at power-on, and
    /// registers the task that watches its reset line.
    pub fn new(sim: &mut Sim, pins: Pins) -> Arc<Mutex<Self>> {
        let controller = Arc::new(Mutex::new(Self {
            pins,
            registers: Registers::default(),
            memory: vec![0; MEMORY_COLUMNS * MEMORY_ROWS],
            pixels_written: 0,
        }));
        parallel_bus::attach(Box::new(Device(controller.clone())));
        sim.register_task(watch_reset(controller.clone(), pins.reset));
        controller
    }

    /// Whether the controller is out of sleep.
    pub fn awake(&self) -> bool {
        !self.registers.sleeping
    }

    /// Whether the display output is on.
    pub fn display_on(&self) -> bool {
        self.registers.display_on
    }

    /// Whether display inversion is on.
    pub fn inverted(&self) -> bool {
        self.registers.inverted
    }

    /// The memory access control setting (`36h`).
    pub fn memory_access_control(&self) -> u8 {
        self.registers.memory_access_control
    }

    /// The pixel format setting (`3Ah`).
    pub fn pixel_format(&self) -> u8 {
        self.registers.pixel_format
    }

    /// Pixels written to frame memory since power-on.
    pub fn pixels_written(&self) -> u64 {
        self.pixels_written
    }

    /// What the panel shows, `None` while it shows nothing: asleep or with
    /// its display output off. (The backlight is the board's.)
    pub fn screen(&self) -> Option<Screen> {
        if self.registers.sleeping || !self.registers.display_on {
            return None;
        }
        let madctl = self.registers.memory_access_control;
        let swap_red_blue = (madctl & MADCTL_BGR) != (FITTED_MADCTL & MADCTL_BGR);
        // The fitted panel needs inversion on to show true colour.
        let invert = !self.registers.inverted;
        let mut pixels = Vec::with_capacity(SCREEN_WIDTH * SCREEN_HEIGHT);
        for y in 0..SCREEN_HEIGHT {
            for x in 0..SCREEN_WIDTH {
                // Where the fitted setting puts (x, y).
                let (column, row) = memory_position(FITTED_MADCTL, x as u16, y as u16).unwrap();
                let mut color = self.memory[row * MEMORY_COLUMNS + column];
                if swap_red_blue {
                    color = (color & 0x07E0) | (color >> 11) | ((color & 0x1F) << 11);
                }
                if invert {
                    color = !color;
                }
                pixels.push(color);
            }
        }
        Some(Screen { pixels })
    }

    /// One byte from the bus.
    fn receive(&mut self, byte: u8, data: bool) {
        if data {
            self.data(byte);
        } else {
            self.command(byte);
        }
    }

    fn command(&mut self, command: u8) {
        let registers = &mut self.registers;
        registers.params.clear();
        registers.pixel.clear();
        registers.command = Some(command);
        match command {
            NOP => registers.command = None,
            SOFTWARE_RESET => *registers = Registers::default(),
            SLEEP_IN => registers.sleeping = true,
            SLEEP_OUT => registers.sleeping = false,
            INVERSION_OFF => registers.inverted = false,
            INVERSION_ON => registers.inverted = true,
            DISPLAY_OFF => registers.display_on = false,
            DISPLAY_ON => registers.display_on = true,
            MEMORY_WRITE => registers.cursor = (registers.columns.0, registers.pages.0),
            _ => {}
        }
    }

    fn data(&mut self, byte: u8) {
        let Some(command) = self.registers.command else {
            return;
        };
        if matches!(command, MEMORY_WRITE | MEMORY_WRITE_CONTINUE) {
            self.pixel_byte(byte);
            return;
        }
        let registers = &mut self.registers;
        registers.params.push(byte);
        let params = registers.params.as_slice();
        let range = |p: &[u8]| {
            (
                u16::from_be_bytes([p[0], p[1]]),
                u16::from_be_bytes([p[2], p[3]]),
            )
        };
        match (command, params.len()) {
            (COLUMN_ADDRESS_SET, 4) => registers.columns = range(params),
            (PAGE_ADDRESS_SET, 4) => registers.pages = range(params),
            (MEMORY_ACCESS_CONTROL, 1) => registers.memory_access_control = byte,
            (PIXEL_FORMAT, 1) => registers.pixel_format = byte,
            _ => {}
        }
    }

    fn pixel_byte(&mut self, byte: u8) {
        let bytes_per_pixel = match self.registers.pixel_format & PIXEL_FORMAT_DBI_MASK {
            PIXEL_FORMAT_DBI_16 => 2,
            PIXEL_FORMAT_DBI_18 => 3,
            // Not modelled.
            _ => return,
        };
        self.registers.pixel.push(byte);
        if self.registers.pixel.len() < bytes_per_pixel {
            return;
        }
        let color = match *self.registers.pixel.as_slice() {
            [high, low] => u16::from_be_bytes([high, low]),
            // Six bits of each component, in the top of each byte.
            [r, g, b] => (u16::from(r >> 3) << 11) | (u16::from(g >> 2) << 5) | u16::from(b >> 3),
            _ => unreachable!(),
        };
        self.registers.pixel.clear();
        self.write_pixel(color);
    }

    /// Writes a pixel at the cursor and moves it on, across the window and
    /// then down, back to the top once past the bottom.
    fn write_pixel(&mut self, color: u16) {
        let registers = &mut self.registers;
        let (column, page) = registers.cursor;
        if let Some((x, y)) = memory_position(registers.memory_access_control, column, page) {
            self.memory[y * MEMORY_COLUMNS + x] = color;
            self.pixels_written += 1;
        }
        registers.cursor = if column < registers.columns.1 {
            (column + 1, page)
        } else if page < registers.pages.1 {
            (registers.columns.0, page + 1)
        } else {
            (registers.columns.0, registers.pages.0)
        };
    }
}

/// Where in frame memory (column, row) a window address lands with memory
/// access control `madctl`. `None` if it is outside the memory.
fn memory_position(madctl: u8, column: u16, page: u16) -> Option<(usize, usize)> {
    let exchange = madctl & MADCTL_MV != 0;
    let (width, height) = if exchange {
        (MEMORY_ROWS, MEMORY_COLUMNS)
    } else {
        (MEMORY_COLUMNS, MEMORY_ROWS)
    };
    let (column, page) = (usize::from(column), usize::from(page));
    if column >= width || page >= height {
        return None;
    }
    let column = if madctl & MADCTL_MX != 0 {
        width - 1 - column
    } else {
        column
    };
    let page = if madctl & MADCTL_MY != 0 {
        height - 1 - page
    } else {
        page
    };
    Some(if exchange {
        (page, column)
    } else {
        (column, page)
    })
}

/// What the panel shows, as it is fitted: [`SCREEN_WIDTH`] by
/// [`SCREEN_HEIGHT`] RGB565 pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    /// Row major, from the top left.
    pixels: Vec<u16>,
}

impl Screen {
    pub fn pixel(&self, x: usize, y: usize) -> u16 {
        assert!(
            x < SCREEN_WIDTH && y < SCREEN_HEIGHT,
            "({x}, {y}) is off the screen"
        );
        self.pixels[y * SCREEN_WIDTH + x]
    }

    /// Row major, from the top left.
    pub fn pixels(&self) -> &[u16] {
        &self.pixels
    }

    /// The pixels of a rectangle, row major, clipped to the screen.
    pub fn region(
        &self,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
    ) -> impl Iterator<Item = u16> + '_ {
        let columns = x.min(SCREEN_WIDTH)..(x + width).min(SCREEN_WIDTH);
        (y.min(SCREEN_HEIGHT)..(y + height).min(SCREEN_HEIGHT)).flat_map(move |y| {
            self.pixels[y * SCREEN_WIDTH..][columns.clone()]
                .iter()
                .copied()
        })
    }

    /// The screen as a binary PPM image, for looking at.
    pub fn to_ppm(&self) -> Vec<u8> {
        let mut ppm = format!("P6\n{SCREEN_WIDTH} {SCREEN_HEIGHT}\n255\n").into_bytes();
        for &pixel in &self.pixels {
            let expand =
                |value: u16, bits: u32| ((u32::from(value) * 255) / ((1 << bits) - 1)) as u8;
            ppm.extend([
                expand(pixel >> 11, 5),
                expand((pixel >> 5) & 0x3F, 6),
                expand(pixel & 0x1F, 5),
            ]);
        }
        ppm
    }
}

/// Attaches a shared [`Ili9488`] to the bus: the stand-in owns its device as
/// a `Box<dyn ParallelDevice>`.
struct Device(Arc<Mutex<Ili9488>>);

impl ParallelDevice for Device {
    fn write(&mut self, bytes: &[u8]) {
        let mut controller = self.0.lock().unwrap();
        let pins = controller.pins;
        if !gpio::level(pins.reset) || gpio::level(pins.cs) {
            return;
        }
        let data = gpio::level(pins.dc);
        for &byte in bytes {
            controller.receive(byte, data);
        }
    }
}

/// Resets the controller each time its reset line falls.
async fn watch_reset(controller: Arc<Mutex<Ili9488>>, pin: u8) {
    loop {
        gpio::wait_for_change(pin).await;
        if !gpio::level(pin) {
            controller.lock().unwrap().registers = Registers::default();
        }
    }
}
