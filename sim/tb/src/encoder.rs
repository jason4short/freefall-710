//! A mechanical quadrature encoder: two contacts, A and B, both high at rest
//! (pulled up). One detent is a full cycle of four edges. Turning in the
//! positive direction, B changes first; in the negative direction, A does.
//!
//! Turns are queued and played out over simulated time by the encoder's
//! drive task. Which direction the firmware calls "up" is up to the board's wiring.

use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

use embassy_time::{Duration, Instant, Timer};
use esp_hal::sim::gpio;
use freefall_sim_kernel::Sim;

/// The encoder model.
pub struct QuadratureEncoder {
    /// Pin contact A is wired to.
    pub pin_a: u8,
    /// Pin contact B is wired to.
    pub pin_b: u8,
    /// Time between the four contact edges of a detent.
    pub edge_time: Duration,
    /// Turns waiting to be played: detents, and time per detent.
    turns: VecDeque<(i32, Duration)>,
    /// Whether a turn is being played.
    turning: bool,
    /// Wakes the task when a turn is queued.
    waker: Option<Waker>,
}

impl QuadratureEncoder {
    /// Connects an encoder to `pin_a` and `pin_b`, at rest, and registers its
    /// task with `sim`.
    pub fn new(sim: &mut Sim, pin_a: u8, pin_b: u8) -> Arc<Mutex<Self>> {
        gpio::drive(pin_a, true);
        gpio::drive(pin_b, true);
        let encoder = Arc::new(Mutex::new(Self {
            pin_a,
            pin_b,
            edge_time: Duration::from_millis(2),
            turns: VecDeque::new(),
            turning: false,
            waker: None,
        }));
        sim.register_task(drive(encoder.clone()));
        encoder
    }

    /// Queues a turn of `detents` clicks, positive or negative, one every
    /// `interval` (or every four edge times, if that is longer). It plays
    /// out after any turns already queued
    pub fn turn(&mut self, detents: i32, interval: Duration) {
        self.turns.push_back((detents, interval));
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    /// Whether a turn is being played or waiting to be.
    pub fn is_turning(&self) -> bool {
        self.turning || !self.turns.is_empty()
    }
}

/// Driver task for encoder.
/// Grabs the next instruction from encoder.turns, and then generates the
/// quadrature waveform for the specified number of detents.
async fn drive(encoder: Arc<Mutex<QuadratureEncoder>>) {
    loop {
        let (detents, interval) = poll_fn(|cx| {
            let mut encoder = encoder.lock().unwrap();
            match encoder.turns.pop_front() {
                Some(turn) => {
                    encoder.turning = true;
                    Poll::Ready(turn)
                }
                None => {
                    encoder.turning = false;
                    encoder.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await;

        let (pin_a, pin_b, edge_time) = {
            let encoder = encoder.lock().unwrap();
            (encoder.pin_a, encoder.pin_b, encoder.edge_time)
        };
        // The contact that moves first sets the direction.
        let (first, second) = if detents > 0 {
            (pin_b, pin_a)
        } else {
            (pin_a, pin_b)
        };
        // The interval spaces a turn's detents; the turn is over after its
        // last one, so the next turn can follow straight away.
        let mut previous_start: Option<Instant> = None;
        for _ in 0..detents.unsigned_abs() {
            if let Some(previous_start) = previous_start {
                Timer::at(previous_start + interval.max(edge_time * 4)).await;
            }
            previous_start = Some(Instant::now());
            for (pin, level) in [
                (first, false),
                (second, false),
                (first, true),
                (second, true),
            ] {
                gpio::drive(pin, level);
                Timer::after(edge_time).await;
            }
        }
    }
}
