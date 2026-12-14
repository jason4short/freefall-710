//! Heating element control for electric smokers (Masterbuilt 710).
//!
//! The 710 switches its element through a single-pole mechanical relay on the
//! power board (RY1), so power is set by time proportioning: a PID computes a
//! duty every step, and the relay is on for that share of a fixed window, with a
//! minimum on and off time to protect the contacts. Safety trips ignore that
//! minimum and open the relay immediately.
//!
//! Gains were chosen on the thermal bench (`tools/thermal_bench.html`) against a
//! guessed oven model; refit them from a logged cook.
//!
//! The decision logic ([`HeaterLogic`]) is pure and independent of the board,
//! so its safety behaviour is unit tested on the host. [`HeaterRelay`] is the
//! thin driver for the relay pin; the panic handler can force it off.

use esp_hal::gpio::{AnyPin, Level, Output, OutputConfig};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::{error, info};

/// Highest setpoint accepted (275 F, the stock controller's maximum).
pub const MAX_SET_TEMP_C: f32 = crate::thermistor::degrees_f_to_c(275.0);
/// Lowest setpoint accepted (100 F, the stock controller's minimum).
pub const MIN_SET_TEMP_C: f32 = crate::thermistor::degrees_f_to_c(100.0);
/// Chamber temperature that latches an over-temperature fault (~300 F).
pub const OVERTEMP_TRIP_C: f32 = 149.0;
/// Minimum time between relay switches in normal regulation (also the shortest
/// on or off pulse inside a window).
pub const MIN_SWITCH_INTERVAL_MS: u64 = 10_000;
/// Default time-proportioning window (tight hold). Wider windows (e.g. 300 s
/// "smoke mode") give longer continuous element-on pulses so wood chips smolder
/// reliably at low temperatures (150-185 F).
pub const WINDOW_MS: u64 = 120_000;
/// Shortest and longest live-configurable time-proportioning windows.
pub const MIN_WINDOW_S: u32 = 60;
pub const MAX_WINDOW_S: u32 = 480;

/// PID gains and the feed-forward model. Duty is 0.0..=1.0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PidTuning {
    /// Duty per degree C of error.
    pub kp: f32,
    /// Duty per degree C of error per second.
    pub ki: f32,
    /// Duty per degree C per second of chamber rise (derivative on measurement).
    pub kd: f32,
    /// Smoothing of the rise rate used by `kd`, in seconds (a raw 1 s difference
    /// of a noisy reading makes the relay chatter).
    pub rate_filter_s: f32,
    /// Time-proportioning window, in ms (clamped to MIN_WINDOW_S..=MAX_WINDOW_S).
    pub window_ms: u64,
    /// Feed-forward: element power, heat loss of the empty oven and the outside
    /// air it is assumed to sit in. Duty to hold a setpoint is
    /// `loss * (set - ambient) / power`, scaled by `ff_scale`.
    pub ff_power_w: f32,
    pub ff_loss_w_per_c: f32,
    pub ff_ambient_c: f32,
    /// Below 1 on purpose: a model that overestimates the loss overshoots, one
    /// that underestimates it only warms up a little slower (thermal bench).
    pub ff_scale: f32,
}

/// Kp 3 %/F, Ki 0.35 %/F per minute, Kd 5 %/(F/min) on a 30 s smoothed rate.
/// Fitted to the first heat test on the real smoker (2026-11-27): the element
/// stores ~800 J/K behind a ~4.5 W/K coupling and the sensor lags ~75 s, so a
/// full-power warm-up coasts ~15 F past the point the relay opens. The derivative
/// brakes early (model: 1-2 F overshoot at 150 and 225 F, was 13-18 F).
/// Second run (225 F) stalled ~10 F short with Ki 0.05: the oven loses more heat
/// when hot than the linear fit, so the integral has to carry more; Ki 0.2 and
/// Kd 6 reach 225 F in ~40 min with ~1 F overshoot in the adjusted model.
/// Third run (Ki 0.2 / Kd 6) arrived at 222 F with no overshoot but sat 2-3 F
/// under for 15 min; switched live to Ki 0.35 / Kd 5 it reached 225 F in ~9 min,
/// no overshoot (model: ~2 F at 150 F, 1 F at 225 F).
/// Feed-forward: heat loss ~4.3 W/C per 800 W of element, scaled by 0.9.
pub const DEFAULT_TUNING: PidTuning = PidTuning {
    kp: 0.03 * 1.8,
    ki: 0.0035 * 1.8 / 60.0,
    kd: 0.05 * 1.8 * 60.0,
    rate_filter_s: 30.0,
    window_ms: WINDOW_MS,
    ff_power_w: 800.0,
    ff_loss_w_per_c: 4.3,
    ff_ambient_c: 21.0,
    ff_scale: 0.9,
};
/// A reading older than this counts as no reading.
pub const SENSOR_STALE_MS: u64 = 10_000;
/// While the relay is on, the reading must stay missing this long before
/// [`HeaterFault::SensorLost`] latches; a single dropped frame mustn't end a cook.
/// The relay holds its state meanwhile.
pub const SENSOR_LOST_DEBOUNCE_MS: u64 = 5_000;
/// Heating continuously for this long must raise the temperature by at least
/// [`RUNAWAY_MIN_RISE_C`], or the element, relay or sensor has failed.
pub const RUNAWAY_WINDOW_MS: u64 = 20 * 60 * 1000;
pub const RUNAWAY_MIN_RISE_C: f32 = 5.0;
/// The runaway check only applies while this far below the setpoint, so a cook
/// that levels off just short of a high setpoint (cold, windy day) keeps going.
pub const RUNAWAY_GAP_C: f32 = 15.0;

/// Latched faults. Cleared only by turning the smoker off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaterFault {
    /// Chamber reached [`OVERTEMP_TRIP_C`].
    OverTemp,
    /// The reading went missing or stale while heating.
    SensorLost,
    /// Heated for [`RUNAWAY_WINDOW_MS`] without the temperature rising.
    NoTempRise,
}

/// Everything the heater decision depends on, sampled once per control step.
#[derive(Debug, Clone, Copy)]
pub struct HeaterInputs {
    pub power_on: bool,
    pub set_temp_c: Option<f32>,
    /// Chamber temperature and the time it was measured.
    pub chamber: Option<(f32, u64)>,
    pub door_closed: bool,
    pub now_ms: u64,
}

/// Why the relay is in the state it's in, for logging and the API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaterReason {
    Off,
    Faulted(HeaterFault),
    NoSetpoint,
    NoReading,
    DoorOpen,
    /// Relay on for this part of the window.
    BelowSetpoint,
    /// Relay off for the rest of the window.
    AtSetpoint,
    /// Wants to switch but the relay's minimum interval hasn't passed.
    Holding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeaterDecision {
    pub relay_on: bool,
    pub reason: HeaterReason,
}

pub struct HeaterLogic {
    relay_on: bool,
    last_switch_ms: Option<u64>,
    fault: Option<HeaterFault>,
    /// Cumulative relay-on time (ms) and starting chamber temp for the runaway
    /// check. Pauses rather than resetting when the relay cycles off mid-window,
    /// so partial-duty heating (e.g. with lower PID gains) still catches a dead
    /// element or detached sensor.
    runaway_on_ms: u64,
    runaway_start_temp: Option<f32>,
    last_step_ms: Option<u64>,
    tuning: PidTuning,
    /// Integral term, in duty.
    integral: f32,
    /// Previous chamber reading and its time, for the derivative and dt.
    last_pid: Option<(u64, f32)>,
    /// Smoothed rise rate, C/s.
    rate: f32,
    window_start_ms: u64,
    /// True once a regulation window is active; cleared whenever regulation is
    /// paused (off, fault, door open, no reading/setpoint) so resuming starts a
    /// fresh window immediately.
    window_active: bool,
    duty: f32,
    /// Last P, I, D and feed-forward contributions, in duty.
    terms: PidTerms,
    /// When the chamber reading went missing while heating (SensorLost debounce).
    missing_since: Option<u64>,
}

/// The parts of the last PID output, for telemetry.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PidTerms {
    pub p: f32,
    pub i: f32,
    pub d: f32,
    pub ff: f32,
}

impl Default for HeaterLogic {
    fn default() -> Self {
        Self::new()
    }
}

impl HeaterLogic {
    pub const fn new() -> Self {
        Self::with_tuning(DEFAULT_TUNING)
    }

    pub const fn with_tuning(tuning: PidTuning) -> Self {
        Self {
            relay_on: false,
            last_switch_ms: None,
            fault: None,
            runaway_on_ms: 0,
            runaway_start_temp: None,
            last_step_ms: None,
            tuning,
            integral: 0.0,
            last_pid: None,
            rate: 0.0,
            window_start_ms: 0,
            window_active: false,
            duty: 0.0,
            terms: PidTerms { p: 0.0, i: 0.0, d: 0.0, ff: 0.0 },
            missing_since: None,
        }
    }

    pub fn fault(&self) -> Option<HeaterFault> {
        self.fault
    }

    /// Duty the PID last asked for, 0.0..=1.0 (0 while off, faulted or the door is open).
    pub fn duty(&self) -> f32 {
        self.duty
    }

    pub fn terms(&self) -> PidTerms {
        self.terms
    }

    pub fn tuning(&self) -> PidTuning {
        self.tuning
    }

    pub fn set_tuning(&mut self, tuning: PidTuning) {
        self.tuning = tuning;
    }

    /// Forgets the controller's history (integral, derivative, window).
    fn reset_pid(&mut self) {
        self.integral = 0.0;
        self.last_pid = None;
        self.rate = 0.0;
        self.duty = 0.0;
        self.terms = PidTerms::default();
    }

    /// One PID update. Conditional integration (anti-windup): the integral only
    /// moves when the output is not saturated, or when the error would bring it
    /// back out of saturation.
    fn pid(&mut self, temp: f32, set: f32, now_ms: u64) -> f32 {
        let t = self.tuning;
        let err = set - temp;
        let dt = match self.last_pid {
            Some((at, prev)) if now_ms > at => {
                let dt = ((now_ms - at) as f32 / 1000.0).min(5.0);
                let raw = (temp - prev) / ((now_ms - at) as f32 / 1000.0);
                let k = (dt / t.rate_filter_s.max(dt)).min(1.0);
                self.rate += (raw - self.rate) * k;
                dt
            }
            _ => 0.0,
        };
        let rate = self.rate;
        self.last_pid = Some((now_ms, temp));
        let ff = if t.ff_power_w > 0.0 {
            (t.ff_scale * t.ff_loss_w_per_c * (set - t.ff_ambient_c) / t.ff_power_w).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let unsat = ff + t.kp * err + self.integral;
        let unwinding = (self.integral > 0.0 && err < 0.0) || (self.integral < 0.0 && err > 0.0);
        if unwinding || ((unsat < 1.0 || err < 0.0) && (unsat > 0.0 || err > 0.0)) {
            let next = (self.integral + t.ki * err * dt).clamp(-1.0, 1.0);
            // When unwinding while saturated (e.g. a flare-up above setpoint),
            // stop at zero instead of winding into the opposite sign.
            self.integral = if unwinding
                && !(unsat > 0.0 && unsat < 1.0)
                && next.signum() != self.integral.signum()
            {
                0.0
            } else {
                next
            };
        }
        // Cooling rapidly while still well above the setpoint (e.g. venting after
        // a wood-chip flare-up) shouldn't use derivative boost to fire the element.
        let d = if err < -3.0 && rate < 0.0 { 0.0 } else { -t.kd * rate };
        self.terms = PidTerms { p: t.kp * err, i: self.integral, d, ff };
        (ff + t.kp * err + self.integral + d).clamp(0.0, 1.0)
    }

    pub fn step(&mut self, i: HeaterInputs) -> HeaterDecision {
        // Turning the smoker off is the only way to clear a latched fault.
        if !i.power_on {
            self.fault = None;
            self.missing_since = None;
            self.window_active = false;
            self.reset_runaway();
            self.reset_pid();
            self.last_step_ms = Some(i.now_ms);
            return self.force(false, HeaterReason::Off, i.now_ms);
        }
        if let Some(f) = self.fault {
            self.window_active = false;
            self.reset_runaway();
            self.reset_pid();
            self.last_step_ms = Some(i.now_ms);
            return self.force(false, HeaterReason::Faulted(f), i.now_ms);
        }

        let step_dt = self
            .last_step_ms
            .map_or(0, |prev| i.now_ms.saturating_sub(prev));
        self.last_step_ms = Some(i.now_ms);

        let temp = i
            .chamber
            .filter(|(t, at)| t.is_finite() && i.now_ms.saturating_sub(*at) <= SENSOR_STALE_MS)
            .map(|(t, _)| t);

        // Immediate trips: these never wait for the relay interval.
        let Some(temp) = temp else {
            self.window_active = false;
            if self.relay_on {
                let since = *self.missing_since.get_or_insert(i.now_ms);
                if i.now_ms.saturating_sub(since) >= SENSOR_LOST_DEBOUNCE_MS {
                    return self.trip(HeaterFault::SensorLost, i.now_ms);
                }
                return HeaterDecision { relay_on: true, reason: HeaterReason::NoReading };
            }
            self.missing_since = None;
            return self.force(false, HeaterReason::NoReading, i.now_ms);
        };
        self.missing_since = None;
        if temp >= OVERTEMP_TRIP_C {
            self.window_active = false;
            return self.trip(HeaterFault::OverTemp, i.now_ms);
        }
        if !i.door_closed {
            // Hold the integral; drop the derivative history so the cold air
            // rushing in doesn't kick the output when the door closes.
            self.window_active = false;
            self.reset_runaway();
            self.last_pid = None;
            self.rate = 0.0;
            self.duty = 0.0;
            return self.force(false, HeaterReason::DoorOpen, i.now_ms);
        }
        let Some(set) = i.set_temp_c.filter(|s| s.is_finite()) else {
            self.window_active = false;
            self.reset_runaway();
            self.reset_pid();
            return self.force(false, HeaterReason::NoSetpoint, i.now_ms);
        };
        let set = set.clamp(MIN_SET_TEMP_C, MAX_SET_TEMP_C);

        // Runaway: accumulate element-on time while far below the setpoint. If a
        // full window of heating produces no real rise, trip; otherwise start a
        // fresh window. Partial-duty cycles pause the counter rather than wiping it.
        if set - temp <= RUNAWAY_GAP_C {
            self.reset_runaway();
        } else if self.relay_on {
            if self.runaway_start_temp.is_none() {
                self.runaway_start_temp = Some(temp);
                self.runaway_on_ms = 0;
            }
            self.runaway_on_ms = self.runaway_on_ms.saturating_add(step_dt);
            if let Some(start_temp) = self.runaway_start_temp
                && self.runaway_on_ms >= RUNAWAY_WINDOW_MS
            {
                if temp - start_temp < RUNAWAY_MIN_RISE_C {
                    self.window_active = false;
                    return self.trip(HeaterFault::NoTempRise, i.now_ms);
                }
                self.runaway_on_ms = 0;
                self.runaway_start_temp = Some(temp);
            }
        }

        // Regulation: time-proportioned PID, rate-limited by the relay interval.
        self.duty = self.pid(temp, set, i.now_ms);
        let window_ms = self
            .tuning
            .window_ms
            .clamp(MIN_WINDOW_S as u64 * 1000, MAX_WINDOW_S as u64 * 1000);
        if !self.window_active || i.now_ms.saturating_sub(self.window_start_ms) >= window_ms {
            self.window_start_ms = i.now_ms;
            self.window_active = true;
        }
        let mut on_ms = (self.duty * window_ms as f32) as u64;
        if on_ms < MIN_SWITCH_INTERVAL_MS {
            on_ms = 0;
        } else if window_ms - on_ms < MIN_SWITCH_INTERVAL_MS {
            on_ms = window_ms;
        }
        let want = i.now_ms.saturating_sub(self.window_start_ms) < on_ms;
        let reason = if want { HeaterReason::BelowSetpoint } else { HeaterReason::AtSetpoint };
        if want == self.relay_on {
            self.seed_runaway(set, temp);
            return HeaterDecision { relay_on: self.relay_on, reason };
        }
        let can_switch = self
            .last_switch_ms
            .is_none_or(|t| i.now_ms.saturating_sub(t) >= MIN_SWITCH_INTERVAL_MS);
        if !can_switch {
            self.seed_runaway(set, temp);
            return HeaterDecision { relay_on: self.relay_on, reason: HeaterReason::Holding };
        }
        let d = self.force(want, reason, i.now_ms);
        self.seed_runaway(set, temp);
        d
    }

    fn reset_runaway(&mut self) {
        self.runaway_on_ms = 0;
        self.runaway_start_temp = None;
    }

    fn seed_runaway(&mut self, set: f32, temp: f32) {
        if self.relay_on && set - temp > RUNAWAY_GAP_C && self.runaway_start_temp.is_none() {
            self.runaway_start_temp = Some(temp);
            self.runaway_on_ms = 0;
        }
    }

    fn trip(&mut self, fault: HeaterFault, now_ms: u64) -> HeaterDecision {
        error!("Heater fault: {fault:?}, relay forced off");
        self.fault = Some(fault);
        self.reset_runaway();
        self.force(false, HeaterReason::Faulted(fault), now_ms)
    }

    fn force(&mut self, on: bool, reason: HeaterReason, now_ms: u64) -> HeaterDecision {
        if on != self.relay_on {
            self.relay_on = on;
            self.last_switch_ms = Some(now_ms);
        }
        HeaterDecision { relay_on: on, reason }
    }
}

/// Whether this build may energize the element at all. Off unless built with
/// `FREEFALL_HEATER_ENABLE=1` (sets `cfg(heater_enable)`): bring-up builds run the
/// control logic and log its decisions, but the relay pin stays low.
pub const OUTPUT_ENABLED: bool = cfg!(heater_enable);

/// The relay drive pin: GPIO14 on the 710, active high (stock firmware `FUN_400e1cac`,
/// 100 kOhm base pull-down on the board keeps it off through reset).
pub struct HeaterRelay<'a> {
    locked_out: bool,
    pin: Output<'a>,
}

impl<'a> HeaterRelay<'a> {
    pub fn new(pin: AnyPin<'a>) -> Self {
        Self { locked_out: false, pin: Output::new(pin, Level::Low, OutputConfig::default()) }
    }

    pub fn set(&mut self, on: bool) {
        self.pin.set_level(Level::from(on && !self.locked_out && OUTPUT_ENABLED));
    }

    /// Opens the relay and keeps it open until reset. Used by the panic handler.
    pub fn force_off(&mut self) {
        self.locked_out = true;
        self.pin.set_low();
    }
}

/// What the heater is doing, for telemetry (MQTT, API).
#[derive(Debug, Clone, Copy, Default)]
pub struct HeaterStatus {
    /// Actual relay drive, after the build's output gate.
    pub relay_on: bool,
    pub duty: f32,
    pub terms: PidTerms,
    pub fault: Option<HeaterFault>,
    /// Active time-proportioning window, in seconds.
    pub window_s: u16,
}

pub static HEATER_STATUS: embassy_sync::blocking_mutex::Mutex<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    core::cell::RefCell<HeaterStatus>,
> = embassy_sync::blocking_mutex::Mutex::new(core::cell::RefCell::new(HeaterStatus {
    relay_on: false,
    duty: 0.0,
    terms: PidTerms { p: 0.0, i: 0.0, d: 0.0, ff: 0.0 },
    fault: None,
    window_s: (WINDOW_MS / 1000) as u16,
}));

/// New PID gains from a client (MQTT `set/pid`); applied on the next step.
pub static TUNING_UPDATE: embassy_sync::signal::Signal<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    PidTuning,
> = embassy_sync::signal::Signal::new();

/// Set once a key on the unit has been pressed since power-up. Remote clients may
/// not turn the heater on until then (doc/contract.md, "local arm").
pub static LOCAL_ARMED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Latest chamber reading and when it arrived (ms since boot), written by the ADC
/// task. The heater needs the age, not just the value, to catch a dead sensor.
pub static CHAMBER_SAMPLE: embassy_sync::blocking_mutex::Mutex<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    core::cell::RefCell<Option<(f32, u64)>>,
> = embassy_sync::blocking_mutex::Mutex::new(core::cell::RefCell::new(None));

/// Seconds since boot when the display task last went round its loop (0 = not yet).
/// The heater task stops feeding the hardware watchdog if this goes stale, so a
/// frozen panel resets the chip instead of hanging until someone pulls the plug.
pub static DISPLAY_BEAT_S: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// Display loop silent this long counts as hung (it normally runs every 40 ms).
#[cfg(model = "electric_710")]
const DISPLAY_HUNG_S: u32 = 10;

/// Runs [`HeaterLogic`] once a second and drives the relay. Publishes the relay
/// state through the fan duty signal (0 or 100) so the UI and API show it.
#[cfg(model = "electric_710")]
#[embassy_executor::task]
pub async fn heater_task(relay: &'static mut HeaterRelay<'static>, mut wdt: esp_hal::rtc_cntl::Rwdt) {
    use embassy_futures::select::{Either, select};
    use embassy_time::{Duration, Instant, Timer};

    let mut logic = HeaterLogic::new();
    let mut last_reason = None;
    // A real receiver so power, setpoint and door changes act at once; without a
    // free receiver slot fall back to the once-a-second step.
    let mut state_rx = crate::device_state::DEVICE_STATE_CHANGE.receiver();
    if state_rx.is_none() {
        error!("heater: no free device-state receiver; stepping once a second only");
    }
    let mut last_ctrl: Option<(bool, Option<f32>, bool)> = None;
    let mut next_tick = Instant::now() + Duration::from_secs(1);

    if !OUTPUT_ENABLED {
        info!("heater: output disabled in this build (no cfg heater_enable); relay stays off");
    }
    loop {
        let woken = match state_rx.as_mut() {
            Some(rx) => select(Timer::at(next_tick), rx.changed()).await,
            None => {
                Timer::at(next_tick).await;
                Either::First(())
            }
        };
        let read_ctrl = |s: crate::device_state::DeviceState| {
            (s.power_on, s.set_temp, s.lid_state == crate::DoorState::Closed)
        };
        let (power_on, set_temp_c, door_closed) = match &woken {
            Either::First(()) => {
                let beat = DISPLAY_BEAT_S.load(core::sync::atomic::Ordering::Relaxed);
                let now_s = Instant::now().as_secs() as u32;
                if beat != 0 && now_s.saturating_sub(beat) > DISPLAY_HUNG_S {
                    // Relay off; the unfed watchdog resets the chip within 5 s.
                    relay.force_off();
                    error!("heater: display task stalled, letting the watchdog reset the chip");
                    loop {
                        Timer::after(Duration::from_secs(1)).await;
                    }
                }
                wdt.feed();
                next_tick = Instant::now() + Duration::from_secs(1);
                crate::device_state::DEVICE_STATE_CHANGE
                    .anon_receiver()
                    .try_get()
                    .map_or((false, None, true), read_ctrl)
            }
            Either::Second(s) => {
                let ctrl = read_ctrl(*s);
                if last_ctrl == Some(ctrl) {
                    continue;
                }
                ctrl
            }
        };
        last_ctrl = Some((power_on, set_temp_c, door_closed));

        if let Some(t) = TUNING_UPDATE.try_take() {
            info!("heater: new PID gains {:?}", t);
            logic.set_tuning(t);
        }
        let lid_switch_enable = crate::device_config::DEVICE_CONFIG
            .anon_receiver()
            .try_get()
            .map(|c| c.lid_switch_enable)
            .unwrap_or(true);
        let decision = logic.step(HeaterInputs {
            power_on,
            set_temp_c,
            chamber: CHAMBER_SAMPLE.lock(|c| *c.borrow()),
            door_closed: door_closed || !lid_switch_enable,
            now_ms: Instant::now().as_millis(),
        });
        relay.set(decision.relay_on);
        HEATER_STATUS.lock(|s| {
            *s.borrow_mut() = HeaterStatus {
                relay_on: decision.relay_on && OUTPUT_ENABLED,
                duty: logic.duty(),
                terms: logic.terms(),
                fault: logic.fault(),
                window_s: (logic.tuning().window_ms / 1000) as u16,
            }
        });
        crate::fan::FAN_DUT_STATE_UPDATE.signal(if decision.relay_on { 100 } else { 0 });
        if last_reason != Some(decision.reason) {
            info!("heater: {:?} -> relay {}{}", decision.reason,
                if decision.relay_on { "on" } else { "off" },
                if decision.relay_on && !OUTPUT_ENABLED { " (output disabled)" } else { "" });
            last_reason = Some(decision.reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1000;

    fn cooking(temp: f32, now_ms: u64) -> HeaterInputs {
        HeaterInputs {
            power_on: true,
            set_temp_c: Some(110.0),
            chamber: Some((temp, now_ms)),
            door_closed: true,
            now_ms,
        }
    }

    #[freefall_test::test]
    fn heats_flat_out_when_cold_and_rests_when_hot() {
        let mut h = HeaterLogic::new();
        let d = h.step(cooking(25.0, 0));
        assert_eq!(d, HeaterDecision { relay_on: true, reason: HeaterReason::BelowSetpoint });
        assert_eq!(h.duty(), 1.0);
        // Well above the setpoint: no duty, relay off once the interval allows.
        let d = h.step(cooking(125.0, 60 * S));
        assert_eq!(d, HeaterDecision { relay_on: false, reason: HeaterReason::AtSetpoint });
        assert_eq!(h.duty(), 0.0);
    }

    #[freefall_test::test]
    fn holds_a_partial_duty_at_the_setpoint() {
        // At the setpoint the feed-forward alone sets the duty; over one window the
        // relay is on for about that share of it.
        let mut h = HeaterLogic::new();
        let mut on_s = 0;
        for t in 0..(WINDOW_MS / S) {
            if h.step(cooking(110.0, t * S)).relay_on {
                on_s += 1;
            }
        }
        let ff = DEFAULT_TUNING.ff_scale * DEFAULT_TUNING.ff_loss_w_per_c * (110.0 - 21.0)
            / DEFAULT_TUNING.ff_power_w;
        let expect = (ff * (WINDOW_MS / S) as f32) as i64;
        assert!((on_s as i64 - expect).abs() <= 2, "on {on_s} s, expected ~{expect} s");
    }

    #[freefall_test::test]
    fn off_when_powered_off_or_no_setpoint() {
        let mut h = HeaterLogic::new();
        assert!(!h.step(HeaterInputs { power_on: false, ..cooking(25.0, 0) }).relay_on);
        assert!(!h.step(HeaterInputs { set_temp_c: None, ..cooking(25.0, S) }).relay_on);
        assert!(!h.step(HeaterInputs { set_temp_c: Some(f32::NAN), ..cooking(25.0, 2 * S) }).relay_on);
    }

    #[freefall_test::test]
    fn regulation_respects_the_relay_interval() {
        let mut h = HeaterLogic::new();
        assert!(h.step(cooking(25.0, 0)).relay_on);
        let d = h.step(cooking(130.0, 5 * S));
        assert_eq!(d, HeaterDecision { relay_on: true, reason: HeaterReason::Holding });
        assert!(!h.step(cooking(130.0, MIN_SWITCH_INTERVAL_MS)).relay_on);
        let d = h.step(cooking(25.0, MIN_SWITCH_INTERVAL_MS + 5 * S));
        assert_eq!(d, HeaterDecision { relay_on: false, reason: HeaterReason::Holding });
        assert!(h.step(cooking(25.0, 2 * MIN_SWITCH_INTERVAL_MS)).relay_on);
    }

    #[freefall_test::test]
    fn door_open_cuts_heat_immediately() {
        let mut h = HeaterLogic::new();
        assert!(h.step(cooking(25.0, 0)).relay_on);
        let d = h.step(HeaterInputs { door_closed: false, ..cooking(25.0, S) });
        assert_eq!(d, HeaterDecision { relay_on: false, reason: HeaterReason::DoorOpen });
    }

    #[freefall_test::test]
    fn setpoint_is_clamped_to_the_stock_range() {
        // A 500 F request regulates exactly like 275 F.
        let mut a = HeaterLogic::new();
        let mut b = HeaterLogic::new();
        for t in 0..300 {
            let temp = 120.0 + t as f32 * 0.05;
            let da = a.step(HeaterInputs { set_temp_c: Some(260.0), ..cooking(temp, t * S) });
            let db = b.step(HeaterInputs { set_temp_c: Some(MAX_SET_TEMP_C), ..cooking(temp, t * S) });
            assert_eq!(da, db);
            assert_eq!(a.duty(), b.duty());
        }
    }

    #[freefall_test::test]
    fn integral_does_not_wind_up_during_a_long_warmup() {
        // Integral alone: the derivative would also act on the final jump.
        let mut h = HeaterLogic::with_tuning(PidTuning { kd: 0.0, ..DEFAULT_TUNING });
        // An hour at full power, warming slowly (the runaway check would trip on a
        // flat reading), still far enough below the setpoint to stay saturated.
        for t in 0..3600 {
            h.step(cooking(25.0 + t as f32 * 0.02, t * S));
        }
        // Reaching the setpoint after an hour flat out: the duty is the
        // feed-forward, not a stored-up integral that would overshoot.
        h.step(cooking(110.0, 3600 * S));
        let ff = DEFAULT_TUNING.ff_scale * DEFAULT_TUNING.ff_loss_w_per_c * (110.0 - 21.0)
            / DEFAULT_TUNING.ff_power_w;
        assert!((h.duty() - ff).abs() < 0.02, "duty {} vs ff {ff}", h.duty());
    }

    #[freefall_test::test]
    fn integral_removes_a_steady_error() {
        let mut h = HeaterLogic::new();
        h.step(cooking(108.0, 0));
        let first = h.duty();
        for t in 1..1800 {
            h.step(cooking(108.0, t * S));
        }
        assert!(h.duty() > first + 0.05, "duty {} stayed near {first}", h.duty());
    }

    /// Element and cabinet fitted to the first real heat test (1 C RMS): 800 W into
    /// an 804 J/K element, 4.5 W/K to a 4775 J/K cabinet, 75 s sensor lag. Heat loss
    /// to 17 C air is the fit's 4.26 W/K x 1.35: the 225 F runs stalled where the
    /// linear fit didn't, and the higher loss reproduces runs 2 and 3.
    struct Oven {
        element: f32,
        cabinet: f32,
        sensor: f32,
    }

    impl Oven {
        fn step(&mut self, on: bool, dt: f32) {
            let q = 4.5 * (self.element - self.cabinet);
            self.element += ((if on { 800.0 } else { 0.0 }) - q) / 804.0 * dt;
            self.cabinet += (q - 5.75 * (self.cabinet - 17.0)) / 4775.0 * dt;
            self.sensor += (self.cabinet - self.sensor) * dt / 75.0;
        }
    }

    /// Warm-up and hold on the fitted oven: returns (minutes to reach the setpoint,
    /// overshoot C, worst error C over the last 2 h, relay switches per hour).
    fn closed_loop(set: f32) -> (u64, f32, f32, f32) {
        let mut oven = Oven { element: 17.0, cabinet: 17.0, sensor: 17.0 };
        let mut h = HeaterLogic::new();
        let mut on = false;
        let (mut switches, mut reached, mut over, mut worst) = (0u32, None, 0.0f32, 0.0f32);
        let hours = 4;
        for t in 0..(hours * 3600) {
            let d = h.step(HeaterInputs { set_temp_c: Some(set), ..cooking(oven.sensor, t * S) });
            assert!(!matches!(d.reason, HeaterReason::Faulted(_)), "{:?} at {t} s", d.reason);
            if d.relay_on != on {
                switches += 1;
                on = d.relay_on;
            }
            for _ in 0..10 {
                oven.step(on, 0.1);
            }
            if reached.is_none() && oven.cabinet >= set - 0.5 {
                reached = Some(t);
            }
            if reached.is_some() {
                over = over.max(oven.cabinet - set);
            }
            if t > 2 * 3600 {
                worst = worst.max((oven.cabinet - set).abs());
            }
        }
        let reached = reached.expect("never reached the setpoint");
        (reached / 60, over, worst, switches as f32 / hours as f32)
    }

    #[freefall_test::test]
    fn closed_loop_lands_on_225f_without_overshoot() {
        let (warm, over, worst, swh) = closed_loop(107.2);
        assert!(warm < 45, "took {warm} min to warm up");
        assert!(over < 1.5, "overshot {over} C");
        assert!(worst < 1.0, "strayed {worst} C");
        assert!(swh < 70.0, "{swh} relay switches per hour");
    }

    #[freefall_test::test]
    fn closed_loop_lands_on_150f_without_overshoot() {
        // The first real heat test overshot 150 F by 14 F with the old gains.
        let (warm, over, worst, swh) = closed_loop(65.6);
        assert!(warm < 35, "took {warm} min to warm up");
        assert!(over < 1.5, "overshot {over} C");
        assert!(worst < 1.0, "strayed {worst} C");
        assert!(swh < 70.0, "{swh} relay switches per hour");
    }

    #[freefall_test::test]
    fn overtemp_trips_immediately_and_latches_until_power_off() {
        let mut h = HeaterLogic::new();
        assert!(h.step(cooking(25.0, 0)).relay_on);
        let d = h.step(cooking(OVERTEMP_TRIP_C, S));
        assert_eq!(
            d,
            HeaterDecision { relay_on: false, reason: HeaterReason::Faulted(HeaterFault::OverTemp) }
        );
        assert!(!h.step(cooking(25.0, 120 * S)).relay_on, "fault cleared itself");
        h.step(HeaterInputs { power_on: false, ..cooking(25.0, 121 * S) });
        assert!(h.step(cooking(25.0, 200 * S)).relay_on, "power cycle did not clear fault");
    }

    /// Steps once a second with no usable reading from `from_ms`; returns the
    /// first decision that isn't a held relay, or the last one.
    fn missing_for(h: &mut HeaterLogic, from_ms: u64, secs: u64, bad: impl Fn(u64) -> HeaterInputs) -> HeaterDecision {
        let mut d = h.step(bad(from_ms));
        for k in 1..=secs {
            d = h.step(bad(from_ms + k * S));
            if !d.relay_on {
                break;
            }
        }
        d
    }

    #[freefall_test::test]
    fn lost_or_stale_reading_while_heating_trips_after_the_debounce() {
        let mut h = HeaterLogic::new();
        assert!(h.step(cooking(25.0, 0)).relay_on);
        // Missing: the relay holds for the debounce, then SensorLost latches.
        let d = h.step(HeaterInputs { chamber: None, ..cooking(25.0, S) });
        assert_eq!(d, HeaterDecision { relay_on: true, reason: HeaterReason::NoReading });
        let d = missing_for(&mut h, 2 * S, 10, |t| HeaterInputs { chamber: None, ..cooking(25.0, t) });
        assert_eq!(d.reason, HeaterReason::Faulted(HeaterFault::SensorLost));

        let mut h = HeaterLogic::new();
        assert!(h.step(cooking(25.0, 0)).relay_on);
        let d = missing_for(&mut h, SENSOR_STALE_MS + S, 10, |t| HeaterInputs { chamber: Some((25.0, 0)), ..cooking(25.0, t) });
        assert_eq!(d.reason, HeaterReason::Faulted(HeaterFault::SensorLost));

        let mut h = HeaterLogic::new();
        assert!(h.step(cooking(25.0, 0)).relay_on);
        let d = missing_for(&mut h, S, 10, |t| HeaterInputs { chamber: Some((f32::NAN, t)), ..cooking(25.0, t) });
        assert_eq!(d.reason, HeaterReason::Faulted(HeaterFault::SensorLost));
    }

    #[freefall_test::test]
    fn a_short_dropout_while_heating_does_not_trip() {
        let mut h = HeaterLogic::new();
        assert!(h.step(cooking(25.0, 0)).relay_on);
        for t in 1..=4 {
            let d = h.step(HeaterInputs { chamber: None, ..cooking(25.0, t * S) });
            assert!(d.relay_on && d.reason == HeaterReason::NoReading, "{d:?} at {t} s");
        }
        // Back before the debounce ran out: regulation carries on, and a later
        // dropout gets a fresh debounce.
        assert!(h.step(cooking(25.0, 5 * S)).relay_on);
        for t in 6..=9 {
            assert!(h.step(HeaterInputs { chamber: None, ..cooking(25.0, t * S) }).relay_on);
        }
        assert_eq!(h.fault(), None);
    }

    #[freefall_test::test]
    fn heating_without_a_temperature_rise_trips() {
        let mut h = HeaterLogic::new();
        let mut t = 0;
        while t < RUNAWAY_WINDOW_MS {
            assert!(h.step(cooking(40.0, t)).relay_on);
            t += 10 * S;
        }
        let d = h.step(cooking(42.0, t));
        assert_eq!(d.reason, HeaterReason::Faulted(HeaterFault::NoTempRise));
    }

    #[freefall_test::test]
    fn partial_duty_without_a_temperature_rise_still_trips() {
        // With low Kp (0.5 %/F) and Ki=0, at 20 C below setpoint duty is ~0.55 so
        // the relay cycles off every 120 s window. Cumulative element-on time must
        // still trip NoTempRise rather than resetting on each off phase.
        let mut h = HeaterLogic::with_tuning(PidTuning {
            kp: 0.005 * 1.8,
            ki: 0.0,
            kd: 0.0,
            ..DEFAULT_TUNING
        });
        let mut saw_off = false;
        let mut tripped = false;
        for step in 0..400 {
            let d = h.step(cooking(90.0, step * 10 * S));
            if !d.relay_on && d.reason == HeaterReason::AtSetpoint {
                saw_off = true;
            }
            if d.reason == HeaterReason::Faulted(HeaterFault::NoTempRise) {
                tripped = true;
                break;
            }
        }
        assert!(saw_off, "expected partial-duty off cycles");
        assert!(tripped, "expected NoTempRise trip even with partial duty");
    }

    #[freefall_test::test]
    fn levelling_off_just_below_a_high_setpoint_keeps_heating() {
        let mut h = HeaterLogic::new();
        let mut t = 0;
        while t < 3 * RUNAWAY_WINDOW_MS {
            let i = HeaterInputs { set_temp_c: Some(MAX_SET_TEMP_C), ..cooking(127.0, t) };
            assert!(h.step(i).relay_on, "stopped at {t} ms");
            t += 10 * S;
        }
    }

    #[freefall_test::test]
    fn a_normal_warmup_does_not_trip_the_runaway_check() {
        let mut h = HeaterLogic::new();
        let mut t = 0;
        let mut temp = 25.0;
        while t < 2 * RUNAWAY_WINDOW_MS {
            let d = h.step(cooking(temp, t));
            // The derivative may ease off near the setpoint; it must never trip.
            assert!(!matches!(d.reason, HeaterReason::Faulted(_)), "tripped at {temp} C: {:?}", d.reason);
            if temp > 100.0 {
                break;
            }
            temp += 0.5;
            t += 10 * S;
        }
    }

    #[freefall_test::test]
    fn stock_fahrenheit_endpoints_fit_within_the_c_bounds() {
        let min_f_in_c = (100.0 - 32.0) / 1.8;
        let max_f_in_c = (275.0 - 32.0) / 1.8;
        assert!((MIN_SET_TEMP_C..=MAX_SET_TEMP_C).contains(&min_f_in_c));
        assert!((MIN_SET_TEMP_C..=MAX_SET_TEMP_C).contains(&max_f_in_c));
    }

    #[freefall_test::test]
    fn resuming_after_door_open_starts_a_fresh_window() {
        let mut h = HeaterLogic::new();
        // Hold near setpoint (partial duty ~0.4) from t=0 to t=5s, then open the door
        // until t=90s (past the ~48s on-time of the old window).
        assert!(h.step(cooking(110.0, 0)).relay_on);
        assert!(!h.step(HeaterInputs { door_closed: false, ..cooking(110.0, 5 * S) }).relay_on);
        let d = h.step(cooking(110.0, 90 * S));
        assert!(d.relay_on, "fresh window should energize immediately: {d:?}");
    }

    #[freefall_test::test]
    fn wider_smoke_window_lengthens_element_pulses() {
        let mut h = HeaterLogic::with_tuning(PidTuning { window_ms: 300_000, ..DEFAULT_TUNING });
        let set = crate::thermistor::degrees_f_to_c(170.0);
        let mut longest_on = 0u64;
        let mut cur_on = 0u64;
        for t in 0..300 {
            if h.step(HeaterInputs { set_temp_c: Some(set), ..cooking(set, t * S) }).relay_on {
                cur_on += 1;
                longest_on = longest_on.max(cur_on);
            } else {
                cur_on = 0;
            }
        }
        // Feed-forward at 170 F is ~27%, so a 300 s window should hold the element on
        // for ~80 s straight (well past the ~32 s pulse of a 120 s window).
        assert!(longest_on >= 70, "expected >=70 s pulse in 300 s window, got {longest_on} s");
    }

    #[freefall_test::test]
    fn cooldown_after_flare_up_does_not_fire_element_above_setpoint() {
        // Reproduces a real 2026-12-13 sausage cook: steady hold at 172 F builds a
        // positive integral, then a wood-chip flare-up pushes chamber to 225 F,
        // followed by rapid cooling after venting the door. The element must stay
        // off while still well above the setpoint.
        let set = crate::thermistor::degrees_f_to_c(172.0);
        let mut h = HeaterLogic::new();
        let mut t = 0u64;
        // Build positive integral by sitting slightly under setpoint for 15 min.
        for _ in 0..900 {
            h.step(HeaterInputs { set_temp_c: Some(set), ..cooking(set - 1.5, t) });
            t += S;
        }
        assert!(h.terms().i > 0.1, "expected positive integral before flare-up");
        // 5 min flare-up well above setpoint (225 F): integral should unwind back to 0.
        let hot = crate::thermistor::degrees_f_to_c(225.0);
        for _ in 0..300 {
            let d = h.step(HeaterInputs { set_temp_c: Some(set), ..cooking(hot, t) });
            assert!(!d.relay_on);
            t += S;
        }
        assert!(h.terms().i <= 0.01, "integral stayed wound up: {}", h.terms().i);
        // Fast cooldown from 205 F -> 185 F (still >10 F above 172 F): must not fire.
        for step in 0..120 {
            let temp = crate::thermistor::degrees_f_to_c(205.0 - step as f32 * (20.0 / 120.0));
            let d = h.step(HeaterInputs { set_temp_c: Some(set), ..cooking(temp, t) });
            assert!(!d.relay_on, "fired relay while cooling at step {step}, duty={}", h.duty());
            t += S;
        }
    }
}
