use esp_hal::gpio::AnyPin;
use esp_hal::{pcnt, peripherals};
use esp_hal::time::Duration;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use core::cell::RefCell;
use esp_hal::ram;

enum EncoderValue {
    Int {
        min: i16,
        max: i16,
        value: i16,
    },
    Time {
        min: Duration,
        max: Duration,
        value: Duration
    }
}

static ENCODER_STATE: Mutex<CriticalSectionRawMutex, RefCell<Option<(pcnt::unit::Unit<'static, 0>, EncoderValue)>>> = Mutex::new(RefCell::new(None));

pub fn init(pcnt_peripheral: peripherals::PCNT<'static>, pin_a: AnyPin, pin_b: AnyPin) {
    // Initialize Pulse Counter (PCNT) unit with limits and filter settings
    let mut pcnt = pcnt::Pcnt::new(pcnt_peripheral);
    pcnt.set_interrupt_handler(interrupt_handler);
    let encoder_pcnt_unit = pcnt.unit0;

    // Configure counter range
    encoder_pcnt_unit.set_low_limit(None).unwrap();
    encoder_pcnt_unit.set_high_limit(None).unwrap();
    encoder_pcnt_unit.set_threshold0(Some(-2));
    encoder_pcnt_unit.set_threshold1(Some(2));
    encoder_pcnt_unit.set_filter(Some(800)).unwrap(); // 800 cycle debounce period

    // Set up channels with control and edge signals
    let ch0: &pcnt::channel::Channel<'_, 0, 0> = &encoder_pcnt_unit.channel0;
    ch0.set_ctrl_signal(pin_a);
    ch0.set_edge_signal(pin_b);
    ch0.set_ctrl_mode(pcnt::channel::CtrlMode::Reverse, pcnt::channel::CtrlMode::Keep);
    ch0.set_input_mode(pcnt::channel::EdgeMode::Increment, pcnt::channel::EdgeMode::Decrement);

    // Clear counter and enable interrupt
    encoder_pcnt_unit.resume();
    encoder_pcnt_unit.clear();
    encoder_pcnt_unit.reset_interrupt();
    encoder_pcnt_unit.listen();

    // Initialize the state before enabling interrupts
    ENCODER_STATE.lock(|u| u.replace(Some((encoder_pcnt_unit, EncoderValue::Int { min: 0, max: 0, value: 0 }))));
}

pub fn configure_int(min: i16, max: i16, initial: i16) {
    ENCODER_STATE.lock(|u| {
        if let Some((_, value)) = u.borrow_mut().as_mut() {
            *value = EncoderValue::Int {min, max, value: initial};
        }
    });
}

pub fn get_value_int() -> Option<i16> {
    ENCODER_STATE.lock(|u| {
        match u.borrow().as_ref() {
            Some ((_, value)) => match value {
                EncoderValue::Int {min:_, max:_, value} => Some(value.clone()),
                _ => None
            },
            None => None
        }
    })
}

pub fn configure_time(min: Duration, max: Duration, initial: Duration) {
    ENCODER_STATE.lock(|u| {
        if let Some((_, value)) = u.borrow_mut().as_mut() {
            *value = EncoderValue::Time {min, max, value: initial};
        }
    });
}

pub fn get_value_time() -> Option<Duration> {
    ENCODER_STATE.lock(|u| {
        match u.borrow().as_ref() {
            Some ((_, value)) => match value {
                EncoderValue::Time {min:_, max:_, value} => Some(value.clone()),
                _ => None
            },
            None => None
        }
    })
}

#[esp_hal::handler]
#[ram]
fn interrupt_handler() {
    ENCODER_STATE.lock(|unit| {
        if let Some((encoder_unit, value)) = unit.borrow_mut().as_mut() {
            if encoder_unit.interrupt_is_set() {
                let events = encoder_unit.events();
                if events.threshold0 | events.threshold1 {
                    let mut change = encoder_unit.value();
                    change = if change < 0 {change - 1} else {change} / 2;

                    encoder_unit.clear();

                    match value {
                        EncoderValue::Int {min, max, value: cur_value} => {
                            if (*cur_value + change) < *min {
                                *cur_value = *min;
                            } else if (*cur_value + change) > *max {
                                *cur_value = *max;
                            } else {
                                *cur_value = *cur_value + change;
                            }
                        }
                        EncoderValue::Time {min, max, value: cur_value} => {
                            let change_dur = Duration::from_minutes(if change < 0 {(change * -1) as u64} else {change as u64});
                            let new_val = if change < 0 {
                                cur_value.saturating_sub(change_dur)
                            } else {
                                cur_value.saturating_add(change_dur)
                            };
                            if new_val < *min {
                                *cur_value = *min;
                            } else if new_val > *max {
                                *cur_value = *max;
                            } else {
                                *cur_value = new_val;
                            }
                        }
                    }
                }
                encoder_unit.reset_interrupt();
            }
        }
    });
}