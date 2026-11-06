//! Model of fire in the grill, fed air by the controller's fan.
//!
//! The fan accelerates the temperature, the fire's burning down decelerates
//! it, and a drag on the rate of change damps it:
//!
//! ```text
//! acceleration = (heating_c_per_s * fan_duty - burn_down_c_per_s - rate) / response
//! ```
//!
//! So with the fan steady, the rate of change settles where the drag
//! balances the rest, at `heating_c_per_s * fan_duty - burn_down_c_per_s`,
//! taking about `response` to get there. With the fan off the temperature
//! falls linearly, down to ambient, and the fire holds its temperature,
//! whatever it is, at a fan duty of `burn_down_c_per_s / heating_c_per_s`.

use embassy_time::{Duration, Instant};

/// Configuration of a [`FireModel`]: how the fire responds to the fan.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FireConfig {
    heating_c_per_s: f32,
    burn_down_c_per_s: f32,
    response: Duration,
    ambient_c: f32,
}

impl Default for FireConfig {
    /// A fire holding its temperature at 10% fan: rising at up to 0.09 C/s
    /// (about 15 minutes from 25 C to 225 F) at full fan, and falling at
    /// 0.01 C/s (0.6 C a minute) with the fan off.
    fn default() -> Self {
        Self::new(0.1, 0.01, Duration::from_secs(60), 25.0)
    }
}

impl FireConfig {
    /// A fire accelerating at
    /// `(heating_c_per_s * fan_duty - burn_down_c_per_s - rate) / response`,
    /// which can't cool below `ambient_c`. `response` should be well above
    /// the time between advances (100 ms on the board).
    pub fn new(
        heating_c_per_s: f32,
        burn_down_c_per_s: f32,
        response: Duration,
        ambient_c: f32,
    ) -> Self {
        assert!(heating_c_per_s > 0.0, "heating must be above 0");
        assert!(burn_down_c_per_s >= 0.0, "burn-down must not be negative");
        assert!(response > Duration::from_ticks(0), "response must be above 0");
        Self { heating_c_per_s, burn_down_c_per_s, response, ambient_c }
    }

    /// Rate full fan drives the temperature's rate of change towards, before
    /// burn-down.
    pub fn heating_c_per_s(&self) -> f32 {
        self.heating_c_per_s
    }

    /// Rate the fire's burning down drives the temperature's rate of change
    /// towards with the fan off.
    pub fn burn_down_c_per_s(&self) -> f32 {
        self.burn_down_c_per_s
    }

    /// Time constant of the drag on the rate of change: about how long the
    /// rate takes to settle after the fan changes.
    pub fn response(&self) -> Duration {
        self.response
    }

    /// Temperature the fire can't cool below.
    pub fn ambient_c(&self) -> f32 {
        self.ambient_c
    }

    /// Fan duty, 0.0 to 1.0, that holds the temperature steady.
    pub fn holding_duty(&self) -> f32 {
        self.burn_down_c_per_s / self.heating_c_per_s
    }
}

/// Model of a burning fire: its state, advanced as the fan blows.
#[derive(Debug, Clone)]
pub struct FireModel {
    config: FireConfig,
    temp_c: f32,
    rate_c_per_s: f32,
    /// When the fire was last advanced to, `None` until it first is.
    advanced_to: Option<Instant>,
}

impl FireModel {
    /// A fire at `temp_c`, holding steady.
    pub fn new(config: FireConfig, temp_c: f32) -> Self {
        Self { config, temp_c, rate_c_per_s: 0.0, advanced_to: None }
    }

    pub fn config(&self) -> FireConfig {
        self.config
    }

    /// Changes how the fire responds, from now on. It carries on from its
    /// temperature and rate of change.
    pub fn set_config(&mut self, config: FireConfig) {
        self.config = config;
    }

    pub fn temp_c(&self) -> f32 {
        self.temp_c
    }

    /// Rate the temperature is changing at.
    pub fn rate_c_per_s(&self) -> f32 {
        self.rate_c_per_s
    }

    /// Moves the fire to `temp_c`, holding steady there.
    pub fn set_temp_c(&mut self, temp_c: f32) {
        self.temp_c = temp_c;
        self.rate_c_per_s = 0.0;
    }

    /// Burns from when it was last advanced to `now`, with the fan at
    /// `fan_duty` (0.0 to 1.0) all the while. The first call only notes the
    /// time. Call it often: the fan is taken as steady between calls.
    pub fn advance(&mut self, now: Instant, fan_duty: f32) {
        let Some(advanced_to) = self.advanced_to.replace(now) else {
            return;
        };
        let dt_s = now.saturating_duration_since(advanced_to).as_micros() as f32 / 1e6;
        let config = &self.config;
        let response_s = config.response.as_micros() as f32 / 1e6;
        let fan = config.heating_c_per_s * fan_duty.clamp(0.0, 1.0);
        let burn_down = config.burn_down_c_per_s;
        let drag = self.rate_c_per_s;
        let acceleration = (fan - burn_down - drag) / response_s;
        self.rate_c_per_s += acceleration * dt_s;
        self.temp_c += self.rate_c_per_s * dt_s;
        if self.temp_c < config.ambient_c {
            self.temp_c = config.ambient_c;
            self.rate_c_per_s = self.rate_c_per_s.max(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `fire` for `seconds` at `duty`, in 100 ms steps.
    fn burn(fire: &mut FireModel, start: &mut Instant, seconds: u64, duty: f32) {
        for _ in 0..seconds * 10 {
            *start += Duration::from_millis(100);
            fire.advance(*start, duty);
        }
    }

    #[test]
    fn holds_at_the_holding_duty() {
        let config = FireConfig::default();
        let holding_duty = config.holding_duty();
        assert!((0.08..=0.12).contains(&holding_duty));
        let mut fire = FireModel::new(config, 200.0);
        let mut now = Instant::from_secs(0);
        fire.advance(now, 0.0);
        burn(&mut fire, &mut now, 600, holding_duty);
        assert!((fire.temp_c() - 200.0).abs() < 0.01, "{}", fire.temp_c());
    }

    #[test]
    fn full_fan_takes_about_15_minutes_to_225_f() {
        let mut fire = FireModel::new(FireConfig::default(), 25.0);
        let mut now = Instant::from_secs(0);
        fire.advance(now, 1.0);
        let mut seconds = 0;
        while fire.temp_c() < (225.0 - 32.0) * 5.0 / 9.0 {
            burn(&mut fire, &mut now, 1, 1.0);
            seconds += 1;
        }
        assert!((13 * 60..=17 * 60).contains(&seconds), "took {seconds} s");
    }

    #[test]
    fn fan_heats_and_burn_down_cools_to_ambient() {
        let config = FireConfig::default();
        let mut fire = FireModel::new(config, config.ambient_c());
        let mut now = Instant::from_secs(0);
        fire.advance(now, 0.0);

        // Long enough for the rate of change to settle after the fan changes.
        let settle_s = 10 * config.response().as_secs();

        // Full fan accelerates the fire, until it rises at its settled rate.
        burn(&mut fire, &mut now, settle_s, 1.0);
        let settled_rise = config.heating_c_per_s() - config.burn_down_c_per_s();
        assert!(
            (fire.rate_c_per_s() - settled_rise).abs() < 0.01 * settled_rise,
            "rising at {} C/s",
            fire.rate_c_per_s()
        );

        // Fan off, it coasts up a while, then falls linearly.
        burn(&mut fire, &mut now, settle_s, 0.0);
        let falling = fire.temp_c();
        burn(&mut fire, &mut now, 60, 0.0);
        let fallen = fire.temp_c();
        assert!((falling - fallen - 60.0 * config.burn_down_c_per_s()).abs() < 0.01);

        // Down to ambient, and no further.
        burn(&mut fire, &mut now, 10_000, 0.0);
        assert_eq!(fire.temp_c(), config.ambient_c());
    }
}
