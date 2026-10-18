use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant};
use esp_hal::spi::master::{AnySpi, Config as SpiConfig};
use esp_hal::spi::{BitOrder as SpiBitOrder, Mode as SpiMode};
use esp_hal::time::Rate;
use esp_hal::{
    Async,
    gpio::{self, AnyPin, Output},
    spi::master::Spi,
};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

mod lcd_segments;

pub static DISPLAY_STATE: Signal<CriticalSectionRawMutex, DisplayState> = Signal::new();
#[derive(Clone, Copy, PartialEq)]
pub enum SegmentState {
    Off,
    On,
    Blink,
    BlinkFast,
}

pub struct DisplayState {
    pub backlight: bool,
    pub characters: [(char, SegmentState); 4],
    pub colon: SegmentState,
    pub heat_top: SegmentState,
    pub smoke: SegmentState,
    pub heat_bottom: SegmentState,
    pub bluetooth: SegmentState,
    pub reload: SegmentState,
    pub time: SegmentState,
    pub temp: SegmentState,
    pub probe: [SegmentState; 4],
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

impl Default for DisplayState {
    fn default() -> Self {
        Self::new()
    }
}

impl DisplayState {
    pub fn new() -> Self {
        Self {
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

    fn or_byte_vec(a: &mut [u8; 10], b: &[u8; 10]) {
        for i in 0..10 {
            a[i] |= b[i];
        }
    }

    fn to_byte_vec(&self, blink_on: bool, blink_fast_on: bool) -> [u8; 10] {
        let mut bytes = [0u8; 10];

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
                Self::or_byte_vec(&mut bytes, &lcd_segments::CHARACTER_TABLE[char_index]);
            }
        }

        if self.colon.is_on(blink_on, blink_fast_on) {
            Self::or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::COL as usize],
            );
        }

        if self.heat_top.is_on(blink_on, blink_fast_on) {
            Self::or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::HT1 as usize],
            );
        }

        if self.smoke.is_on(blink_on, blink_fast_on) {
            Self::or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::SMK as usize],
            );
        }

        if self.heat_bottom.is_on(blink_on, blink_fast_on) {
            Self::or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::HT2 as usize],
            );
        }

        if self.bluetooth.is_on(blink_on, blink_fast_on) {
            Self::or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::BT as usize],
            );
        }

        if self.reload.is_on(blink_on, blink_fast_on) {
            Self::or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::RLD as usize],
            );
        }

        if self.time.is_on(blink_on, blink_fast_on) {
            Self::or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::TIME as usize],
            );
        }

        if self.temp.is_on(blink_on, blink_fast_on) {
            Self::or_byte_vec(
                &mut bytes,
                &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::TEMP as usize],
            );
        }

        for (i, &en) in self.probe.iter().enumerate() {
            if en.is_on(blink_on, blink_fast_on) {
                Self::or_byte_vec(
                    &mut bytes,
                    &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::MP1 as usize + i],
                );
            }
        }

        bytes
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

pub struct LcdDisplay<'a> {
    disp_spi: Spi<'a, Async>,
    backlight: Output<'a>,
}

impl<'a> LcdDisplay<'a> {
    pub fn new(
        spi_periph: AnySpi<'a>,
        sck_pin: AnyPin<'a>,
        mosi_pin: AnyPin<'a>,
        cs_pin: AnyPin<'a>,
        backlight_pin: AnyPin<'a>,
    ) -> Self {
        let disp_spi = Spi::new(
            spi_periph,
            SpiConfig::default()
                .with_frequency(Rate::from_mhz(1))
                .with_mode(SpiMode::_3) // Drive on fallint edge, sample on rising edge, clock idle high
                .with_write_bit_order(SpiBitOrder::MsbFirst),
        )
        .unwrap()
        .with_sck(sck_pin)
        .with_mosi(mosi_pin)
        .with_cs(cs_pin)
        .into_async();

        let backlight: gpio::Output<'_> = gpio::Output::new(
            backlight_pin,
            gpio::Level::High,
            gpio::OutputConfig::default()
                .with_drive_mode(gpio::DriveMode::PushPull)
                .with_drive_strength(gpio::DriveStrength::_10mA),
        );

        LcdDisplay { disp_spi, backlight }
    }

    pub fn init_lcd(&mut self) {
        // Shut off backlight
        self.backlight.set_high();

        let set_bias = [0x85u8, 0x20u8]; // BIAS 1/3 10:4 COM
        let set_clk = [0x83u8, 0x00u8]; // RC 256K
        let sys_off = [0x80u8, 0x00u8]; // SYS DIS
        let wdt_dis = [0x80u8, 0xa0u8]; // WDT DIS
        let sys_en = [0x80u8, 0x20u8]; // SYS EN
        let lcd_on = [0x80u8, 0x60u8]; // LCD ON

        let _ = self.disp_spi.write(&set_bias);
        let _ = self.disp_spi.write(&set_clk);
        let _ = self.disp_spi.write(&sys_off);
        let _ = self.disp_spi.write(&wdt_dis);
        let _ = self.disp_spi.write(&sys_en);
        let _ = self.disp_spi.write(&lcd_on);
    }

    pub async fn update_display(
        &mut self,
        state: &DisplayState,
        blink_on: bool,
        blink_fast_on: bool,
    ) {
        // Turn off backlight before updating display
        if !state.backlight {
            self.backlight.set_high();
        }

        // Update display
        let mut display_data = [0u8; 32];
        display_data[0] = 0xA0;
        display_data[17..27].copy_from_slice(&state.to_byte_vec(blink_on, blink_fast_on));
        self.disp_spi
            .transfer_in_place_async(&mut display_data)
            .await
            .unwrap();
        self.disp_spi.flush_async().await.unwrap();

        // Turn on backlight after updating display
        if state.backlight {
            self.backlight.set_low();
        }
    }
}

#[embassy_executor::task]
pub async fn lcd_display_task(mut display: LcdDisplay<'static>) {
    display.init_lcd();
    let mut last_blink_time = Instant::now();
    let mut blink_cnt = 0u8;
    let mut state = DisplayState::new();

    loop {
        let new_state = embassy_time::with_deadline(
            last_blink_time + Duration::from_millis(250),
            DISPLAY_STATE.wait(),
        )
        .await;
        match new_state {
            Ok(new_state) => {
                state = new_state;
            }
            Err(_) => {
                blink_cnt = (blink_cnt + 1) % 4;
                last_blink_time = Instant::now();
            }
        };
        display
            .update_display(&state, blink_cnt >= 2, (blink_cnt & 1) == 1)
            .await;
    }
}
