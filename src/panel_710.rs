//! Masterbuilt 710 front panel: what the keys, knob and LCD do.
//!
//! Pure logic, no hardware: [`Panel`] takes key, knob and device-state events with
//! the time in milliseconds, returns [`Cmd`]s for the rest of the firmware, and
//! renders LCD frames. `ui/electric_710.rs` wires it to the tasks. Compiled for
//! every model so the simulator test suite covers it.
//!
//! The behavior was designed in `masterBuilt/tools/panel_model.html` and is
//! listed in `doc/panel_710_ux.md`.

use crate::electric_710::{LCD_BYTES, RisingFire, glyph, icon, place, set_icon};
use crate::heater::HeaterFault;

/// The five keys: Left = Temp, Right = Timer, Up = Probe, Down = Connect, Center = Power.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Temp,
    Timer,
    Probe,
    Connect,
    Power,
}

/// Key events as `adc.rs` reports them: Down on press, Up on release before 3 s,
/// Hold at 3 s (and then no Up).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    Down,
    Up,
    Hold,
}

/// What the panel asks the rest of the firmware to do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cmd {
    Power(bool),
    /// Chamber setpoint in C; None = off (no heating).
    SetTemp(Option<f32>),
    /// Start a timer of this many ms from now.
    StartTimer(u64),
    ClearTimer,
    SetProbeTemp(u8, Option<f32>),
    Beep(u32),
    /// Alarm beeping on or off.
    Alarm(bool),
    /// Open the Bluetooth setup window.
    OpenPairing,
}

pub type Cmds = heapless::Vec<Cmd, 8>;

/// Everything the panel reads from the device, sampled on each event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Inputs {
    pub power_on: bool,
    pub set_temp_c: Option<f32>,
    /// Timer duration and start, in ms on the panel's clock.
    pub timer: Option<(u64, u64)>,
    pub chamber_c: Option<f32>,
    pub probe_c: [Option<f32>; 4],
    pub probe_set_c: [Option<f32>; 4],
    pub door_open: bool,
    pub fault: Option<HeaterFault>,
    pub relay_on: bool,
    /// MQTT connected.
    pub connected: bool,
    pub fahrenheit: bool,
    /// The setpoint to resume or start the editor at, in C.
    pub last_set_c: f32,
}

impl Inputs {
    pub const fn off() -> Self {
        Inputs {
            power_on: false,
            set_temp_c: None,
            timer: None,
            chamber_c: None,
            probe_c: [None; 4],
            probe_set_c: [None; 4],
            door_open: false,
            fault: None,
            relay_on: false,
            connected: false,
            fahrenheit: true,
            last_set_c: (225.0 - 32.0) / 1.8,
        }
    }
}

// Timings, ms.
const TEMP_SAVE_MS: u64 = 2_000;
const PROBE_SAVE_MS: u64 = 5_000;
const TIMER_SAVE_MS: u64 = 5_000;
const PAGE_RETURN_MS: u64 = 10_000;
const HOLD_STEP_MS: u64 = 1_000;
const PEEK_MS: u64 = 2_000;
const PAIR_WINDOW_MS: u64 = 5 * 60_000;
const PHONE_GRACE_MS: u64 = 5 * 60_000;
/// Reading 5 s, then setpoint/target 2 s.
const ALTERNATE_MS: u64 = 7_000;
const ALTERNATE_SHOW_MS: u64 = 5_000;
const FIRE_FRAME_MS: u64 = 120;
/// Startup animation: fire 0-5 s, " 710" 5-7 s, fire 7-10 s.
const ANIM_710_AT: u64 = 5_000;
const ANIM_FIRE2_AT: u64 = 7_000;
const ANIM_END: u64 = 10_000;
/// Probe alarm re-arms this far under the target (5 F).
const REARM_C: f32 = 5.0 / 1.8;
const MAX_TIMER_MIN: u16 = 99 * 60 + 59;
/// How long `on_inputs` ignores stale `power_on` while waiting for `device_state`
/// to process a panel-initiated power change.
const POWER_SYNC_MS: u64 = 1_000;
const POWER_ON_BEEP_MS: u32 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Chamber,
    Probe(u8),
    Timer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Idle,
    /// Chamber setpoint in display units; None = OFF.
    EditTemp(Option<u16>),
    /// Probe target in display units; None = OFF.
    EditProbe(u8, Option<u16>),
    /// Timer minutes; 0 = OFF.
    EditTimer(u16),
}

#[derive(Clone, Copy)]
struct Pressed {
    key: Key,
    at: u64,
    /// Pressed to skip an animation: the rest of this press does nothing.
    swallowed: bool,
}

#[derive(Clone, Copy)]
struct Message {
    text: [char; 4],
    until: u64,
}

pub struct Panel {
    on: bool,
    mode: Mode,
    page: Page,
    page_since: u64,
    edit_since: u64,
    inp: Inputs,
    pressed: Option<Pressed>,
    message: Option<Message>,
    /// Startup animation start (plug-in boot or power-on).
    anim: Option<u64>,
    fire: RisingFire,
    fire_frame: [u8; LCD_BYTES],
    fire_next: u64,
    timer_alarm: bool,
    probe_alarm: [bool; 4],
    /// Start of the timer whose alarm was silenced.
    timer_ack: Option<u64>,
    probe_ack: [bool; 4],
    alarm_sounding: bool,
    pair_until: u64,
    disconnected_since: Option<u64>,
    /// Panel-initiated power change waiting for `device_state` to catch up.
    pending_power: Option<(bool, u64)>,
}

// ---------------------------------------------------------------------------
// Units and ranges

fn to_unit(c: f32, f: bool) -> f32 {
    if f { c * 1.8 + 32.0 } else { c }
}

fn from_unit(v: u16, f: bool) -> f32 {
    if f { (v as f32 - 32.0) / 1.8 } else { v as f32 }
}

fn round_unit(c: f32, f: bool) -> i32 {
    libm::roundf(to_unit(c, f)) as i32
}

/// Chamber setpoint range: what the heater obeys (100-275 F).
fn temp_range(f: bool) -> (u16, u16) {
    if f { (100, 275) } else { (38, 135) }
}

/// Probe target range (100-210 F).
fn probe_range(f: bool) -> (u16, u16) {
    if f { (100, 210) } else { (38, 99) }
}

fn clamp_to(v: i32, (lo, hi): (u16, u16)) -> u16 {
    v.clamp(lo as i32, hi as i32) as u16
}

/// One knob detent on a temperature: 1 / 5 / 10 degree steps by turning speed,
/// the bigger steps snapped to their multiples, and OFF (None) below the minimum.
fn step_temp(v: Option<u16>, up: bool, interval_ms: u32, range: (u16, u16)) -> Option<u16> {
    let Some(v) = v else {
        return if up { Some(range.0) } else { None };
    };
    if !up && v <= range.0 {
        return None;
    }
    let step = if interval_ms >= 150 { 1 } else if interval_ms >= 55 { 5 } else { 10 };
    let v = v as i32;
    let next = if up { v / step * step + step } else { (v + step - 1) / step * step - step };
    Some(clamp_to(next, range))
}

/// One knob detent on the timer: 1 / 5 / 15 minute steps, 0 = OFF.
fn step_timer(min: u16, up: bool, interval_ms: u32) -> u16 {
    let step = if interval_ms >= 150 { 1 } else if interval_ms >= 55 { 5 } else { 15 };
    let v = min as i32;
    let next = if up { v / step * step + step } else { (v + step - 1) / step * step - step };
    next.clamp(0, MAX_TIMER_MIN as i32) as u16
}

// ---------------------------------------------------------------------------
// Text

fn word(s: &str) -> [char; 4] {
    let mut out = [' '; 4];
    for (o, c) in out.iter_mut().zip(s.chars()) {
        *o = c;
    }
    out
}

/// Right-aligned number; negative numbers get a '-'.
fn number(n: i32) -> [char; 4] {
    let mut out = [' '; 4];
    let neg = n < 0;
    let mut v = n.unsigned_abs().min(if neg { 999 } else { 9999 });
    let mut i = 4;
    loop {
        i -= 1;
        out[i] = char::from(b'0' + (v % 10) as u8);
        v /= 10;
        if v == 0 || i == 0 {
            break;
        }
    }
    if neg && i > 0 {
        out[i - 1] = '-';
    }
    out
}

/// H:MM with the hours unpadded (the colon is an icon between cells 1 and 2).
fn hours_minutes(min: u32) -> [char; 4] {
    let (h, m) = ((min / 60).min(99), min % 60);
    let d = |x: u32| char::from(b'0' + x as u8);
    [if h >= 10 { d(h / 10) } else { ' ' }, d(h % 10), d(m / 10), d(m % 10)]
}

fn draw(buf: &mut [u8; LCD_BYTES], text: [char; 4]) {
    for (cell, ch) in text.iter().enumerate() {
        place(buf, cell, glyph(*ch).unwrap_or(0));
    }
}

const OFF: &str = " OFF";
const FAULT_WORDS: [(HeaterFault, &[&str]); 3] = [
    (HeaterFault::OverTemp, &["OVER", "TEMP"]),
    (HeaterFault::SensorLost, &["OVEN", "SENS", "ERR "]),
    (HeaterFault::NoTempRise, &[" NO ", "HEAT"]),
];

// ---------------------------------------------------------------------------

impl Panel {
    /// A freshly booted panel: plays the startup animation, then sits dark (off).
    pub fn new(now: u64) -> Self {
        Panel {
            on: false,
            mode: Mode::Idle,
            page: Page::Chamber,
            page_since: now,
            edit_since: now,
            inp: Inputs::off(),
            pressed: None,
            message: None,
            anim: Some(now),
            fire: RisingFire::new(0x0710_f1e),
            fire_frame: [0; LCD_BYTES],
            fire_next: 0,
            timer_alarm: false,
            probe_alarm: [false; 4],
            timer_ack: None,
            probe_ack: [false; 4],
            alarm_sounding: false,
            pair_until: 0,
            disconnected_since: None,
            pending_power: None,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn page(&self) -> Page {
        self.page
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    pub fn alarm_active(&self) -> bool {
        self.timer_alarm || self.probe_alarm.iter().any(|&a| a)
    }

    fn f(&self) -> bool {
        self.inp.fahrenheit
    }

    fn show(&mut self, text: [char; 4], ms: u64, now: u64) {
        self.message = Some(Message { text, until: now + ms });
    }

    fn go_page(&mut self, page: Page, now: u64) {
        self.page = page;
        self.page_since = now;
    }

    /// Ends an animation if one is playing; true if it did.
    fn skip_animation(&mut self) -> bool {
        self.anim.take().is_some()
    }

    fn start_animation(&mut self, now: u64) {
        self.anim = Some(now);
        self.fire = RisingFire::new(0x0710_f1e ^ now as u32);
        self.fire_next = 0;
    }

    fn turn_off(&mut self, cmds: &mut Cmds) {
        self.on = false;
        self.anim = None;
        self.mode = Mode::Idle;
        self.page = Page::Chamber;
        self.message = None;
        self.timer_alarm = false;
        self.probe_alarm = [false; 4];
        self.timer_ack = None;
        self.probe_ack = [false; 4];
        if self.alarm_sounding {
            self.alarm_sounding = false;
            let _ = cmds.push(Cmd::Alarm(false));
        }
    }

    fn silence(&mut self, cmds: &mut Cmds) {
        if self.timer_alarm {
            self.timer_ack = self.inp.timer.map(|(_, start)| start);
        }
        for (ack, alarm) in self.probe_ack.iter_mut().zip(self.probe_alarm) {
            *ack |= alarm;
        }
        self.timer_alarm = false;
        self.probe_alarm = [false; 4];
        self.alarm_sounding = false;
        let _ = cmds.push(Cmd::Alarm(false));
    }

    /// Saves the value being edited and returns to idle.
    fn save_edit(&mut self, now: u64, cmds: &mut Cmds) {
        let f = self.f();
        match self.mode {
            Mode::Idle => return,
            Mode::EditTemp(v) => {
                let _ = cmds.push(Cmd::SetTemp(v.map(|v| from_unit(v, f))));
                self.go_page(Page::Chamber, now);
            }
            Mode::EditProbe(p, v) => {
                let _ = cmds.push(Cmd::SetProbeTemp(p, v.map(|v| from_unit(v, f))));
                self.go_page(Page::Probe(p), now);
            }
            Mode::EditTimer(min) => {
                if min > 0 {
                    let _ = cmds.push(Cmd::StartTimer(min as u64 * 60_000));
                    self.go_page(Page::Timer, now);
                } else {
                    if self.inp.timer.is_some() {
                        let _ = cmds.push(Cmd::ClearTimer);
                    }
                    self.go_page(Page::Chamber, now);
                }
            }
        }
        self.mode = Mode::Idle;
    }

    /// A short press released within the first second shows HOLD for the rest of
    /// it; letting go later (the hold sequence had moved on) just cancels.
    fn hold_hint(&mut self, held_ms: u64, now: u64) {
        if held_ms < HOLD_STEP_MS {
            self.show(word("HOLD"), HOLD_STEP_MS - held_ms, now);
        }
    }

    pub fn on_key(&mut self, key: Key, event: KeyEvent, now: u64) -> Cmds {
        let mut cmds = Cmds::new();
        match event {
            KeyEvent::Down => {
                let swallowed = self.skip_animation();
                self.pressed = Some(Pressed { key, at: now, swallowed });
                if !swallowed && self.on {
                    self.page_since = now;
                }
            }
            KeyEvent::Hold => {
                let p = self.pressed.take();
                if p.is_some_and(|p| p.swallowed || p.key != key) || !self.on {
                    return cmds;
                }
                match key {
                    Key::Power => {
                        let _ = cmds.push(Cmd::Power(false));
                        self.pending_power = Some((false, now));
                        self.turn_off(&mut cmds);
                    }
                    Key::Connect => {
                        self.pair_until = now + PAIR_WINDOW_MS;
                        self.show(word("PAIR"), 1_500, now);
                        let _ = cmds.push(Cmd::OpenPairing);
                    }
                    _ => {}
                }
            }
            KeyEvent::Up => {
                let p = self.pressed.take();
                if p.is_some_and(|p| p.swallowed) {
                    return cmds;
                }
                let held_ms = p.filter(|p| p.key == key).map_or(0, |p| now.saturating_sub(p.at));
                self.key_up(key, held_ms, now, &mut cmds);
            }
        }
        cmds
    }

    fn key_up(&mut self, key: Key, held_ms: u64, now: u64, cmds: &mut Cmds) {
        if !self.on {
            if key == Key::Power {
                let _ = cmds.push(Cmd::Power(true));
                self.pending_power = Some((true, now));
                self.power_on(now, cmds);
            }
            return;
        }
        if self.alarm_active() && key != Key::Power {
            self.silence(cmds);
            if self.mode != Mode::Idle {
                self.edit_since = now;
            }
            return;
        }
        // In an editor, any key saves first. The editor's own key (and Power)
        // stop there; another page key then does its usual job.
        if self.mode != Mode::Idle {
            let own = matches!(
                (key, self.mode),
                (Key::Power, _)
                    | (Key::Temp, Mode::EditTemp(_))
                    | (Key::Probe, Mode::EditProbe(..))
                    | (Key::Timer, Mode::EditTimer(_))
            );
            self.save_edit(now, cmds);
            if own {
                return;
            }
        }
        let f = self.f();
        match key {
            Key::Power | Key::Connect => self.hold_hint(held_ms, now),
            Key::Temp => {
                if self.page != Page::Chamber {
                    self.go_page(Page::Chamber, now);
                } else if let Some(c) = self.inp.set_temp_c {
                    self.show(number(round_unit(c, f)), PEEK_MS, now);
                } else {
                    // No setpoint: resume the last one.
                    let c = self.inp.last_set_c;
                    let _ = cmds.push(Cmd::SetTemp(Some(c)));
                    self.show(number(round_unit(c, f)), PEEK_MS, now);
                }
            }
            Key::Timer => self.go_page(Page::Timer, now),
            Key::Probe => {
                let next = match self.page {
                    Page::Probe(p) => (p + 1) % 4,
                    _ => self.inp.probe_c.iter().position(Option::is_some).unwrap_or(0) as u8,
                };
                self.go_page(Page::Probe(next), now);
            }
        }
    }

    fn power_on(&mut self, now: u64, cmds: &mut Cmds) {
        self.on = true;
        self.mode = Mode::Idle;
        self.go_page(Page::Chamber, now);
        self.message = None;
        self.start_animation(now);
        let _ = cmds.push(Cmd::Beep(POWER_ON_BEEP_MS));
    }

    pub fn on_knob(&mut self, up: bool, interval_ms: u32, now: u64) -> Cmds {
        let mut cmds = Cmds::new();
        if self.skip_animation() || !self.on {
            return cmds;
        }
        if self.alarm_active() {
            self.silence(&mut cmds);
            if self.mode != Mode::Idle {
                self.edit_since = now;
            }
            return cmds;
        }
        let f = self.f();
        self.edit_since = now;
        self.page_since = now;
        self.message = None;
        self.mode = match self.mode {
            // The first detent opens the editor at the current value.
            Mode::Idle => match self.page {
                Page::Chamber => {
                    let c = self.inp.set_temp_c.unwrap_or(self.inp.last_set_c);
                    Mode::EditTemp(Some(clamp_to(round_unit(c, f), temp_range(f))))
                }
                Page::Probe(p) => match self.inp.probe_c[p as usize] {
                    Some(reading) => {
                        let c = self.inp.probe_set_c[p as usize].unwrap_or(reading);
                        Mode::EditProbe(p, Some(clamp_to(round_unit(c, f), probe_range(f))))
                    }
                    None => Mode::Idle, // unplugged: nothing to set
                },
                Page::Timer => {
                    let left = self.timer_left_ms(now).unwrap_or(0);
                    Mode::EditTimer(left.div_ceil(60_000).min(MAX_TIMER_MIN as u64) as u16)
                }
            },
            Mode::EditTemp(v) => Mode::EditTemp(step_temp(v, up, interval_ms, temp_range(f))),
            Mode::EditProbe(p, v) => Mode::EditProbe(p, step_temp(v, up, interval_ms, probe_range(f))),
            Mode::EditTimer(m) => Mode::EditTimer(step_timer(m, up, interval_ms)),
        };
        cmds
    }

    fn timer_left_ms(&self, now: u64) -> Option<u64> {
        self.inp.timer.map(|(dur, start)| dur.saturating_sub(now.saturating_sub(start)))
    }

    /// New device state. Picks up power changes made elsewhere (the app).
    pub fn on_inputs(&mut self, inp: Inputs, now: u64) -> Cmds {
        let mut cmds = Cmds::new();
        let was = self.inp;
        self.inp = inp;
        if inp.connected {
            self.disconnected_since = None;
        } else if self.disconnected_since.is_none() {
            self.disconnected_since = Some(now);
        }
        if let Some((target, since)) = self.pending_power
            && (inp.power_on == target || now.saturating_sub(since) >= POWER_SYNC_MS)
        {
            self.pending_power = None;
        }
        if self.pending_power.is_none() {
            if inp.power_on && !self.on {
                self.power_on(now, &mut cmds);
            } else if !inp.power_on && self.on {
                self.turn_off(&mut cmds);
            }
        }
        if self.on && inp.door_open != was.door_open && !self.alarm_sounding {
            let _ = cmds.push(Cmd::Beep(50));
        }
        if let Mode::EditProbe(p, _) = self.mode
            && inp.probe_c[p as usize].is_none()
        {
            self.mode = Mode::Idle;
            self.go_page(Page::Chamber, now);
        }
        cmds
    }

    /// Time passing: editor auto-save, page return, alarms. Call every ~50 ms.
    pub fn tick(&mut self, now: u64) -> Cmds {
        let mut cmds = Cmds::new();
        if self.anim.is_some_and(|start| now.saturating_sub(start) >= ANIM_END) {
            self.anim = None;
        }
        if self.message.is_some_and(|m| now >= m.until) {
            self.message = None;
        }
        if !self.on {
            return cmds;
        }
        let since_edit = now.saturating_sub(self.edit_since);
        let save_after = match self.mode {
            Mode::Idle => None,
            Mode::EditTemp(_) => Some(TEMP_SAVE_MS),
            Mode::EditProbe(..) => Some(PROBE_SAVE_MS),
            Mode::EditTimer(_) => Some(TIMER_SAVE_MS),
        };
        if save_after.is_some_and(|ms| since_edit >= ms) {
            self.save_edit(now, &mut cmds);
        }
        if self.mode == Mode::Idle && now.saturating_sub(self.page_since) >= PAGE_RETURN_MS {
            let sticky = match self.page {
                Page::Chamber => true,
                Page::Probe(p) => self.inp.probe_set_c[p as usize].is_some(),
                Page::Timer => self.inp.timer.is_some(),
            };
            if !sticky {
                self.go_page(Page::Chamber, now);
            } else {
                self.page_since = now;
            }
        }
        self.check_alarms(now, &mut cmds);
        cmds
    }

    fn check_alarms(&mut self, now: u64, cmds: &mut Cmds) {
        let was = self.alarm_active();
        for i in (0..4).rev() {
            let (set, cur) = (self.inp.probe_set_c[i], self.inp.probe_c[i]);
            if self.probe_ack[i] && !matches!((set, cur), (Some(s), Some(c)) if c >= s - REARM_C) {
                self.probe_ack[i] = false;
            }
            self.probe_alarm[i] = matches!((set, cur), (Some(s), Some(c)) if c >= s) && !self.probe_ack[i];
            if self.probe_alarm[i] && self.mode == Mode::Idle {
                self.page = Page::Probe(i as u8);
            }
        }
        let start = self.inp.timer.map(|(_, s)| s);
        if self.timer_ack.is_some() && self.timer_ack != start {
            self.timer_ack = None;
        }
        self.timer_alarm = self.timer_left_ms(now) == Some(0) && self.timer_ack.is_none();
        if self.timer_alarm && self.mode == Mode::Idle {
            self.page = Page::Timer;
        }
        let active = self.alarm_active();
        if active && !was && !self.alarm_sounding {
            self.alarm_sounding = true;
            let _ = cmds.push(Cmd::Alarm(true));
        } else if !active && self.alarm_sounding {
            self.alarm_sounding = false;
            let _ = cmds.push(Cmd::Alarm(false));
        }
    }

    /// The LCD contents and whether the backlight is on.
    pub fn frame(&mut self, now: u64) -> ([u8; LCD_BYTES], bool) {
        let mut buf = [0u8; LCD_BYTES];
        let blink = (now / 500) % 2 == 0;
        let blink_fast = (now / 125) % 2 == 0;

        if self.anim.is_some_and(|start| now.saturating_sub(start) >= ANIM_END) {
            self.anim = None;
        }
        if let Some(start) = self.anim {
            let t = now.saturating_sub(start);
            if (ANIM_710_AT..ANIM_FIRE2_AT).contains(&t) {
                draw(&mut buf, word(" 710"));
            } else {
                if now >= self.fire_next {
                    self.fire_frame = self.fire.frame();
                    self.fire_next = now + FIRE_FRAME_MS;
                }
                buf = self.fire_frame;
            }
            return (buf, true);
        }
        if !self.on {
            return (buf, false);
        }

        let f = self.f();
        let alternate = now % ALTERNATE_MS >= ALTERNATE_SHOW_MS;
        let mut icons: heapless::Vec<(usize, bool), 4> = heapless::Vec::new(); // (icon, lit)
        let held_words = self.pressed.filter(|p| !p.swallowed).and_then(|p| match p.key {
            Key::Power => Some(["HOLD", " FOR", " OFF"]),
            Key::Connect => Some(["HOLD", " TO ", "PAIR"]),
            _ => None,
        });

        let text: [char; 4] = if let (Some(words), Some(p)) = (held_words, self.pressed) {
            let i = (now.saturating_sub(p.at) / HOLD_STEP_MS).min(2) as usize;
            word(words[i])
        } else if let Some(fault) = self.inp.fault {
            let words = FAULT_WORDS.iter().find(|(f, _)| *f == fault).map_or(&["ERR "][..], |(_, w)| *w);
            if blink { word(words[(now / 1000) as usize % words.len()]) } else { [' '; 4] }
        } else if let Some(m) = self.message {
            m.text
        } else if self.inp.door_open && self.mode == Mode::Idle {
            word("DOOR")
        } else {
            match self.mode {
                Mode::Idle => match self.page {
                    Page::Chamber => match self.inp.chamber_c {
                        None => {
                            let _ = icons.push((icon::TEMP, true));
                            if blink { word("ERR0") } else { [' '; 4] }
                        }
                        Some(_) if alternate => {
                            let _ = icons.push((icon::TEMP, blink));
                            match self.inp.set_temp_c {
                                Some(s) => number(round_unit(s, f)),
                                None => word(OFF),
                            }
                        }
                        Some(c) => {
                            let _ = icons.push((icon::TEMP, true));
                            number(libm::truncf(to_unit(c, f)) as i32)
                        }
                    },
                    Page::Probe(p) => {
                        let mp = icon::MP1 + p as usize;
                        let alarm = self.probe_alarm[p as usize];
                        match (self.inp.probe_c[p as usize], self.inp.probe_set_c[p as usize]) {
                            (None, _) => {
                                let _ = icons.push((mp, true));
                                word(" -- ")
                            }
                            (Some(_), Some(t)) if alternate && !alarm => {
                                let _ = icons.push((mp, blink));
                                number(round_unit(t, f))
                            }
                            (Some(c), _) => {
                                let _ = icons.push((mp, if alarm { blink_fast } else { true }));
                                number(libm::truncf(to_unit(c, f)) as i32)
                            }
                        }
                    }
                    Page::Timer => {
                        let lit = if self.timer_alarm { blink_fast } else { true };
                        let _ = icons.push((icon::TIME, lit));
                        match self.timer_left_ms(now) {
                            Some(left) => {
                                let _ = icons.push((icon::COLON, true));
                                hours_minutes(left.div_ceil(60_000) as u32)
                            }
                            None => word(OFF),
                        }
                    }
                },
                Mode::EditTemp(v) => {
                    let _ = icons.push((icon::TEMP, blink));
                    v.map_or(word(OFF), |v| number(v as i32))
                }
                Mode::EditProbe(p, v) => {
                    let _ = icons.push((icon::MP1 + p as usize, blink));
                    v.map_or(word(OFF), |v| number(v as i32))
                }
                Mode::EditTimer(min) => {
                    let _ = icons.push((icon::TIME, blink));
                    if min == 0 {
                        word(OFF)
                    } else {
                        let _ = icons.push((icon::COLON, blink));
                        hours_minutes(min as u32)
                    }
                }
            }
        };
        draw(&mut buf, text);
        for (k, lit) in icons {
            if lit {
                set_icon(&mut buf, k);
            }
        }
        if self.inp.relay_on {
            set_icon(&mut buf, icon::HEAT);
        }
        let phone = if now < self.pair_until {
            blink_fast
        } else {
            self.disconnected_since.is_none_or(|since| now.saturating_sub(since) < PHONE_GRACE_MS) || blink
        };
        if phone {
            set_icon(&mut buf, icon::PHONE);
        }
        (buf, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::electric_710::ICONS;

    const F225: f32 = (225.0 - 32.0) / 1.8;

    fn cooking() -> Inputs {
        Inputs { power_on: true, set_temp_c: Some(F225), chamber_c: Some(20.9), connected: true, ..Inputs::off() }
    }

    /// A panel past its boot animation, powered on and through the power-on animation.
    fn on_panel() -> (Panel, u64) {
        let mut p = Panel::new(0);
        p.tick(ANIM_END);
        p.on_inputs(cooking(), ANIM_END);
        let now = 2 * ANIM_END + 1;
        p.tick(now);
        (p, now)
    }

    fn text_of(buf: &[u8; LCD_BYTES]) -> [char; 4] {
        let mut out = ['?'; 4];
        for (cell, o) in out.iter_mut().enumerate() {
            let g = buf[4 + 2 * cell] as u16 | (buf[5 + 2 * cell] as u16) << 8;
            for c in " 0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-".chars() {
                if glyph(c) == Some(g) {
                    *o = c;
                    break;
                }
            }
        }
        out
    }

    /// The font draws 'O' like '0' and 'S' like '5'; compare text read that way.
    fn norm(a: [char; 4]) -> [char; 4] {
        a.map(|c| match c {
            'O' => '0',
            'S' => '5',
            c => c,
        })
    }

    fn icon_on(buf: &[u8; LCD_BYTES], k: usize) -> bool {
        let (b, m) = ICONS[k];
        buf[b] & m != 0
    }

    /// The frame shown in the "reading" part of the 7 s cycle.
    fn reading_frame(p: &mut Panel, now: u64) -> [u8; LCD_BYTES] {
        let t = now - now % ALTERNATE_MS + 1_000;
        p.frame(t).0
    }

    fn press(p: &mut Panel, key: Key, now: u64) -> Cmds {
        p.on_key(key, KeyEvent::Down, now);
        p.on_key(key, KeyEvent::Up, now + 100)
    }

    #[freefall_test::test]
    fn boots_into_the_animation_then_dark() {
        let mut p = Panel::new(0);
        let (buf, lit) = p.frame(100);
        assert!(lit && buf.iter().any(|&b| b != 0));
        assert_eq!(text_of(&p.frame(6_000).0), norm([' ', '7', '1', '0']));
        p.tick(ANIM_END);
        let (buf, lit) = p.frame(ANIM_END + 1);
        assert!(!lit && buf.iter().all(|&b| b == 0), "off should be dark");
    }

    #[freefall_test::test]
    fn any_key_skips_the_animation_without_acting() {
        let mut p = Panel::new(0);
        let cmds = press(&mut p, Key::Power, 1_000);
        assert!(cmds.is_empty(), "the skipping press powered on: {cmds:?}");
        assert!(!p.frame(1_200).1);
        // The next press acts.
        assert_eq!(press(&mut p, Key::Power, 2_000).as_slice(), &[Cmd::Power(true), Cmd::Beep(POWER_ON_BEEP_MS)]);
        // And the power-on animation is skippable by the knob too.
        assert!(p.on_knob(true, 500, 2_500).is_empty());
        assert_eq!(p.mode(), Mode::Idle);
    }

    #[freefall_test::test]
    fn one_press_powers_on_and_plays_the_animation() {
        let mut p = Panel::new(0);
        p.tick(ANIM_END);
        let cmds = press(&mut p, Key::Power, 20_000);
        assert_eq!(cmds.as_slice(), &[Cmd::Power(true), Cmd::Beep(POWER_ON_BEEP_MS)]);
        assert!(p.is_on());
        assert_eq!(text_of(&p.frame(20_100 + 5_500).0), norm([' ', '7', '1', '0']));
    }

    #[freefall_test::test]
    fn chamber_page_alternates_reading_and_setpoint_or_off() {
        let (mut p, now) = on_panel();
        let base = now - now % ALTERNATE_MS + ALTERNATE_MS;
        assert_eq!(text_of(&p.frame(base + 1_000).0), norm([' ', ' ', '6', '9']));
        let b = p.frame(base + 5_100).0;
        assert_eq!(text_of(&b), norm([' ', '2', '2', '5']));
        p.on_inputs(Inputs { set_temp_c: None, ..cooking() }, base);
        assert_eq!(text_of(&p.frame(base + 5_100).0), norm([' ', 'O', 'F', 'F']));
    }

    #[freefall_test::test]
    fn knob_sets_the_temperature_and_saves_after_two_seconds() {
        let (mut p, now) = on_panel();
        p.on_knob(true, 500, now); // opens at 225
        assert_eq!(p.mode(), Mode::EditTemp(Some(225)));
        p.on_knob(true, 500, now + 300);
        p.on_knob(true, 100, now + 400); // medium: snaps to 230
        assert_eq!(p.mode(), Mode::EditTemp(Some(230)));
        assert!(p.tick(now + 2_300).is_empty(), "saved too early");
        let cmds = p.tick(now + 2_400);
        let Some(Cmd::SetTemp(Some(c))) = cmds.first().copied() else { panic!("{cmds:?}") };
        assert!((to_unit(c, true) - 230.0).abs() < 0.01);
        assert_eq!(p.mode(), Mode::Idle);
    }

    #[freefall_test::test]
    fn knob_steps_are_one_five_and_ten_snapped() {
        let r = temp_range(true);
        assert_eq!(step_temp(Some(227), true, 400, r), Some(228));
        assert_eq!(step_temp(Some(227), true, 100, r), Some(230));
        assert_eq!(step_temp(Some(230), true, 100, r), Some(235));
        assert_eq!(step_temp(Some(227), false, 20, r), Some(220));
        assert_eq!(step_temp(Some(220), false, 20, r), Some(210));
        assert_eq!(step_temp(Some(272), true, 20, r), Some(275));
    }

    #[freefall_test::test]
    fn below_the_minimum_is_off() {
        let r = temp_range(true);
        assert_eq!(step_temp(Some(100), false, 400, r), None);
        assert_eq!(step_temp(None, false, 400, r), None);
        assert_eq!(step_temp(None, true, 400, r), Some(100));
        let (mut p, now) = on_panel();
        p.inp.set_temp_c = Some(from_unit(100, true));
        p.on_knob(false, 500, now);
        p.on_knob(false, 500, now + 300);
        assert_eq!(p.mode(), Mode::EditTemp(None));
        assert_eq!(text_of(&p.frame(now + 400).0), norm([' ', 'O', 'F', 'F']));
        let cmds = p.tick(now + 2_400);
        assert_eq!(cmds.as_slice(), &[Cmd::SetTemp(None)]);
    }

    #[freefall_test::test]
    fn temp_key_resumes_the_last_setpoint_when_off() {
        let (mut p, now) = on_panel();
        p.on_inputs(Inputs { set_temp_c: None, last_set_c: from_unit(250, true), ..cooking() }, now);
        let cmds = press(&mut p, Key::Temp, now);
        let Some(Cmd::SetTemp(Some(c))) = cmds.first().copied() else { panic!("{cmds:?}") };
        assert_eq!(round_unit(c, true), 250);
        assert_eq!(text_of(&p.frame(now + 200).0), norm([' ', '2', '5', '0']));
    }

    #[freefall_test::test]
    fn probe_key_cycles_from_the_first_plugged_probe() {
        let (mut p, now) = on_panel();
        let mut inp = cooking();
        inp.probe_c[2] = Some(60.0);
        p.on_inputs(inp, now);
        press(&mut p, Key::Probe, now);
        assert_eq!(p.page(), Page::Probe(2));
        let b = reading_frame(&mut p, now);
        assert_eq!(text_of(&b), norm([' ', '1', '4', '0']));
        assert!(icon_on(&b, icon::MP1 + 2));
        press(&mut p, Key::Probe, now + 500);
        assert_eq!(p.page(), Page::Probe(3));
        assert_eq!(text_of(&reading_frame(&mut p, now + 600)), norm([' ', '-', '-', ' ']));
        press(&mut p, Key::Probe, now + 1_000);
        assert_eq!(p.page(), Page::Probe(0));
        press(&mut p, Key::Temp, now + 1_500);
        assert_eq!(p.page(), Page::Chamber);
    }

    #[freefall_test::test]
    fn knob_on_a_probe_page_edits_its_target_and_probe_saves_in_place() {
        let (mut p, now) = on_panel();
        let mut inp = cooking();
        inp.probe_c[0] = Some(50.0); // 122 F
        p.on_inputs(inp, now);
        press(&mut p, Key::Probe, now);
        p.on_knob(true, 500, now + 200);
        assert_eq!(p.mode(), Mode::EditProbe(0, Some(122)));
        for k in 0..8 {
            p.on_knob(true, 500, now + 400 + k * 300);
        }
        let cmds = press(&mut p, Key::Probe, now + 3_000);
        let Some(Cmd::SetProbeTemp(0, Some(c))) = cmds.first().copied() else { panic!("{cmds:?}") };
        assert_eq!(round_unit(c, true), 130);
        assert_eq!(p.page(), Page::Probe(0), "Probe saved and moved on");
    }

    #[freefall_test::test]
    fn probe_target_editor_saves_after_five_seconds() {
        let (mut p, now) = on_panel();
        let mut inp = cooking();
        inp.probe_c[1] = Some(40.0);
        p.on_inputs(inp, now);
        press(&mut p, Key::Probe, now);
        p.on_knob(true, 500, now + 200);
        assert!(p.tick(now + 5_100).is_empty());
        assert!(matches!(p.tick(now + 5_300).first(), Some(Cmd::SetProbeTemp(1, Some(_)))));
    }

    #[freefall_test::test]
    fn probe_page_with_a_target_is_sticky_and_alternates() {
        let (mut p, now) = on_panel();
        let mut inp = cooking();
        inp.probe_c[0] = Some(50.0);
        inp.probe_set_c[0] = Some(from_unit(165, true));
        p.on_inputs(inp, now);
        press(&mut p, Key::Probe, now);
        p.tick(now + 30_000);
        assert_eq!(p.page(), Page::Probe(0), "probe page with a target timed out");
        let base = now - now % ALTERNATE_MS + ALTERNATE_MS;
        assert_eq!(text_of(&p.frame(base + 5_100).0), norm([' ', '1', '6', '5']));
        // Without a target it goes back to the chamber after 10 s.
        inp.probe_set_c[0] = None;
        p.on_inputs(inp, now + 30_000);
        p.tick(now + 41_000);
        assert_eq!(p.page(), Page::Chamber);
    }

    #[freefall_test::test]
    fn timer_page_editor_and_off() {
        let (mut p, now) = on_panel();
        press(&mut p, Key::Timer, now);
        assert_eq!(p.page(), Page::Timer);
        assert_eq!(text_of(&p.frame(now + 200).0), norm([' ', 'O', 'F', 'F']));
        p.on_knob(true, 500, now + 300); // opens at OFF (0)
        assert_eq!(p.mode(), Mode::EditTimer(0));
        p.on_knob(true, 20, now + 320); // fast: 15 min
        p.on_knob(true, 20, now + 340); // 30 min
        assert_eq!(p.mode(), Mode::EditTimer(30));
        let b = p.frame(now + 400).0;
        assert_eq!(text_of(&b), norm([' ', '0', '3', '0']));
        let cmds = p.tick(now + 5_400);
        assert_eq!(cmds.as_slice(), &[Cmd::StartTimer(30 * 60_000)]);
        assert_eq!(p.page(), Page::Timer);
    }

    #[freefall_test::test]
    fn timer_alarm_silenced_by_any_key_but_power_and_kept() {
        let (mut p, now) = on_panel();
        p.on_inputs(Inputs { timer: Some((60_000, now)), ..cooking() }, now);
        assert!(p.tick(now + 30_000).is_empty());
        assert_eq!(p.tick(now + 60_000).as_slice(), &[Cmd::Alarm(true)]);
        assert_eq!(p.page(), Page::Timer);
        // Power doesn't silence or clear it.
        assert!(press(&mut p, Key::Power, now + 61_000).is_empty());
        assert!(p.alarm_active());
        // Any other key silences, and the timer isn't cleared.
        let cmds = press(&mut p, Key::Connect, now + 62_000);
        assert_eq!(cmds.as_slice(), &[Cmd::Alarm(false)]);
        assert!(p.tick(now + 63_000).is_empty(), "alarm came back");
        assert_eq!(text_of(&p.frame(now + 63_100).0), norm([' ', '0', '0', '0']));
    }

    #[freefall_test::test]
    fn knob_silences_a_probe_alarm_which_rearms_below_target() {
        let (mut p, now) = on_panel();
        let mut inp = cooking();
        inp.probe_c[0] = Some(74.0);
        inp.probe_set_c[0] = Some(74.0);
        p.on_inputs(inp, now);
        assert_eq!(p.tick(now).as_slice(), &[Cmd::Alarm(true)]);
        assert_eq!(p.on_knob(true, 500, now + 100).as_slice(), &[Cmd::Alarm(false)]);
        assert_eq!(p.mode(), Mode::Idle, "the silencing detent opened an editor");
        assert!(p.tick(now + 200).is_empty());
        inp.probe_c[0] = Some(70.0); // more than 5 F under
        p.on_inputs(inp, now + 300);
        p.tick(now + 300);
        inp.probe_c[0] = Some(74.5);
        p.on_inputs(inp, now + 400);
        assert_eq!(p.tick(now + 400).as_slice(), &[Cmd::Alarm(true)]);
    }

    #[freefall_test::test]
    fn alarms_fire_while_editing() {
        let (mut p, now) = on_panel();
        p.on_knob(true, 500, now);
        p.on_inputs(Inputs { timer: Some((1_000, now)), ..cooking() }, now);
        assert_eq!(p.tick(now + 1_000).as_slice(), &[Cmd::Alarm(true)]);
    }

    #[freefall_test::test]
    fn power_hold_spells_hold_for_off_and_turns_off() {
        let (mut p, now) = on_panel();
        p.on_key(Key::Power, KeyEvent::Down, now);
        assert_eq!(text_of(&p.frame(now + 500).0), norm(['H', 'O', 'L', 'D']));
        assert_eq!(text_of(&p.frame(now + 1_500).0), norm([' ', 'F', 'O', 'R']));
        assert_eq!(text_of(&p.frame(now + 2_500).0), norm([' ', 'O', 'F', 'F']));
        let cmds = p.on_key(Key::Power, KeyEvent::Hold, now + 3_000);
        assert_eq!(cmds.as_slice(), &[Cmd::Power(false)]);
        assert!(!p.frame(now + 3_100).1);
    }

    #[freefall_test::test]
    fn letting_go_early_cancels_and_a_tap_hints_hold() {
        let (mut p, now) = on_panel();
        p.on_key(Key::Power, KeyEvent::Down, now);
        assert!(p.on_key(Key::Power, KeyEvent::Up, now + 1_500).is_empty());
        assert_ne!(text_of(&p.frame(now + 1_600).0), ['H', 'O', 'L', 'D'], "early release showed HOLD");
        p.on_key(Key::Power, KeyEvent::Down, now + 5_000);
        p.on_key(Key::Power, KeyEvent::Up, now + 5_200);
        assert_eq!(text_of(&p.frame(now + 5_900).0), norm(['H', 'O', 'L', 'D']));
        p.tick(now + 6_100);
        assert_ne!(text_of(&p.frame(now + 6_100).0), norm(['H', 'O', 'L', 'D']));
    }

    #[freefall_test::test]
    fn connect_hold_opens_pairing() {
        let (mut p, now) = on_panel();
        p.on_key(Key::Connect, KeyEvent::Down, now);
        assert_eq!(text_of(&p.frame(now + 1_500).0), norm([' ', 'T', 'O', ' ']));
        let cmds = p.on_key(Key::Connect, KeyEvent::Hold, now + 3_000);
        assert_eq!(cmds.as_slice(), &[Cmd::OpenPairing]);
        assert_eq!(text_of(&p.frame(now + 3_100).0), norm(['P', 'A', 'I', 'R']));
    }

    #[freefall_test::test]
    fn door_and_faults_take_over_the_readout() {
        let (mut p, now) = on_panel();
        p.on_inputs(Inputs { door_open: true, ..cooking() }, now);
        assert_eq!(text_of(&reading_frame(&mut p, now)), norm(['D', 'O', 'O', 'R']));
        p.on_inputs(Inputs { door_open: true, fault: Some(HeaterFault::SensorLost), ..cooking() }, now);
        let t = now - now % 3_000 + 3_000; // a word boundary, blink on
        let words: [[char; 4]; 3] = [p.frame(t + 100).0, p.frame(t + 1_100).0, p.frame(t + 2_100).0].map(|b| text_of(&b));
        assert!(words.contains(&norm(['O', 'V', 'E', 'N'])) && words.contains(&norm(['S', 'E', 'N', 'S'])), "{words:?}");
    }

    #[freefall_test::test]
    fn app_power_changes_follow_through() {
        let mut p = Panel::new(0);
        p.tick(ANIM_END);
        p.on_inputs(cooking(), 20_000);
        assert!(p.is_on());
        p.on_inputs(Inputs::off(), 40_000);
        assert!(!p.is_on());
        assert!(!p.frame(40_100).1);
    }

    #[freefall_test::test]
    fn phone_icon_ignores_short_dropouts() {
        let (mut p, now) = on_panel();
        assert!(icon_on(&p.frame(now).0, icon::PHONE));
        p.on_inputs(Inputs { connected: false, ..cooking() }, now);
        // Within 5 min: steady.
        assert!((0..8).all(|k| icon_on(&p.frame(now + 60_000 + k * 250).0, icon::PHONE)));
        // After 5 min: blinking.
        let later = now + PHONE_GRACE_MS + 1;
        let states: heapless::Vec<bool, 8> = (0..8).map(|k| icon_on(&p.frame(later + k * 250).0, icon::PHONE)).collect();
        assert!(states.contains(&true) && states.contains(&false));
    }

    #[freefall_test::test]
    fn timer_steps_and_text() {
        assert_eq!(step_timer(0, true, 500), 1);
        assert_eq!(step_timer(7, true, 100), 10);
        assert_eq!(step_timer(10, true, 20), 15);
        assert_eq!(step_timer(1, false, 500), 0);
        assert_eq!(step_timer(0, false, 500), 0);
        assert_eq!(hours_minutes(90), [' ', '1', '3', '0']);
        assert_eq!(hours_minutes(12 * 60 + 5), ['1', '2', '0', '5']);
        assert_eq!(number(-5), [' ', ' ', '-', '5']);
    }

    #[freefall_test::test]
    fn stale_inputs_do_not_revert_panel_power_changes() {
        let mut p = Panel::new(0);
        p.tick(ANIM_END);
        // Power on from the panel while device_state still reports off.
        let cmds = press(&mut p, Key::Power, 20_000);
        assert_eq!(cmds.as_slice(), &[Cmd::Power(true), Cmd::Beep(POWER_ON_BEEP_MS)]);
        assert!(p.is_on());
        assert!(p.on_inputs(Inputs::off(), 20_150).is_empty());
        assert!(p.is_on(), "stale off input turned panel back off");

        // Once device_state catches up, a later app power-off takes effect.
        p.on_inputs(cooking(), 20_200);
        p.on_inputs(Inputs::off(), 20_250);
        assert!(!p.is_on());

        // Same for turning off from the panel while device_state still reports on.
        p.on_inputs(cooking(), 30_000);
        p.tick(30_000 + ANIM_END);
        p.on_key(Key::Power, KeyEvent::Down, 50_000);
        assert_eq!(p.on_key(Key::Power, KeyEvent::Hold, 53_000).as_slice(), &[Cmd::Power(false)]);
        assert!(!p.is_on());
        assert!(p.on_inputs(cooking(), 53_050).is_empty());
        assert!(!p.is_on(), "stale on input turned panel back on");
    }

    #[freefall_test::test]
    fn door_change_during_alarm_does_not_interrupt_the_buzzer() {
        let (mut p, now) = on_panel();
        p.on_inputs(Inputs { timer: Some((1_000, now)), ..cooking() }, now);
        assert_eq!(p.tick(now + 1_000).as_slice(), &[Cmd::Alarm(true)]);
        let cmds = p.on_inputs(Inputs { timer: Some((1_000, now)), door_open: true, ..cooking() }, now + 1_100);
        assert!(!cmds.iter().any(|c| matches!(c, Cmd::Beep(_))), "{cmds:?}");
    }
}
