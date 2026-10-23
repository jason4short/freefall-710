use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) static STATE: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);

/// The hardware RNG, replaced by a seeded generator so runs are repeatable.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct Rng;

impl Rng {
    pub fn new() -> Self {
        Self
    }

    pub fn random(&self) -> u32 {
        // xorshift64*
        let mut x = STATE.load(Ordering::Relaxed);
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        STATE.store(x, Ordering::Relaxed);
        (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
    }

    pub fn read(&self, buffer: &mut [u8]) {
        for chunk in buffer.chunks_mut(4) {
            chunk.copy_from_slice(&self.random().to_le_bytes()[..chunk.len()]);
        }
    }
}
