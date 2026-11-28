//! Masterbuilt 710 front panel: pure decoding of what the stock hardware sends.
//!
//! Everything here comes from the stock firmware (MB_W710 3.2.00, ESP-IDF v4.2),
//! read in Ghidra; see doc/electric_710.md. The functions are plain and compiled for
//! every model so the simulator test suite covers them; only the electric_710 build
//! wires them into the ADC task.

/// Raw 12-bit reading of the panel's NTC divider at each whole degree C, 0..=200.
/// Copied from the stock firmware's lookup table (0x3f406b64), used by `FUN_400e0be4`
/// for the four meat probes and the chamber sensor alike. Descending: hotter reads lower.
pub const THERMISTOR_TABLE: [u16; 201] = [
    3973, 3967, 3960, 3953, 3946, 3939, 3931, 3923, 3915, 3906, // 0 C
    3898, 3888, 3879, 3869, 3858, 3847, 3836, 3825, 3813, 3800, // 10 C
    3788, 3774, 3761, 3746, 3732, 3717, 3701, 3685, 3669, 3652, // 20 C
    3635, 3617, 3598, 3579, 3560, 3540, 3520, 3499, 3477, 3455, // 30 C
    3433, 3410, 3386, 3362, 3338, 3312, 3287, 3261, 3234, 3208, // 40 C
    3180, 3152, 3124, 3095, 3066, 3036, 3006, 2976, 2945, 2914, // 50 C
    2883, 2851, 2819, 2787, 2754, 2721, 2688, 2655, 2621, 2588, // 60 C
    2554, 2520, 2486, 2451, 2417, 2383, 2349, 2314, 2280, 2245, // 70 C
    2211, 2177, 2143, 2109, 2075, 2041, 2007, 1974, 1941, 1908, // 80 C
    1875, 1842, 1810, 1778, 1746, 1714, 1683, 1652, 1621, 1591, // 90 C
    1561, 1532, 1502, 1473, 1445, 1417, 1389, 1362, 1335, 1308, // 100 C
    1282, 1256, 1230, 1205, 1181, 1157, 1133, 1109, 1086, 1064, // 110 C
    1041, 1020, 998, 977, 956, 936, 916, 897, 878, 859, // 120 C
    840, 822, 805, 787, 770, 754, 738, 722, 706, 691, // 130 C
    676, 661, 647, 633, 619, 606, 593, 580, 567, 555, // 140 C
    543, 531, 520, 508, 497, 487, 476, 466, 456, 446, // 150 C
    436, 427, 418, 409, 400, 392, 383, 375, 367, 359, // 160 C
    352, 344, 337, 330, 323, 316, 309, 303, 297, 290, // 170 C
    284, 278, 273, 267, 261, 256, 251, 246, 241, 236, // 180 C
    231, 226, 221, 217, 213, 208, 204, 200, 196, 192, // 190 C
    188, // 200 C
];

/// Above this a probe or the chamber sensor is unplugged (stock: 4050, rearms at 4039).
pub const OPEN_CIRCUIT: u16 = 4050;
/// Below this the sensor is shorted (stock flags < 10, rearms above 15).
pub const SHORT_CIRCUIT: u16 = 10;

/// Raw reading to degrees C, interpolated between the stock table's whole degrees.
/// `None` for an open or shorted sensor, or a reading outside 0..=200 C.
pub fn raw_to_c(raw: u16) -> Option<f32> {
    if !(SHORT_CIRCUIT..=OPEN_CIRCUIT).contains(&raw) {
        return None;
    }
    let t = &THERMISTOR_TABLE;
    if raw > t[0] || raw < t[t.len() - 1] {
        return None; // colder than 0 C or hotter than 200 C: outside the table
    }
    // First entry at or below the reading; the table descends with temperature.
    let i = t.iter().position(|&v| v <= raw)?;
    if i == 0 || t[i] == raw {
        return Some(i as f32);
    }
    let (hi, lo) = (t[i - 1] as f32, t[i] as f32);
    Some((i - 1) as f32 + (hi - raw as f32) / (hi - lo))
}

/// What the stock firmware's button ladder on channel 0 decodes to (`FUN_400e09f0`).
/// Codes 0x01..0x10 are single keys; 0x06 and 0x11 are two-key combinations.
/// Which physical key is which code is not mapped yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKeys {
    None,
    Key01,
    Key02,
    Key04,
    Key08,
    Key10,
    Combo06,
    Combo11,
}

/// Channel 0 to the key(s) held, with the stock firmware's bands.
pub fn decode_keys(raw: u16) -> PanelKeys {
    match raw {
        158..=500 => PanelKeys::Key08,
        600..=780 => PanelKeys::Combo11,
        820..=1200 => PanelKeys::Key10,
        1300..=2000 => PanelKeys::Key01,
        2300..=2940 => PanelKeys::Combo06,
        2950..=3400 => PanelKeys::Key04,
        3500..=3911 => PanelKeys::Key02,
        _ => PanelKeys::None,
    }
}

/// Probe jacks 1..4 sit on channels 4..1 (reversed), per `FUN_400e2214`.
pub fn probe_channels(ch: &[u16; 7]) -> [u16; 4] {
    [ch[4], ch[3], ch[2], ch[1]]
}

/// The cabinet (chamber) sensor is channel 5.
pub fn chamber_channel(ch: &[u16; 7]) -> u16 {
    ch[5]
}

// ---------------------------------------------------------------------------
// Segment LCD (GS1621 / HT1621, CS=4 WR=16 DATA=17)

/// Stock font (0x3f406914): 0-9, then A-Z at 10..=35, then 36 all-on, 37 '-',
/// 38 all-on, 39 blank. Each glyph is 16 segments: low byte to buffer byte 4+2k,
/// high byte to 5+2k for character cell k (`FUN_400dfce4`, position table 0x3f40696c).
pub const FONT: [u16; 40] = [
    0x8db1, 0x0c00, 0xa995, 0xad85, 0x2c24, 0xa5a5, 0xa5b5, 0x8c80, 0xadb5, 0xada5,
    0xacb4, 0x2535, 0x81b1, 0x2d15, 0xa1b5, 0xa0b4, 0xa5b1, 0x2c34, 0x1008, 0x4d01,
    0x4234, 0x0131, 0x4c70, 0x0e70, 0x8db1, 0xa8b4, 0xaca4, 0xaab4, 0xa5a5, 0x9088,
    0x0d31, 0x0e40, 0x0e32, 0x4242, 0x3824, 0xc183, 0xffff, 0x2004, 0xffff, 0x0000,
];

/// Display RAM the stock firmware keeps: 32 nibbles, sent as 16 bytes MSB first.
pub const LCD_BYTES: usize = 16;

/// Font glyph for a character, if the 710 glass can show it.
pub fn glyph(ch: char) -> Option<u16> {
    match ch {
        '0'..='9' => Some(FONT[ch as usize - '0' as usize]),
        'A'..='Z' => Some(FONT[10 + ch as usize - 'A' as usize]),
        'a'..='z' => Some(FONT[10 + ch as usize - 'a' as usize]),
        '-' => Some(FONT[37]),
        ' ' => Some(0),
        _ => None,
    }
}

/// ORs a glyph into character cell `cell` (0 = leftmost, 3 = rightmost) of the buffer.
pub fn place(buf: &mut [u8; LCD_BYTES], cell: usize, glyph: u16) {
    if cell < 4 {
        buf[4 + 2 * cell] |= glyph as u8;
        buf[5 + 2 * cell] |= (glyph >> 8) as u8;
    }
}

/// Icon bits the stock firmware sets for icons 1..=10 (`FUN_400df9f4`): (byte, mask).
/// What each icon depicts is not mapped yet.
pub const ICONS: [(usize, u8); 10] = [
    (13, 0x80), (13, 0x40), (13, 0x20), (13, 0x10), (12, 0x01),
    (12, 0x02), (12, 0x04), (12, 0x08), (12, 0x20), (12, 0x10),
];

/// HT1621 WRITE frame for the whole display: ID `101`, address 0 (6 bits), then the
/// 16 buffer bytes MSB first, exactly as the stock bit-bang clocks them
/// (`FUN_400df73c`). 137 bits, padded to 18 bytes; the padding only reaches the
/// unused nibble at address 0 after the address wraps.
pub fn ht1621_frame(buf: &[u8; LCD_BYTES]) -> [u8; LCD_BYTES + 2] {
    let mut out = [0u8; LCD_BYTES + 2];
    let mut bit = 0usize;
    let mut push = |b: bool, out: &mut [u8; LCD_BYTES + 2]| {
        if b {
            out[bit / 8] |= 0x80 >> (bit % 8);
        }
        bit += 1;
    };
    for b in [true, false, true, false, false, false, false, false, false] {
        push(b, &mut out);
    }
    for &byte in buf {
        for i in (0..8).rev() {
            push(byte >> i & 1 == 1, &mut out);
        }
    }
    out
}

/// The 16 segments of one character cell, worked out from [`FONT`]: the high byte
/// drives the right half of the cell and the low byte the left half.
/// (`I` = upper centre bar, `L` = lower centre bar; `H`/`J` upper diagonals,
/// `K`/`M` lower diagonals.)
pub mod seg {
    pub const A1: u16 = 0x0080; // top, left half
    pub const A2: u16 = 0x8000; // top, right half
    pub const B: u16 = 0x0800; // upper right
    pub const C: u16 = 0x0400; // lower right
    pub const D1: u16 = 0x0001; // bottom, left half
    pub const D2: u16 = 0x0100; // bottom, right half
    pub const E: u16 = 0x0010; // lower left
    pub const F: u16 = 0x0020; // upper left
    pub const G1: u16 = 0x0004; // middle, left half
    pub const G2: u16 = 0x2000; // middle, right half
    pub const H: u16 = 0x0040;
    pub const I: u16 = 0x0008;
    pub const J: u16 = 0x4000;
    pub const K: u16 = 0x0002;
    pub const L: u16 = 0x1000;
    pub const M: u16 = 0x0200;
}

/// The outline of the whole four-cell display, clockwise from the top left.
const PERIMETER: [(usize, u16); 20] = {
    use seg::*;
    [
        (0, A1), (0, A2), (1, A1), (1, A2), (2, A1), (2, A2), (3, A1), (3, A2),
        (3, B), (3, C),
        (3, D2), (3, D1), (2, D2), (2, D1), (1, D2), (1, D1), (0, D2), (0, D1),
        (0, E), (0, F),
    ]
};

/// Rows of segments from the bottom of a cell to the top, for the rising-heat fill.
const RISE: [u16; 5] = {
    use seg::*;
    [D1 | D2, E | C | K | L | M, G1 | G2, F | B | H | I | J, A1 | A2]
};

const COMET_LAPS: usize = 2;
const COMET_TAIL: usize = 4;

/// Startup animation. A glowing ember laps the outline twice, heat rises row by row
/// until every segment and icon is lit (a full lamp test, handy at bring-up), drains
/// away top first, and then "710" reads out. Returns frame `n` and how long to hold
/// it in milliseconds, or `None` after the last frame. About 3.5 s in all.
pub fn boot_frame(n: usize) -> Option<([u8; LCD_BYTES], u64)> {
    let mut buf = [0u8; LCD_BYTES];
    let fill = |buf: &mut [u8; LCD_BYTES], rows: &[u16]| {
        let g = rows.iter().fold(0, |a, r| a | r);
        for cell in 0..4 {
            place(buf, cell, g);
        }
    };

    let comet = PERIMETER.len() * COMET_LAPS;
    if n < comet {
        for k in 0..COMET_TAIL.min(n + 1) {
            let (cell, s) = PERIMETER[(n - k) % PERIMETER.len()];
            place(&mut buf, cell, s);
        }
        return Some((buf, 35));
    }
    let n = n - comet;
    if n < RISE.len() {
        fill(&mut buf, &RISE[..=n]);
        if n == RISE.len() - 1 {
            for (byte, mask) in ICONS {
                buf[byte] |= mask;
            }
            return Some((buf, 700));
        }
        return Some((buf, 110));
    }
    let n = n - RISE.len();
    if n < RISE.len() {
        // Drain from the top; the last step is a blank frame.
        fill(&mut buf, &RISE[..RISE.len() - 1 - n]);
        return Some((buf, 70));
    }
    match n - RISE.len() {
        0 => {
            for (cell, ch) in [(1, '7'), (2, '1'), (3, '0')] {
                place(&mut buf, cell, glyph(ch).unwrap_or(0));
            }
            Some((buf, 1000))
        }
        _ => None,
    }
}

/// Flame heights for the fire screen: 0 = embers, 4 = flames to the top.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FireLevel {
    /// Smoker off: a few embers glowing along the bottom.
    Embers,
    /// On, element resting.
    Low,
    /// Element firing.
    High,
}

/// Animated fire across the four cells. Each cell's flame height wanders around a
/// target set by the level, its neighbours pull it along, and the partly lit top
/// row flickers. Call [`Fire::frame`] every ~120 ms.
pub struct Fire {
    rng: u32,
    /// Flame height per cell in tenths of a row, 0..=50.
    heights: [i32; 4],
}

impl Fire {
    pub const fn new(seed: u32) -> Self {
        Fire { rng: seed | 1, heights: [10; 4] }
    }

    fn next(&mut self) -> u32 {
        // xorshift32
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        x
    }

    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + (self.next() % (hi - lo + 1) as u32) as i32
    }

    pub fn frame(&mut self, level: FireLevel) -> [u8; LCD_BYTES] {
        let (target, spread) = match level {
            FireLevel::Embers => (6, 5),
            FireLevel::Low => (22, 8),
            FireLevel::High => (40, 10),
        };
        let mut buf = [0u8; LCD_BYTES];
        let old = self.heights;
        for cell in 0..4usize {
            let left = old[cell.saturating_sub(1)];
            let right = old[(cell + 1).min(3)];
            let goal = target + self.range(-spread, spread);
            let mut h = old[cell] + (goal - old[cell]) / 3 + (left + right - 2 * old[cell]) / 6 + self.range(-4, 4);
            h = h.clamp(0, 50);
            self.heights[cell] = h;
            let full = (h / 10) as usize;
            let mut glyph = RISE[..full.min(RISE.len())].iter().fold(0u16, |a, r| a | r);
            // Partly lit next row: each of its segments shows with the fractional chance.
            if full < RISE.len() {
                let frac = (h % 10) as u32;
                let row = RISE[full];
                for bit in 0..16 {
                    let m = 1u16 << bit;
                    if row & m != 0 && self.next() % 10 < frac {
                        glyph |= m;
                    }
                }
            }
            place(&mut buf, cell, glyph);
        }
        buf
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit_rows(buf: &[u8; LCD_BYTES], cell: usize) -> usize {
        let g = buf[4 + 2 * cell] as u16 | (buf[5 + 2 * cell] as u16) << 8;
        RISE.iter().rposition(|r| g & r != 0).map_or(0, |i| i + 1)
    }

    #[freefall_test::test]
    fn fire_height_follows_the_level() {
        let mut fire = Fire::new(0x710);
        let mean = |fire: &mut Fire, level| {
            let mut sum = 0;
            for _ in 0..200 {
                let f = fire.frame(level);
                sum += (0..4).map(|c| lit_rows(&f, c)).sum::<usize>();
            }
            sum as f32 / 800.0
        };
        let embers = mean(&mut fire, FireLevel::Embers);
        let low = mean(&mut fire, FireLevel::Low);
        let high = mean(&mut fire, FireLevel::High);
        assert!(embers < 1.6, "embers {embers}");
        assert!(low > embers + 0.8 && high > low + 0.8, "{embers} {low} {high}");
        // Only the character cells are drawn, never the icons.
        let f = fire.frame(FireLevel::High);
        assert!(f[..4].iter().chain(&f[12..]).all(|&b| b == 0));
    }

    #[freefall_test::test]
    fn fire_flickers() {
        let mut fire = Fire::new(1);
        let a = fire.frame(FireLevel::Low);
        let changed = (0..20).any(|_| fire.frame(FireLevel::Low) != a);
        assert!(changed);
    }

    #[freefall_test::test]
    fn segment_map_covers_every_bit_once() {
        use seg::*;
        let all = [A1, A2, B, C, D1, D2, E, F, G1, G2, H, I, J, K, L, M];
        assert_eq!(all.iter().fold(0u32, |a, &s| a + s.count_ones()), 16);
        assert_eq!(all.iter().fold(0, |a, &s| a | s), 0xffff);
        assert_eq!(RISE.iter().fold(0, |a, &s| a | s), 0xffff);
        // Spot checks against the stock font.
        assert_eq!(glyph('-'), Some(G1 | G2));
        assert_eq!(glyph('1'), Some(B | C));
        assert_eq!(glyph('L'), Some(F | E | D1 | D2));
    }

    #[freefall_test::test]
    fn boot_animation_ends_and_lamp_tests_everything() {
        let mut n = 0;
        let mut total_ms = 0;
        let mut lamp_test = false;
        while let Some((buf, ms)) = boot_frame(n) {
            total_ms += ms;
            let cells_full = (0..4).all(|c| buf[4 + 2 * c] == 0xff && buf[5 + 2 * c] == 0xff);
            let icons_on = ICONS.iter().all(|&(b, m)| buf[b] & m != 0);
            lamp_test |= cells_full && icons_on;
            n += 1;
            assert!(n < 200, "animation never ends");
        }
        assert!(lamp_test, "no frame lights every segment and icon");
        assert!((2000..=5000).contains(&total_ms), "{total_ms} ms");
    }

    #[freefall_test::test]
    fn table_points_match_the_stock_firmware() {
        assert_eq!(raw_to_c(3717), Some(25.0));
        assert_eq!(raw_to_c(1561), Some(100.0));
        assert_eq!(raw_to_c(188), Some(200.0));
    }

    #[freefall_test::test]
    fn readings_between_entries_interpolate() {
        // 107 C reads 1362, 108 C reads the next entry down; halfway is ~107.5 C.
        let (a, b) = (THERMISTOR_TABLE[107], THERMISTOR_TABLE[108]);
        let mid = raw_to_c((a + b) / 2).unwrap();
        assert!((mid - 107.5).abs() < 0.1, "{mid}");
        // Monotonic: a lower reading is always hotter.
        let mut last = -1.0;
        for raw in (200..=3970).rev().step_by(7) {
            let c = raw_to_c(raw).unwrap();
            assert!(c >= last, "{raw} -> {c} after {last}");
            last = c;
        }
    }

    #[freefall_test::test]
    fn open_and_shorted_sensors_read_none() {
        assert_eq!(raw_to_c(4095), None);
        assert_eq!(raw_to_c(OPEN_CIRCUIT + 1), None);
        assert_eq!(raw_to_c(0), None);
        assert_eq!(raw_to_c(SHORT_CIRCUIT - 1), None);
    }

    #[freefall_test::test]
    fn key_ladder_matches_the_stock_bands() {
        assert_eq!(decode_keys(4095), PanelKeys::None);
        assert_eq!(decode_keys(3700), PanelKeys::Key02);
        assert_eq!(decode_keys(3100), PanelKeys::Key04);
        assert_eq!(decode_keys(2600), PanelKeys::Combo06);
        assert_eq!(decode_keys(1600), PanelKeys::Key01);
        assert_eq!(decode_keys(1000), PanelKeys::Key10);
        assert_eq!(decode_keys(700), PanelKeys::Combo11);
        assert_eq!(decode_keys(300), PanelKeys::Key08);
        // Gaps between bands read as nothing held, as stock.
        assert_eq!(decode_keys(2100), PanelKeys::None);
    }

    #[freefall_test::test]
    fn channels_map_to_probes_and_chamber() {
        let ch = [4095, 11, 12, 13, 14, 15, 16];
        assert_eq!(probe_channels(&ch), [14, 13, 12, 11]);
        assert_eq!(chamber_channel(&ch), 15);
    }

    #[freefall_test::test]
    fn glyphs_come_from_the_stock_font() {
        assert_eq!(glyph('0'), Some(0x8db1));
        assert_eq!(glyph('1'), Some(0x0c00));
        assert_eq!(glyph('A'), Some(0xacb4));
        assert_eq!(glyph('F'), Some(0xa0b4));
        assert_eq!(glyph('-'), Some(FONT[37]));
        assert_eq!(glyph(' '), Some(0));
        assert_eq!(glyph('°'), None);
    }

    #[freefall_test::test]
    fn cells_land_on_their_buffer_bytes() {
        let mut buf = [0u8; LCD_BYTES];
        place(&mut buf, 0, 0x1234);
        place(&mut buf, 3, 0xabcd);
        assert_eq!((buf[4], buf[5]), (0x34, 0x12));
        assert_eq!((buf[10], buf[11]), (0xcd, 0xab));
        assert!(buf[..4].iter().chain(&buf[12..]).all(|&b| b == 0));
    }

    #[freefall_test::test]
    fn frame_has_write_id_address_zero_then_data_msb_first() {
        let mut buf = [0u8; LCD_BYTES];
        buf[0] = 0xff;
        buf[15] = 0x81;
        let f = ht1621_frame(&buf);
        // 101 000000 then 0xff: bits 1010_0000 0111_1111 1...
        assert_eq!(f[0], 0b1010_0000);
        assert_eq!(f[1], 0b0111_1111);
        assert_eq!(f[2] & 0x80, 0x80);
        // Last data byte 0x81 occupies bits 129..=136: byte 16 bit 7 .. byte 17 bit 7.
        assert_eq!(f[16], 0x40);
        assert_eq!(f[17], 0x80);
    }
}
