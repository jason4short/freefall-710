//! Heating element control for electric smokers (Masterbuilt 710).
//!
//! The 710 switches its element through a single-pole mechanical relay on the
//! power board (RY1), so control is on/off with a minimum time between
//! switches to protect the relay contacts. Safety trips ignore that minimum
//! and open the relay immediately.
//!
//! The decision logic ([`HeaterLogic`]) is pure and independent of the board,
//! so its safety behaviour is unit tested on the host. [`HeaterRelay`] is the
//! thin driver for the relay pin; the panic handler can force it off.

use esp_hal::gpio::{AnyPin, Level, Output, OutputConfig};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::{error, info};

/// Highest setpoint accepted (275 F, the stock controller's maximum).
pub const MAX_SET_TEMP_C: f32 = 135.0;
/// Lowest setpoint accepted (100 F, the stock controller's minimum).
pub const MIN_SET_TEMP_C: f32 = 37.8;
/// Chamber temperature that latches an over-temperature fault (~300 F).
pub const OVERTEMP_TRIP_C: f32 = 149.0;
/// Turn on when this far below the setpoint.
pub const HYSTERESIS_C: f32 = 1.5;
/// Minimum time between relay switches in normal regulation.
pub const MIN_SWITCH_INTERVAL_MS: u64 = 30_000;
/// A reading older than this counts as no reading.
pub const SENSOR_STALE_MS: u64 = 10_000;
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
    BelowSetpoint,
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
    /// When the current continuous heating run started, and the temperature then.
    heating_since: Option<(u64, f32)>,
}

impl Default for HeaterLogic {
    fn default() -> Self {
        Self::new()
    }
}

impl HeaterLogic {
    pub const fn new() -> Self {
        Self { relay_on: false, last_switch_ms: None, fault: None, heating_since: None }
    }

    pub fn fault(&self) -> Option<HeaterFault> {
        self.fault
    }

    pub fn step(&mut self, i: HeaterInputs) -> HeaterDecision {
        // Turning the smoker off is the only way to clear a latched fault.
        if !i.power_on {
            self.fault = None;
            return self.force(false, HeaterReason::Off, i.now_ms);
        }
        if let Some(f) = self.fault {
            return self.force(false, HeaterReason::Faulted(f), i.now_ms);
        }

        let temp = i
            .chamber
            .filter(|(t, at)| t.is_finite() && i.now_ms.saturating_sub(*at) <= SENSOR_STALE_MS)
            .map(|(t, _)| t);

        // Immediate trips: these never wait for the relay interval.
        let Some(temp) = temp else {
            if self.relay_on {
                return self.trip(HeaterFault::SensorLost, i.now_ms);
            }
            return self.force(false, HeaterReason::NoReading, i.now_ms);
        };
        if temp >= OVERTEMP_TRIP_C {
            return self.trip(HeaterFault::OverTemp, i.now_ms);
        }
        if !i.door_closed {
            return self.force(false, HeaterReason::DoorOpen, i.now_ms);
        }
        let Some(set) = i.set_temp_c.filter(|s| s.is_finite()) else {
            return self.force(false, HeaterReason::NoSetpoint, i.now_ms);
        };
        let set = set.clamp(MIN_SET_TEMP_C, MAX_SET_TEMP_C);

        // Runaway: a full window of continuous heating far below the setpoint
        // with no real rise. Otherwise start a fresh window.
        if let Some((since, start_temp)) = self.heating_since
            && i.now_ms.saturating_sub(since) >= RUNAWAY_WINDOW_MS
        {
            if temp - start_temp < RUNAWAY_MIN_RISE_C && set - temp > RUNAWAY_GAP_C {
                return self.trip(HeaterFault::NoTempRise, i.now_ms);
            }
            self.heating_since = Some((i.now_ms, temp));
        }

        // Regulation: hysteresis band, rate-limited by the relay interval.
        let want = if self.relay_on { temp < set } else { temp < set - HYSTERESIS_C };
        let reason = if want { HeaterReason::BelowSetpoint } else { HeaterReason::AtSetpoint };
        if want == self.relay_on {
            self.track_run(i.now_ms, temp);
            return HeaterDecision { relay_on: self.relay_on, reason };
        }
        let can_switch = self
            .last_switch_ms
            .is_none_or(|t| i.now_ms.saturating_sub(t) >= MIN_SWITCH_INTERVAL_MS);
        if !can_switch {
            self.track_run(i.now_ms, temp);
            return HeaterDecision { relay_on: self.relay_on, reason: HeaterReason::Holding };
        }
        let d = self.force(want, reason, i.now_ms);
        self.track_run(i.now_ms, temp);
        d
    }

    fn track_run(&mut self, now_ms: u64, temp: f32) {
        match (self.relay_on, self.heating_since) {
            (true, None) => self.heating_since = Some((now_ms, temp)),
            (false, Some(_)) => self.heating_since = None,
            _ => {}
        }
    }

    fn trip(&mut self, fault: HeaterFault, now_ms: u64) -> HeaterDecision {
        error!("Heater fault: {fault:?}, relay forced off");
        self.fault = Some(fault);
        self.force(false, HeaterReason::Faulted(fault), now_ms)
    }

    fn force(&mut self, on: bool, reason: HeaterReason, now_ms: u64) -> HeaterDecision {
        if on != self.relay_on {
            self.relay_on = on;
            self.last_switch_ms = Some(now_ms);
        }
        if !on {
            self.heating_since = None;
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

/// Latest chamber reading and when it arrived (ms since boot), written by the ADC
/// task. The heater needs the age, not just the value, to catch a dead sensor.
pub static CHAMBER_SAMPLE: embassy_sync::blocking_mutex::Mutex<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    core::cell::RefCell<Option<(f32, u64)>>,
> = embassy_sync::blocking_mutex::Mutex::new(core::cell::RefCell::new(None));

/// Runs [`HeaterLogic`] once a second and drives the relay. Publishes the relay
/// state through the fan duty signal (0 or 100) so the UI and API show it.
#[cfg(model = "electric_710")]
#[embassy_executor::task]
pub async fn heater_task(relay: &'static mut HeaterRelay<'static>) {
    use embassy_time::{Duration, Instant, Timer};

    let mut logic = HeaterLogic::new();
    let mut last_reason = None;
    if !OUTPUT_ENABLED {
        info!("heater: output disabled in this build (no cfg heater_enable); relay stays off");
    }
    loop {
        Timer::after(Duration::from_secs(1)).await;
        let lid_switch_enable = crate::device_config::DEVICE_CONFIG
            .anon_receiver()
            .try_get()
            .map(|c| c.lid_switch_enable)
            .unwrap_or(true);
        let (power_on, set_temp_c, door_closed) = crate::device_state::DEVICE_STATE_CHANGE
            .anon_receiver()
            .try_get()
            .map_or((false, None, true), |s| {
                (s.power_on, s.set_temp, s.lid_state == crate::DoorState::Closed)
            });
        let decision = logic.step(HeaterInputs {
            power_on,
            set_temp_c,
            chamber: CHAMBER_SAMPLE.lock(|c| *c.borrow()),
            door_closed: door_closed || !lid_switch_enable,
            now_ms: Instant::now().as_millis(),
        });
        relay.set(decision.relay_on);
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
    fn heats_when_cold_and_stops_at_setpoint() {
        let mut h = HeaterLogic::new();
        assert!(h.step(cooking(25.0, 0)).relay_on);
        let d = h.step(cooking(110.0, 60 * S));
        assert_eq!(d, HeaterDecision { relay_on: false, reason: HeaterReason::AtSetpoint });
        // Inside the hysteresis band: stays off.
        assert!(!h.step(cooking(109.0, 120 * S)).relay_on);
        // Below the band: back on.
        assert!(h.step(cooking(108.0, 180 * S)).relay_on);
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
        let d = h.step(cooking(111.0, 10 * S));
        assert_eq!(d, HeaterDecision { relay_on: true, reason: HeaterReason::Holding });
        assert!(!h.step(cooking(111.0, 30 * S)).relay_on);
        let d = h.step(cooking(100.0, 40 * S));
        assert_eq!(d, HeaterDecision { relay_on: false, reason: HeaterReason::Holding });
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
        let mut h = HeaterLogic::new();
        let hot = HeaterInputs { set_temp_c: Some(260.0), ..cooking(136.0, 0) };
        assert!(!h.step(hot).relay_on, "heated above 275 F");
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

    #[freefall_test::test]
    fn lost_or_stale_reading_while_heating_trips() {
        let mut h = HeaterLogic::new();
        assert!(h.step(cooking(25.0, 0)).relay_on);
        let d = h.step(HeaterInputs { chamber: None, ..cooking(25.0, S) });
        assert_eq!(d.reason, HeaterReason::Faulted(HeaterFault::SensorLost));

        let mut h = HeaterLogic::new();
        assert!(h.step(cooking(25.0, 0)).relay_on);
        let stale = HeaterInputs { chamber: Some((25.0, 0)), ..cooking(25.0, SENSOR_STALE_MS + S) };
        assert_eq!(h.step(stale).reason, HeaterReason::Faulted(HeaterFault::SensorLost));

        let mut h = HeaterLogic::new();
        assert!(h.step(cooking(25.0, 0)).relay_on);
        let nan = HeaterInputs { chamber: Some((f32::NAN, S)), ..cooking(25.0, S) };
        assert_eq!(h.step(nan).reason, HeaterReason::Faulted(HeaterFault::SensorLost));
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
            assert!(d.relay_on, "stopped heating at {temp} C: {:?}", d.reason);
            if temp > 100.0 {
                break;
            }
            temp += 0.5;
            t += 10 * S;
        }
    }
}
