//! Segment LCD of the Gravity 800 and 1150: the segment buffer, the HT1621 that drives the
//! glass, and the task that keeps it up to date.

use embassy_time::{Duration, Instant};
use esp_hal::gpio::{self, AnyPin, Output};
use esp_hal::spi::master::AnySpi;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use super::bus::{Bus, SEGMENT_BYTES};
use super::render;
use super::state::{UI_STATE, UIState};

#[cfg_attr(model = "electric_710", allow(dead_code, reason = "710 uses electric_710::FONT"))]
mod lcd_segments;

/// Backlight drive level for "on". Active low on every panel, the 710 included
/// (confirmed on the bench: the stock firmware's GPIO13-high at boot is "off").
const BACKLIGHT_ON: gpio::Level = gpio::Level::Low;
const BACKLIGHT_OFF: gpio::Level = match BACKLIGHT_ON {
    gpio::Level::Low => gpio::Level::High,
    gpio::Level::High => gpio::Level::Low,
};

#[derive(Clone, Copy, PartialEq)]
pub enum SegmentState {
    Off,
    On,
    Blink,
    BlinkFast,
}

impl SegmentState {
    fn is_on(&self, blink_on: bool, blink_fast_on: bool) -> bool {
        match self {
            SegmentState::On => true,
            SegmentState::Blink => blink_on,
            SegmentState::BlinkFast => blink_fast_on,
            SegmentState::Off => false,
        }
    }
}

pub struct Display<'a> {
    bus: Bus<'a>,
    backlight_pin: Output<'a>,

    // What the LCD is to show. Set through the functions below, and written out by `update`.
    backlight: bool,
    characters: [(char, SegmentState); 4],
    colon: SegmentState,
    heat_top: SegmentState,
    smoke: SegmentState,
    heat_bottom: SegmentState,
    bluetooth: SegmentState,
    reload: SegmentState,
    time: SegmentState,
    temp: SegmentState,
    probe: [SegmentState; 4],
}

#[cfg_attr(model = "electric_710", allow(dead_code, reason = "710 uses electric_710::place"))]
fn or_byte_vec(a: &mut [u8; SEGMENT_BYTES], b: &[u8; SEGMENT_BYTES]) {
    for i in 0..SEGMENT_BYTES {
        a[i] |= b[i];
    }
}

impl<'a> Display<'a> {
    pub fn new(
        spi_periph: AnySpi<'a>,
        sck_pin: AnyPin<'a>,
        mosi_pin: AnyPin<'a>,
        cs_pin: AnyPin<'a>,
        backlight_pin: AnyPin<'a>,
    ) -> Self {
        let backlight_pin: gpio::Output<'_> = gpio::Output::new(
            backlight_pin,
            BACKLIGHT_OFF,
            gpio::OutputConfig::default()
                .with_drive_mode(gpio::DriveMode::PushPull)
                .with_drive_strength(gpio::DriveStrength::_10mA),
        );

        Display {
            bus: Bus::new(spi_periph, sck_pin, mosi_pin, cs_pin),
            backlight_pin,
            backlight: false,
            characters: [(' ', SegmentState::Off); 4],
            colon: SegmentState::Off,
            heat_top: SegmentState::Off,
            smoke: SegmentState::Off,
            heat_bottom: SegmentState::Off,
            bluetooth: SegmentState::Off,
            reload: SegmentState::Off,
            time: SegmentState::Off,
            temp: SegmentState::Off,
            probe: [SegmentState::Off; 4],
        }
    }

    fn init(&mut self) {
        // Shut off backlight
        self.backlight_pin.set_level(BACKLIGHT_OFF);

        self.bus.write_command([0x85, 0x20]); // BIAS 1/3 10:4 COM
        self.bus.write_command([0x83, 0x00]); // RC 256K
        self.bus.write_command([0x80, 0x00]); // SYS DIS
        self.bus.write_command([0x80, 0xa0]); // WDT DIS
        self.bus.write_command([0x80, 0x20]); // SYS EN
        self.bus.write_command([0x80, 0x60]); // LCD ON
    }

    /// Writes a raw segment frame with the backlight on (fire screen).
    #[cfg(model = "electric_710")]
    async fn show_raw(&mut self, frame: &[u8; SEGMENT_BYTES]) {
        self.backlight_pin.set_level(BACKLIGHT_ON);
        self.bus.write_segments(frame).await;
    }

    /// Plays the startup animation (electric_710::boot_frame) with the backlight on.
    #[cfg(model = "electric_710")]
    async fn boot_animation(&mut self) {
        self.backlight_pin.set_level(BACKLIGHT_ON);
        info!("[lcd] boot animation start");
        let mut n = 0;
        while let Some((frame, hold_ms)) = crate::electric_710::boot_frame(n) {
            self.bus.write_segments(&frame).await;
            embassy_time::Timer::after_millis(hold_ms).await;
            n += 1;
        }
        info!("[lcd] boot animation done ({n} frames)");
    }

    /// 710 glass: four 16-segment characters from the stock font. Icons are known by
    /// bit (electric_710::ICONS) but not by meaning yet, so none are lit.
    #[cfg(model = "electric_710")]
    fn to_byte_vec(&self, blink_on: bool, blink_fast_on: bool) -> [u8; SEGMENT_BYTES] {
        let mut bytes = [0u8; SEGMENT_BYTES];
        for (i, &(ch, state)) in self.characters.iter().enumerate() {
            if state.is_on(blink_on, blink_fast_on)
                && let Some(g) = crate::electric_710::glyph(ch)
            {
                // characters[0] is the rightmost; the 710's cell 3 is the rightmost.
                crate::electric_710::place(&mut bytes, 3 - i, g);
            }
        }
        bytes
    }

    #[cfg(not(model = "electric_710"))]
    fn to_byte_vec(&self, blink_on: bool, blink_fast_on: bool) -> [u8; SEGMENT_BYTES] {
        let mut bytes = [0u8; SEGMENT_BYTES];

        for (i, &(ch, state)) in self.characters.iter().enumerate() {
            if state.is_on(blink_on, blink_fast_on) {
                let char_index = match ch {
                    '0'..='9' => {
                        (ch as usize - '0' as usize)
                            + match i {
                                0 => lcd_segments::Character::CH0_0,
                                1 => lcd_segments::Character::CH1_0,
                                2 => lcd_segments::Character::CH2_0,
                                3 => lcd_segments::Character::CH3_0,
                                _ => continue, // Skip unsupported positions
                            } as usize
                    }
                    'A'..='Z' => {
                        (ch as usize - 'A' as usize)
                            + match i {
                                0 => lcd_segments::Character::CH0_A,
                                1 => lcd_segments::Character::CH1_A,
                                2 => lcd_segments::Character::CH2_A,
                                3 => lcd_segments::Character::CH3_A,
                                _ => continue, // Skip unsupported positions
                            } as usize
                    }
                    '-' => {
                        (match i {
                            0 => lcd_segments::Character::CH0_DASH,
                            1 => lcd_segments::Character::CH1_DASH,
                            2 => lcd_segments::Character::CH2_DASH,
                            3 => lcd_segments::Character::CH3_DASH,
                            _ => continue, // Skip unsupported positions
                        } as usize)
                    }
                    '°' => {
                        (match i {
                            0 => lcd_segments::Character::CH0_DEG,
                            1 => lcd_segments::Character::CH1_DEG,
                            2 => lcd_segments::Character::CH2_DEG,
                            3 => lcd_segments::Character::CH3_DEG,
                            _ => continue, // Skip unsupported positions
                        } as usize)
                    }
                    _ => continue, // Skip unsupported characters
                };
                or_byte_vec(&mut bytes, &lcd_segments::CHARACTER_TABLE[char_index]);
            }
        }

        if self.colon.is_on(blink_on, blink_fast_on) {
            or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::COL as usize],
            );
        }

        if self.heat_top.is_on(blink_on, blink_fast_on) {
            or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::HT1 as usize],
            );
        }

        if self.smoke.is_on(blink_on, blink_fast_on) {
            or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::SMK as usize],
            );
        }

        if self.heat_bottom.is_on(blink_on, blink_fast_on) {
            or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::HT2 as usize],
            );
        }

        if self.bluetooth.is_on(blink_on, blink_fast_on) {
            or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::BT as usize],
            );
        }

        if self.reload.is_on(blink_on, blink_fast_on) {
            or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::RLD as usize],
            );
        }

        if self.time.is_on(blink_on, blink_fast_on) {
            or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::TIME as usize],
            );
        }

        if self.temp.is_on(blink_on, blink_fast_on) {
            or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::TEMP as usize],
            );
        }

        for (i, &en) in self.probe.iter().enumerate() {
            if en.is_on(blink_on, blink_fast_on) {
                or_byte_vec(
                    &mut bytes,
                    &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::MP1 as usize + i],
                );
            }
        }

        bytes
    }

    /// Writes the segment buffer to the LCD, with blinking segments on or off as given.
    async fn update(&mut self, blink_on: bool, blink_fast_on: bool) {
        // Turn off backlight before updating display
        if !self.backlight {
            self.backlight_pin.set_level(BACKLIGHT_OFF);
        }

        let segments = self.to_byte_vec(blink_on, blink_fast_on);
        self.bus.write_segments(&segments).await;

        // Turn on backlight after updating display
        if self.backlight {
            self.backlight_pin.set_level(BACKLIGHT_ON);
        }
    }

    /// Turns every segment and the backlight off.
    pub fn clear(&mut self) {
        self.backlight = false;
        self.clear_characters();
        self.heat_top = SegmentState::Off;
        self.smoke = SegmentState::Off;
        self.heat_bottom = SegmentState::Off;
        self.bluetooth = SegmentState::Off;
        self.reload = SegmentState::Off;
        self.time = SegmentState::Off;
        self.temp = SegmentState::Off;
        self.probe = [SegmentState::Off; 4];
    }

    pub fn set_backlight(&mut self, on: bool) {
        self.backlight = on;
    }

    pub fn set_characters(&mut self, chars: [char; 4], blink: [bool; 4]) {
        self.characters = [
            (
                chars[3],
                if blink[3] {
                    SegmentState::Blink
                } else {
                    SegmentState::On
                },
            ),
            (
                chars[2],
                if blink[2] {
                    SegmentState::Blink
                } else {
                    SegmentState::On
                },
            ),
            (
                chars[1],
                if blink[1] {
                    SegmentState::Blink
                } else {
                    SegmentState::On
                },
            ),
            (
                chars[0],
                if blink[0] {
                    SegmentState::Blink
                } else {
                    SegmentState::On
                },
            ),
        ];
    }

    pub fn set_characters_number_signed(&mut self, num: i16, blink: [bool; 4]) {
        let magnitude = num.unsigned_abs();
        if num >= 0 {
            return self.set_characters_number(magnitude, false, blink);
        }
        if magnitude > 999 {
            return self.set_characters_number(u16::MAX, false, blink);
        }
        self.set_characters_number(magnitude, false, blink);
        let digits = match magnitude {
            0..=9 => 1,
            10..=99 => 2,
            _ => 3,
        };
        let state = if blink[digits] {
            SegmentState::Blink
        } else {
            SegmentState::On
        };
        self.characters[digits] = ('-', state);
    }

    pub fn set_characters_number(&mut self, mut num: u16, leading_zero: bool, blink: [bool; 4]) {
        if num > 9999 {
            self.characters = [
                (
                    'X',
                    if blink[3] {
                        SegmentState::Blink
                    } else {
                        SegmentState::On
                    },
                ),
                (
                    'X',
                    if blink[3] {
                        SegmentState::Blink
                    } else {
                        SegmentState::On
                    },
                ),
                (
                    'X',
                    if blink[3] {
                        SegmentState::Blink
                    } else {
                        SegmentState::On
                    },
                ),
                (
                    'X',
                    if blink[3] {
                        SegmentState::Blink
                    } else {
                        SegmentState::On
                    },
                ),
            ];
        } else {
            for (i, ch) in self.characters.iter_mut().enumerate() {
                *ch = (
                    (b'0' + (num % 10) as u8) as char,
                    if blink[i] {
                        SegmentState::Blink
                    } else {
                        SegmentState::On
                    },
                );
                num /= 10;
                if num == 0 && !leading_zero {
                    break;
                }
            }
        }
    }

    pub fn set_characters_time(
        &mut self,
        hours: u8,
        minutes: u8,
        leading_zero: bool,
        colon: SegmentState,
        segment_blink: [bool; 4],
    ) {
        self.colon = colon;

        if (hours > 99) || (minutes > 99) {
            self.characters = [
                (
                    'X',
                    if segment_blink[3] {
                        SegmentState::Blink
                    } else {
                        SegmentState::On
                    },
                ),
                (
                    'X',
                    if segment_blink[2] {
                        SegmentState::Blink
                    } else {
                        SegmentState::On
                    },
                ),
                (
                    'X',
                    if segment_blink[1] {
                        SegmentState::Blink
                    } else {
                        SegmentState::On
                    },
                ),
                (
                    'X',
                    if segment_blink[0] {
                        SegmentState::Blink
                    } else {
                        SegmentState::On
                    },
                ),
            ];
        } else {
            self.characters[0] = (
                (b'0' + (minutes % 10)) as char,
                if segment_blink[0] {
                    SegmentState::Blink
                } else {
                    SegmentState::On
                },
            );
            self.characters[1] = (
                (b'0' + (minutes / 10)) as char,
                if segment_blink[1] {
                    SegmentState::Blink
                } else {
                    SegmentState::On
                },
            );
            self.characters[2] = (
                (b'0' + (hours % 10)) as char,
                if segment_blink[2] {
                    SegmentState::Blink
                } else {
                    SegmentState::On
                },
            );
            if leading_zero || (hours >= 10) {
                self.characters[3] = (
                    (b'0' + (hours / 10)) as char,
                    if segment_blink[3] {
                        SegmentState::Blink
                    } else {
                        SegmentState::On
                    },
                );
            }
        }
    }

    pub fn clear_characters(&mut self) {
        self.characters = [(' ', SegmentState::Off); 4];
        self.colon = SegmentState::Off;
    }

    pub fn set_colon(&mut self, state: SegmentState) {
        self.colon = state;
    }

    pub fn set_heat(&mut self, top: SegmentState, bottom: SegmentState) {
        self.heat_top = top;
        self.heat_bottom = bottom;
    }

    pub fn set_smoke(&mut self, state: SegmentState) {
        self.smoke = state;
    }

    pub fn set_bluetooth(&mut self, state: SegmentState) {
        self.bluetooth = state;
    }

    pub fn set_reload(&mut self, state: SegmentState) {
        self.reload = state;
    }

    pub fn set_time(&mut self, state: SegmentState) {
        self.time = state;
    }

    pub fn set_temp(&mut self, state: SegmentState) {
        self.temp = state;
    }

    pub fn set_probe(&mut self, index: u8, state: SegmentState) {
        if (index as usize) < self.probe.len() {
            self.probe[index as usize] = state;
        }
    }
}

#[embassy_executor::task]
pub async fn display_task(mut display: Display<'static>) {
    display.init();
    #[cfg(model = "electric_710")]
    display.boot_animation().await;
    let mut last_blink_time = Instant::now();
    let mut blink_cnt = 0u8;
    let mut ui_state = UIState::idle();
    #[cfg(model = "electric_710")]
    let mut fire = crate::electric_710::Fire::new(0x0710_f1e);
    #[cfg(model = "electric_710")]
    let mut next_fire = Instant::now();

    loop {
        // 710: the fire screen shows when the panel is left alone and diagnostics
        // are off; it animates at ~8 frames a second.
        #[cfg(model = "electric_710")]
        {
            let diag = crate::diag_710::DIAG_TEXT.lock(|t| t.borrow().is_some());
            if !diag && crate::diag_710::display_asleep() {
                if let Ok(s) = embassy_time::with_deadline(next_fire, UI_STATE.wait()).await {
                    ui_state = s;
                }
                next_fire = Instant::now() + Duration::from_millis(120);
                let power_on = crate::device_state::DEVICE_STATE_CHANGE
                    .anon_receiver()
                    .try_get()
                    .is_some_and(|s| s.power_on);
                let relay = crate::heater::HEATER_STATUS.lock(|s| s.borrow().relay_on);
                let level = match (power_on, relay) {
                    (_, true) => crate::electric_710::FireLevel::High,
                    (true, false) => crate::electric_710::FireLevel::Low,
                    (false, false) => crate::electric_710::FireLevel::Embers,
                };
                display.show_raw(&fire.frame(level)).await;
                continue;
            }
        }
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
        render::render(&ui_state, &mut display);
        // 710 diagnostic mode takes over the glass while it is on.
        #[cfg(model = "electric_710")]
        if let Some(text) = crate::diag_710::DIAG_TEXT.lock(|t| *t.borrow()) {
            display.clear();
            display.set_backlight(true);
            display.set_characters(text, [false; 4]);
        }
        display.update(blink_cnt >= 2, (blink_cnt & 1) == 1).await;
    }
}
