//! Model of the Gravity 800 controller's 4 segment LCD panel.
//! The character mappings are defined in src/ui/gravity_800/display/lcd_segments.json, and the
//! model reuses the generated character lookup table.

use crate::ht1621::{Ht1621, RAM_SIZE};

mod lcd_segments {
    include!("../../../../src/ui/gravity_800/display/lcd_segments.rs");
}

use lcd_segments::{CHARACTER_TABLE, Character as Row, SEGMENT_TABLE};

/// The firmware writes a segment vector at bytes 17 to 26 of an HT1621
/// write frame that starts at RAM address 0 (see `Display::update` in
/// `src/ui/gravity_800/display.rs`). The frame's first 9 bits are the mode and the address.
const VECTOR_FRAME_BYTE: usize = 17;

/// The RAM address, and bit within its 4-bit word, that bit `bit` of byte
/// `byte` of a segment vector ends up in.
fn ram_bit(byte: usize, bit: usize) -> (usize, usize) {
    // Frames are sent most significant bit first; data words D0 first.
    let frame_bit = (VECTOR_FRAME_BYTE + byte) * 8 + (7 - bit);
    let data_bit = frame_bit - 9;
    (data_bit / 4 % RAM_SIZE, data_bit % 4)
}

/// The RAM's contents as a segment vector.
fn segment_vector(ram: &[u8; RAM_SIZE]) -> [u8; 10] {
    let mut vector = [0u8; 10];
    for (byte, value) in vector.iter_mut().enumerate() {
        for bit in 0..8 {
            let (address, ram_bit) = ram_bit(byte, bit);
            *value |= (ram[address] >> ram_bit & 1) << bit;
        }
    }
    vector
}

/// The glyphs of one character position, indexed as the firmware does:
/// `0`-`9` from its digit-0 row, `A`-`Z` from its letter-A row, then `°` and
/// `-`.
fn glyphs(digit_0: Row, letter_a: Row, degree: Row, dash: Row) -> Vec<(char, [u8; 10])> {
    let (digit_0, letter_a) = (digit_0 as usize, letter_a as usize);
    let digits = ('0'..='9').map(|c| (c, CHARACTER_TABLE[digit_0 + (c as usize - '0' as usize)]));
    let letters = ('A'..='Z').map(|c| (c, CHARACTER_TABLE[letter_a + (c as usize - 'A' as usize)]));
    digits
        .chain(letters)
        .chain([
            ('°', CHARACTER_TABLE[degree as usize]),
            ('-', CHARACTER_TABLE[dash as usize]),
        ])
        .collect()
}

/// What one character position shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Character {
    /// No segment lit.
    Blank,
    /// A character of the firmware's font. `0` and `O` are drawn the same,
    /// and decode as `0`.
    Glyph(char),
    /// Lit segments that are not a character of the font, as the bits of a
    /// segment vector.
    Unknown([u8; 10]),
}

/// Which indicators are lit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Indicators {
    pub colon: bool,
    pub heat_top: bool,
    pub heat_bottom: bool,
    pub smoke: bool,
    pub bluetooth: bool,
    pub reload: bool,
    pub time: bool,
    pub temp: bool,
    /// Probes 1 to 4.
    pub probe: [bool; 4],
}

/// What the panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayState {
    /// The four characters, left to right.
    pub characters: [Character; 4],
    pub indicators: Indicators,
    pub segments: [u8; 10],
}

impl DisplayState {
    /// What the panel shows with the controller's RAM holding `ram` and its
    /// LCD on.
    pub fn from_ram(ram: &[u8; RAM_SIZE]) -> Self {
        let vector = segment_vector(ram);
        // The firmware's CH3 is the leftmost character.
        let positions = [
            glyphs(Row::CH3_0, Row::CH3_A, Row::CH3_DEG, Row::CH3_DASH),
            glyphs(Row::CH2_0, Row::CH2_A, Row::CH2_DEG, Row::CH2_DASH),
            glyphs(Row::CH1_0, Row::CH1_A, Row::CH1_DEG, Row::CH1_DASH),
            glyphs(Row::CH0_0, Row::CH0_A, Row::CH0_DEG, Row::CH0_DASH),
        ];
        let characters = positions.map(|glyphs| {
            // The segments belonging to this position: all its glyphs' together.
            let mut shown = [0u8; 10];
            for (_, glyph) in &glyphs {
                shown
                    .iter_mut()
                    .zip(glyph)
                    .for_each(|(bits, segment)| *bits |= segment);
            }
            shown
                .iter_mut()
                .zip(vector)
                .for_each(|(bits, lit)| *bits &= lit);
            if shown == [0; 10] {
                Character::Blank
            } else if let Some(&(glyph, _)) = glyphs.iter().find(|(_, glyph)| *glyph == shown) {
                Character::Glyph(glyph)
            } else {
                Character::Unknown(shown)
            }
        });
        // Whether every segment of an indicator's row is lit.
        let indicator = |indicator: Row| {
            vector
                .iter()
                .zip(CHARACTER_TABLE[indicator as usize])
                .all(|(lit, segment)| lit & segment == segment)
        };
        Self {
            characters,
            indicators: Indicators {
                colon: indicator(Row::COL),
                heat_top: indicator(Row::HT1),
                heat_bottom: indicator(Row::HT2),
                smoke: indicator(Row::SMK),
                bluetooth: indicator(Row::BT),
                reload: indicator(Row::RLD),
                time: indicator(Row::TIME),
                temp: indicator(Row::TEMP),
                probe: [Row::MP1, Row::MP2, Row::MP3, Row::MP4].map(indicator),
            },
            segments: vector,
        }
    }

    /// What the panel shows, driven by `controller`: nothing at all unless
    /// its system oscillator and LCD are on.
    pub fn from_controller(controller: &Ht1621) -> Self {
        if controller.system_enabled() && controller.lcd_on() {
            Self::from_ram(&controller.ram())
        } else {
            Self::from_ram(&[0; RAM_SIZE])
        }
    }

    /// The names of the segments lit
    pub fn lit_segments(&self) -> Vec<&'static str> {
        SEGMENT_TABLE
            .iter()
            .filter(|(_, byte, bit)| self.segments[*byte] >> bit & 1 == 1)
            .map(|(name, ..)| *name)
            .collect()
    }

    /// The characters as text, left to right: a blank position as a space,
    /// an unknown pattern as `?`.
    pub fn text(&self) -> String {
        self.characters
            .iter()
            .map(|character| match character {
                Character::Blank => ' ',
                Character::Glyph(glyph) => *glyph,
                Character::Unknown(_) => '?',
            })
            .collect()
    }
}
