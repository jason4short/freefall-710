use core::cell::RefCell;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::{Channel, Sender};
use embassy_time::{Duration, Instant};
use esp_hal::gpio::AnyPin;
use esp_hal::pcnt::{Pcnt, channel as pcnt_channel};
use esp_hal::ram;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

#[derive(Clone, Debug)]
pub enum EncoderEventType {
    Up,
    Down,
}

// Ratio of encoder IIR filter
// With a value of 3, newest sample is given 1/3 weight
const ENCODER_IIR_RATIO: u32 = 3;

// Encoder rate filter resets if there is no increment for longer than this duration
const ENCODER_FILTER_TIMEOUT: Duration = Duration::from_millis(400);

#[derive(Clone, Debug)]
pub struct EncoderEvent {
    pub event_type: EncoderEventType,
    pub interval: Duration,
}

/// Net knob detents since boot (+ = Up). Read by the 710 bench log.
pub static ENCODER_DETENTS: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);

pub static ENCODER_CHANNEL: Channel<CriticalSectionRawMutex, EncoderEvent, 2> = Channel::new();

pub struct Encoder<'a> {
    pcnt: Pcnt<'a>,
    last_increment_time: Instant,
    increment_interval: Duration,
    sender: Sender<'a, CriticalSectionRawMutex, EncoderEvent, 2>,
}

static ENCODER_PERIPH: Mutex<CriticalSectionRawMutex, RefCell<Option<Encoder>>> =
    Mutex::new(RefCell::new(None));

impl<'a> Encoder<'a> {
    pub fn new(
        pcnt_peripheral: esp_hal::peripherals::PCNT<'a>,
        pin_a: AnyPin,
        pin_b: AnyPin,
    ) -> Self {
        // Initialize Pulse Counter (PCNT) unit with limits and filter settings
        let pcnt = Pcnt::new(pcnt_peripheral);

        // Configure counter range
        pcnt.unit0.set_low_limit(None).unwrap();
        pcnt.unit0.set_high_limit(None).unwrap();
        pcnt.unit0.set_threshold0(Some(-2));
        pcnt.unit0.set_threshold1(Some(2));
        pcnt.unit0.set_filter(Some(1023)).unwrap();

        // Set up channel 0 to use input pins
        pcnt.unit0.channel0.set_ctrl_signal(pin_a);
        pcnt.unit0.channel0.set_edge_signal(pin_b);
        pcnt.unit0.channel0.set_ctrl_mode(
            pcnt_channel::CtrlMode::Reverse,
            pcnt_channel::CtrlMode::Keep,
        );
        pcnt.unit0.channel0.set_input_mode(
            pcnt_channel::EdgeMode::Increment,
            pcnt_channel::EdgeMode::Decrement,
        );

        Encoder {
            pcnt,
            last_increment_time: Instant::now(),
            increment_interval: ENCODER_FILTER_TIMEOUT,
            sender: ENCODER_CHANNEL.sender(),
        }
    }
}

impl Encoder<'static> {
    pub fn enable_interrupt(mut self) {
        // Clear counter and enable interrupt
        self.pcnt.set_interrupt_handler(interrupt_handler);
        self.pcnt.unit0.resume();
        self.pcnt.unit0.clear();
        self.pcnt.unit0.reset_interrupt();

        ENCODER_PERIPH.lock(|periph| {
            periph.replace(Some(self));
            periph.borrow().as_ref().unwrap().pcnt.unit0.listen();
        });
    }

    pub fn disable_interrupt() -> Option<Self> {
        ENCODER_PERIPH.lock(|periph| periph.replace_with(|_| None))
    }
}

#[esp_hal::handler]
#[ram]
fn interrupt_handler() {
    ENCODER_PERIPH.lock(|unit| {
        if let Some(periph) = unit.borrow_mut().as_mut()
            && periph.pcnt.unit0.interrupt_is_set()
        {
            let events = periph.pcnt.unit0.events();
            if events.threshold0 | events.threshold1 {
                let cnt_value = periph.pcnt.unit0.value();
                if (cnt_value == 2) || (cnt_value == -2) {
                    let now = Instant::now();
                    let new_interval = now - periph.last_increment_time;
                    if new_interval > ENCODER_FILTER_TIMEOUT {
                        periph.increment_interval = new_interval;
                    } else {
                        periph.increment_interval = (new_interval
                            + (periph.increment_interval * (ENCODER_IIR_RATIO - 1)))
                            / ENCODER_IIR_RATIO;
                    };
                    periph.last_increment_time = now;

                    ENCODER_DETENTS.fetch_add(
                        if cnt_value == 2 { 1 } else { -1 },
                        core::sync::atomic::Ordering::Relaxed,
                    );
                    _ = periph.sender.try_send(EncoderEvent {
                        event_type: if cnt_value == 2 {
                            EncoderEventType::Up
                        } else {
                            EncoderEventType::Down
                        },
                        interval: periph.increment_interval,
                    });
                    periph.pcnt.unit0.clear();
                }
            }
            periph.pcnt.unit0.reset_interrupt();
        }
    });
}
