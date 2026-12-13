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

/// Beta fit of the stock table (doc/electric_710.md): R25 / R_pullup and Beta in K.
const FIT_R25_RATIO: f32 = 10.6;
const FIT_BETA: f32 = 4245.0;

/// Degrees C from the Beta fit, for readings colder than the table's 0 C.
fn beta_fit_c(raw: u16) -> f32 {
    let r = raw as f32 / (4095.0 - raw as f32); // R / R_pullup
    1.0 / (1.0 / 298.15 + libm::logf(r / FIT_R25_RATIO) / FIT_BETA) - 273.15
}

/// Raw reading to degrees C, interpolated between the stock table's whole degrees.
/// Colder than the table's 0 C (fridge-cold meat, a winter morning) down to the
/// open-circuit limit (about -17 C), it follows the Beta fit, shifted to meet the
/// table at 0 C. `None` for an open or shorted sensor, or hotter than 200 C.
pub fn raw_to_c(raw: u16) -> Option<f32> {
    if !(SHORT_CIRCUIT..=OPEN_CIRCUIT).contains(&raw) {
        return None;
    }
    let t = &THERMISTOR_TABLE;
    if raw > t[0] {
        return Some(beta_fit_c(raw) - beta_fit_c(t[0]));
    }
    if raw < t[t.len() - 1] {
        return None; // hotter than 200 C: outside the table
    }
    // First entry at or below the reading; the table descends with temperature.
    let i = t.iter().position(|&v| v <= raw)?;
    if i == 0 || t[i] == raw {
        return Some(i as f32);
    }
    let (hi, lo) = (t[i - 1] as f32, t[i] as f32);
    Some((i - 1) as f32 + (hi - raw as f32) / (hi - lo))
}

/// Meat probes are a different thermistor from the chamber sensor. Default fitted
/// 2026-12-05 from one cook (probes ~160 F against a reference thermometer): about
/// 46x the shared Beta model's 47k divider at 25 C, Beta assumed equal to the
/// chamber's. Provisional; the app recalibrates it (MQTT `set/probe_cal`).
pub const DEFAULT_PROBE_CAL: crate::device_config::ThermistorCalibration =
    crate::device_config::ThermistorCalibration { t0_c: 25.0, r0_ohm: 2_162_000.0, beta: 4245.0 };
/// A plugged-in probe reads up to ~4070 in fridge-cold meat, so the chamber's 4050
/// open-circuit limit is too low; an empty jack reads at the rail (4095).
pub const PROBE_OPEN_CIRCUIT: u16 = 4085;
/// Hotter than any probe can read sensibly.
const PROBE_MAX_C: f32 = 150.0;

/// Whether a raw probe sample is in range (not an empty jack or a short).
pub fn probe_raw_valid(raw: u16) -> bool {
    (SHORT_CIRCUIT..=PROBE_OPEN_CIRCUIT).contains(&raw)
}

/// Meat probe raw reading to degrees C with the probe's calibration (Beta model).
/// `None` for an empty jack, a short, or hotter than 150 C.
pub fn probe_raw_to_c(raw: u16, cal: &crate::device_config::ThermistorCalibration) -> Option<f32> {
    if !probe_raw_valid(raw) {
        return None;
    }
    let c = crate::thermistor::adc_to_degrees_c(raw, crate::thermistor::ThermistorType::Probe, cal);
    (c.is_finite() && c <= PROBE_MAX_C).then_some(c)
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

/// What each icon bit (`ICONS[k]`) shows on the glass. Heat (k = 8, stock icon 9)
/// is confirmed from the stock firmware (`FUN_400dfca4(.., 9)`); TIME, TEMP and
/// MP1-4 were confirmed on the glass (2026-11-28, one place later than glass order
/// suggested). Colon is bit 0 and the circular arrows bit 1 (seen on the glass);
/// phone at 9 unconfirmed.
pub mod icon {
    pub const COLON: usize = 0;
    pub const CYCLE: usize = 1; // circular arrows, top left; unused
    pub const TIME: usize = 2;
    pub const TEMP: usize = 3;
    pub const MP1: usize = 4; // MP2..MP4 follow, 5..7
    pub const HEAT: usize = 8;
    pub const PHONE: usize = 9;
}

/// Lights icon `k` (an [`icon`] index) in the buffer.
pub fn set_icon(buf: &mut [u8; LCD_BYTES], k: usize) {
    if let Some(&(byte, mask)) = ICONS.get(k) {
        buf[byte] |= mask;
    }
}

/// The five levels of a cell, bottom to top, along six columns: bottom bar,
/// lower segment, middle bar, upper segment, top bar.
const RISE_PATHS: [[u16; 5]; 6] = {
    use seg::*;
    [
        [D1, E, G1, F, A1],
        [D1, K, G1, H, A1],
        [D1, L, G1, I, A1],
        [D2, L, G2, I, A2],
        [D2, M, G2, J, A2],
        [D2, C, G2, B, A2],
    ]
};

/// The sixth level: the icon above the left and right half of each cell.
const ICON_ABOVE: [[usize; 2]; 4] = {
    use icon::*;
    [[TIME, TIME], [TEMP, MP1], [MP1 + 1, MP1 + 1], [MP1 + 2, MP1 + 3]]
};

#[derive(Clone, Copy)]
struct Flame {
    cell: u8,
    path: u8,
    /// Level the flame is on, 0..=5 (5 = the icon above).
    step: u8,
    /// Levels it lives for before burning out, 3..=6.
    life: u8,
}

/// Rising fire for the startup animations. Each cell's bottom bar flickers, and
/// flame pieces spawn there and climb one level per frame through all six levels
/// (bottom bar, lower segment, middle bar, upper segment, top bar, icon above),
/// most burning out before the top. Call [`RisingFire::frame`] every ~120 ms.
pub struct RisingFire {
    rng: u32,
    flames: heapless::Vec<Flame, 32>,
}

impl RisingFire {
    pub const fn new(seed: u32) -> Self {
        RisingFire { rng: seed | 1, flames: heapless::Vec::new() }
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

    fn chance(&mut self, percent: u32) -> bool {
        self.next() % 100 < percent
    }

    pub fn frame(&mut self) -> [u8; LCD_BYTES] {
        for cell in 0..4u8 {
            if self.chance(45) {
                let r = self.next() % 100;
                let life = if r < 12 { 6 } else if r < 35 { 5 } else if r < 65 { 4 } else { 3 };
                let path = (self.next() % RISE_PATHS.len() as u32) as u8;
                let _ = self.flames.push(Flame { cell, path, step: 0, life });
            }
        }
        let mut buf = [0u8; LCD_BYTES];
        for cell in 0..4 {
            let mut g = 0;
            if self.chance(70) {
                g |= seg::D1;
            }
            if self.chance(70) {
                g |= seg::D2;
            }
            place(&mut buf, cell, g);
        }
        for f in self.flames.iter_mut() {
            let path = &RISE_PATHS[f.path as usize];
            if (f.step as usize) < path.len() {
                place(&mut buf, f.cell as usize, path[f.step as usize]);
            } else {
                let side = if path[4] == seg::A1 { 0 } else { 1 };
                set_icon(&mut buf, ICON_ABOVE[f.cell as usize][side]);
            }
            f.step += 1;
        }
        self.flames.retain(|f| f.step < f.life);
        buf
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[freefall_test::test]
    fn rising_fire_climbs_from_the_bottom() {
        let mut fire = RisingFire::new(0x710);
        let level_of = |g: u16, lvl: usize| RISE_PATHS.iter().any(|p| g & p[lvl] != 0);
        let mut seen = [0usize; 5];
        let mut icons = 0;
        for _ in 0..400 {
            let f = fire.frame();
            for cell in 0..4 {
                let g = f[4 + 2 * cell] as u16 | (f[5 + 2 * cell] as u16) << 8;
                for (lvl, n) in seen.iter_mut().enumerate() {
                    if level_of(g, lvl) {
                        *n += 1;
                    }
                }
            }
            if ICONS.iter().any(|&(b, m)| f[b] & m != 0) {
                icons += 1;
            }
            // Never the circular-arrows icon.
            let (b, m) = ICONS[icon::CYCLE];
            assert_eq!(f[b] & m, 0);
        }
        // Denser at the bottom than at the top, and it does reach the icon row.
        assert!(seen[0] > seen[2] && seen[2] > seen[4] && seen[4] > 0, "{seen:?}");
        assert!(icons > 0);
    }

    #[freefall_test::test]
    fn segment_map_covers_every_bit_once() {
        use seg::*;
        let all = [A1, A2, B, C, D1, D2, E, F, G1, G2, H, I, J, K, L, M];
        assert_eq!(all.iter().fold(0u32, |a, &s| a + s.count_ones()), 16);
        assert_eq!(all.iter().fold(0, |a, &s| a | s), 0xffff);
        // Together the rising-fire paths cover every segment.
        let covered = RISE_PATHS.iter().flatten().fold(0, |a, &s| a | s);
        assert_eq!(covered, 0xffff);
        // Spot checks against the stock font.
        assert_eq!(glyph('-'), Some(G1 | G2));
        assert_eq!(glyph('1'), Some(B | C));
        assert_eq!(glyph('L'), Some(F | E | D1 | D2));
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
    fn below_freezing_reads_continue_past_the_table() {
        let t0 = THERMISTOR_TABLE[0];
        assert_eq!(raw_to_c(t0), Some(0.0));
        // Just past the table edge: a little below 0 C, not a jump.
        let c = raw_to_c(t0 + 1).unwrap();
        assert!(c < 0.0 && c > -0.5, "{c}");
        // Colder keeps falling all the way to the open-circuit limit.
        let mut last = 0.0;
        for raw in t0 + 1..=OPEN_CIRCUIT {
            let c = raw_to_c(raw).unwrap();
            assert!(c < last, "{raw} -> {c} after {last}");
            last = c;
        }
        assert!(last > -25.0 && last < -10.0, "{last}");
    }

    #[freefall_test::test]
    fn probes_use_their_own_curve() {
        // The 2026-12-05 cook: raw ~3564 (about 93 F on the chamber curve) was ~161 F meat.
        let cal = DEFAULT_PROBE_CAL;
        let c = probe_raw_to_c(3564, &cal).unwrap();
        assert!((c * 1.8 + 32.0 - 161.0).abs() < 3.0, "{c}");
        // Fridge-cold meat reads, an empty jack doesn't.
        let cold = probe_raw_to_c(4068, &cal).unwrap();
        assert!(cold > 0.0 && cold < 6.0, "{cold}");
        assert_eq!(probe_raw_to_c(4095, &cal), None);
        assert_eq!(probe_raw_to_c(0, &cal), None);
        // Hotter reads lower, all the way.
        let mut last = f32::MIN;
        for raw in (1500..=PROBE_OPEN_CIRCUIT).rev() {
            if let Some(c) = probe_raw_to_c(raw, &cal) {
                assert!(c > last, "{raw} -> {c} after {last}");
                last = c;
            }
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
