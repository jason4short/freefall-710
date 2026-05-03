use esp_hal::{Async, spi};

mod lcd_segments;

pub struct DisplayState {
    pub characters: [char; 4],
    pub colon: bool,
    pub heat_top: bool,
    pub smoke: bool,
    pub heat_bottom: bool,
    pub bluetooth: bool,
    pub reload: bool,
    pub time: bool,
    pub temp: bool,
    pub meat_probe: [bool; 4],
}

impl DisplayState {
    pub fn new() -> Self {
        Self {
            characters: [' '; 4],
            colon: false,
            heat_top: false,
            smoke: false,
            heat_bottom: false,
            bluetooth: false,
            reload: false,
            time: false,
            temp: false,
            meat_probe: [false; 4],
        }
    }

    fn or_byte_vec(a: &mut [u8; 10], b: &[u8; 10]) {
        for i in 0..10 {
            a[i] |= b[i];
        }
    }

    pub fn to_byte_vec(&self) -> [u8; 10] {
        let mut bytes = [0u8; 10];

        for (i, &ch) in self.characters.iter().enumerate() {
            if ch != ' ' {
                let char_index = match ch {
                    '0'..='9' => (ch as usize - '0' as usize) + match i  {
                        0 => lcd_segments::Character::CH0_0,
                        1 => lcd_segments::Character::CH1_0,
                        2 => lcd_segments::Character::CH2_0,
                        3 => lcd_segments::Character::CH3_0,
                        _ => continue, // Skip unsupported positions
                    } as usize,
                    'A'..='Z' => (ch as usize - 'A' as usize) + match i {
                        0 => lcd_segments::Character::CH0_A,
                        1 => lcd_segments::Character::CH1_A,
                        2 => lcd_segments::Character::CH2_A,
                        3 => lcd_segments::Character::CH3_A,
                        _ => continue, // Skip unsupported positions
                    } as usize,
                    '°' => (match i {
                        0 => lcd_segments::Character::CH0_DEG,
                        1 => lcd_segments::Character::CH1_DEG,
                        2 => lcd_segments::Character::CH2_DEG,
                        3 => lcd_segments::Character::CH3_DEG,
                        _ => continue, // Skip unsupported positions
                    } as usize),
                    _ => continue, // Skip unsupported characters
                };
                Self::or_byte_vec(&mut bytes, &lcd_segments::CHARACTER_TABLE[char_index]);
            }
        }

        if self.colon {
            Self::or_byte_vec(&mut bytes, &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::COL as usize]);
        }

        if self.heat_top {
            Self::or_byte_vec(&mut bytes, &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::HT1 as usize]);
        }

        if self.smoke {
            Self::or_byte_vec(&mut bytes, &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::SMK as usize]);
        }

        if self.heat_bottom {
            Self::or_byte_vec(&mut bytes, &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::HT2 as usize]);
        }

        if self.bluetooth {
            Self::or_byte_vec(&mut bytes, &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::BT as usize]);
        }

        if self.reload {
            Self::or_byte_vec(&mut bytes, &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::RLD as usize]);
        }

        if self.time {
            Self::or_byte_vec(&mut bytes, &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::TIME as usize]);
        }

        if self.temp {
            Self::or_byte_vec(&mut bytes, &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::TEMP as usize]);
        }

        for (i, &en) in self.meat_probe.iter().enumerate() {
            if en {
                Self::or_byte_vec(&mut bytes, &lcd_segments::CHARACTER_TABLE[lcd_segments::Character::MP1 as usize + i]);
            }
        }

        return bytes;
    }

    pub fn set_characters(&mut self, chars: [char; 4]) {
        self.characters = [chars[3], chars[2], chars[1], chars[0]];
    }

    pub fn set_characters_number(&mut self, mut num: u16, leading_zero: bool) {
        if num > 9999 {
            self.characters = ['X', 'X', 'X', 'X'];
            return;
        } else {
            for ch in self.characters.iter_mut() {
                *ch = (b'0' + (num % 10) as u8) as char;
                num /= 10;
                if num == 0 && !leading_zero {
                    break;
                }
            }
        }
    }

    pub fn set_characters_time(&mut self, hours: u8, minutes: u8, leading_zero: bool, colon: bool) {
        self.colon = colon;

        if (hours > 99) || (minutes > 99) {
            self.characters = ['X', 'X', 'X', 'X'];
        } else {
            self.characters[0] = (b'0' + (minutes % 10) as u8) as char;
            self.characters[1] = (b'0' + (minutes / 10) as u8) as char;
            self.characters[2] = (b'0' + (hours % 10) as u8) as char;
            if leading_zero || (hours >= 10) {
                self.characters[3] = (b'0' + (hours / 10) as u8) as char;
            }
        }
    }

    pub fn clear_characters(&mut self) {
        self.characters = [' '; 4];
        self.colon = false;
    }

    pub fn set_colon(&mut self, enabled: bool) {
        self.colon = enabled;
    }

    pub fn set_heat(&mut self, top: bool, bottom: bool) {
        self.heat_top = top;
        self.heat_bottom = bottom;
    }

    pub fn set_smoke(&mut self, enabled: bool) {
        self.smoke = enabled;
    }

    pub fn set_bluetooth(&mut self, enabled: bool) {
        self.bluetooth = enabled;
    }

    pub fn set_reload(&mut self, enabled: bool) {
        self.reload = enabled;
    }

    pub fn set_time(&mut self, enabled: bool) {
        self.time = enabled;
    }

    pub fn set_temp(&mut self, enabled: bool) {
        self.temp = enabled;
    }

    pub fn set_meat_probe(&mut self, index: u8, enabled: bool) {
        if (index as usize) < self.meat_probe.len() {
            self.meat_probe[index as usize] = enabled;
        }
    }

    pub fn update_display(&mut self, spi: &mut spi::master::Spi<'_, Async>) {
        let mut display_data  = [0u8; 32];
        display_data[0] = 0xA0;
        display_data[17..27].copy_from_slice(&self.to_byte_vec());
        spi.write(&display_data).unwrap();

    }
}

pub fn init_lcd(spi: &mut spi::master::Spi<'_, Async>) {
    let set_bias = [0x85u8, 0x20u8]; // BIAS 1/3 10:4 COM
    let set_clk  = [0x83u8, 0x00u8]; // RC 256K
    let sys_off  = [0x80u8, 0x00u8]; // SYS DIS
    let wdt_dis  = [0x80u8, 0xa0u8]; // WDT DIS
    let sys_en   = [0x80u8, 0x20u8]; // SYS EN
    let lcd_on   = [0x80u8, 0x60u8]; // LCD ON

    let _ = spi.write(&set_bias);
    let _ = spi.write(&set_clk);
    let _ = spi.write(&sys_off);
    let _ = spi.write(&wdt_dis);
    let _ = spi.write(&sys_en);
    let _ = spi.write(&lcd_on);
}
