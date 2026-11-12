use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;

use crate::DoorState;
use embassy_time::Timer;
use esp_hal::gpio::{AnyPin, Input, InputConfig, Pull};

pub static LID_STATE_SIGNAL: Signal<CriticalSectionRawMutex, DoorState> = Signal::new();

pub struct LidSwitch<'a> {
    pin: Input<'a>,
}

impl<'a> LidSwitch<'a> {
    pub fn new(pin: AnyPin<'a>) -> Self {
        LidSwitch { pin: Input::new(pin, InputConfig::default().with_pull(Pull::None)) }
    }
}

#[embassy_executor::task]
pub async fn lid_switch_task(mut switch: LidSwitch<'static>) {
    LID_STATE_SIGNAL.signal(if switch.pin.is_high() {
        DoorState::Open
    } else {
        DoorState::Closed
    });
    loop {
        switch.pin.wait_for_any_edge().await;
        Timer::after_millis(10).await; // Wait 10ms before capturing state to allow switch to settle
        LID_STATE_SIGNAL.signal(if switch.pin.is_high() {
            DoorState::Open
        } else {
            DoorState::Closed
        });
    }
}
