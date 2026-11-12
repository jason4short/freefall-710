//! `esp_hal::time`, reading the simulated clock.

use core::ops::{Add, AddAssign, Div, Mul, Sub, SubAssign};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Duration(u64);

impl Duration {
    pub const ZERO: Self = Self(0);
    pub const MAX: Self = Self(u64::MAX);

    pub const fn from_micros(us: u64) -> Self {
        Self(us)
    }
    pub const fn from_millis(ms: u64) -> Self {
        Self(ms * 1_000)
    }
    pub const fn from_secs(s: u64) -> Self {
        Self(s * 1_000_000)
    }
    pub const fn from_minutes(m: u64) -> Self {
        Self(m * 60_000_000)
    }
    pub const fn from_hours(h: u64) -> Self {
        Self(h * 3_600_000_000)
    }
    pub const fn as_micros(&self) -> u64 {
        self.0
    }
    pub const fn as_millis(&self) -> u64 {
        self.0 / 1_000
    }
    pub const fn as_secs(&self) -> u64 {
        self.0 / 1_000_000
    }
    pub const fn as_minutes(&self) -> u64 {
        self.0 / 60_000_000
    }
    pub const fn as_hours(&self) -> u64 {
        self.0 / 3_600_000_000
    }
    pub const fn saturating_add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }
    pub const fn saturating_sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }
}

// As in the real crate (via fugit), these panic on overflow in every build
// profile, not only where overflow checks are on.
impl Add for Duration {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self(self.0.checked_add(rhs.0).expect("Add failed!"))
    }
}
impl AddAssign for Duration {
    fn add_assign(&mut self, rhs: Self) {
        *self = *self + rhs;
    }
}
impl Sub for Duration {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0.checked_sub(rhs.0).expect("Sub failed! Other > self"))
    }
}
impl SubAssign for Duration {
    fn sub_assign(&mut self, rhs: Self) {
        *self = *self - rhs;
    }
}
impl Mul<u32> for Duration {
    type Output = Self;
    fn mul(self, rhs: u32) -> Self {
        Self(self.0 * rhs as u64)
    }
}
impl Div<u32> for Duration {
    type Output = Self;
    fn div(self, rhs: u32) -> Self {
        Self(self.0 / rhs as u64)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Instant(u64);

impl Instant {
    pub const EPOCH: Self = Self(0);

    pub fn now() -> Self {
        Self(embassy_time::Instant::now().as_micros())
    }
    pub fn duration_since_epoch(&self) -> Duration {
        Duration(self.0)
    }
    pub fn elapsed(&self) -> Duration {
        Self::now() - *self
    }
}

impl Sub for Instant {
    type Output = Duration;
    // The real crate wraps here instead of panicking.
    fn sub(self, rhs: Self) -> Duration {
        Duration(self.0.wrapping_sub(rhs.0))
    }
}
impl Add<Duration> for Instant {
    type Output = Self;
    fn add(self, rhs: Duration) -> Self {
        Self(self.0 + rhs.0)
    }
}
impl AddAssign<Duration> for Instant {
    fn add_assign(&mut self, rhs: Duration) {
        self.0 += rhs.0;
    }
}
impl Sub<Duration> for Instant {
    type Output = Self;
    fn sub(self, rhs: Duration) -> Self {
        Self(self.0 - rhs.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rate(u32);

impl Rate {
    pub const fn from_hz(hz: u32) -> Self {
        Self(hz)
    }
    pub const fn from_khz(khz: u32) -> Self {
        Self(khz * 1_000)
    }
    pub const fn from_mhz(mhz: u32) -> Self {
        Self(mhz * 1_000_000)
    }
    pub const fn as_hz(&self) -> u32 {
        self.0
    }
    pub const fn as_khz(&self) -> u32 {
        self.0 / 1_000
    }
    pub const fn as_mhz(&self) -> u32 {
        self.0 / 1_000_000
    }
}
