#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CpuClock {
    #[default]
    _80MHz,
    _160MHz,
    _240MHz,
}

impl CpuClock {
    pub const fn max() -> Self {
        Self::_240MHz
    }
}
