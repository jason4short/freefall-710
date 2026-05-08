use embassy_sync::channel::DynamicReceiver;
use embassy_sync::watch::DynReceiver;
use embassy_futures::select::{Either, Either4, select, select4};
use embassy_time::{Duration, Instant, Timer};
use esp_hal::time::Duration as HalDuration;

#[allow(unused_imports)] // Allow unused log::info import we don't need to add every time for debugging
use log::info;

use crate::{adc::{self, Button, ButtonEventType}, device_state::{self, DeviceState}, encoder::{self, EncoderEventType, EncoderSpeed}, lcd, thermistor};


#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UIPowerState {
    Off,
    On
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UIOnState {
    Idle,
    SetTimer,
    SetTemp,
    SetMPTemp(u8),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UIIdleState {
    Temp,
    Timer,
    MPTemp(u8),
}

impl UIIdleState {
    pub fn next_state(self, device_state: &DeviceState, event_type: EncoderEventType) -> Self {
        match event_type {
            EncoderEventType::Up => match self {
                UIIdleState::Temp => {
                    if device_state.timer_duration.is_some() {
                        UIIdleState::Timer
                    } else if let Some(first_enabled_probe) = device_state.meat_probe_temp.iter().position(|p| p.is_some()) {
                        UIIdleState::MPTemp(first_enabled_probe as u8)
                    } else {
                        UIIdleState::Temp
                    }
                },
                UIIdleState::Timer => {
                    if let Some(first_enabled_probe) = device_state.meat_probe_temp.iter().position(|p| p.is_some()) {
                        UIIdleState::MPTemp(first_enabled_probe as u8)
                    } else {
                        UIIdleState::Temp
                    }
                },
                UIIdleState::MPTemp(probe) => {
                    if let Some(next_enabled_probe_offset) = device_state.meat_probe_temp[probe as usize + 1..4].iter().position(|p: &Option<f32>| p.is_some()) {
                        UIIdleState::MPTemp(next_enabled_probe_offset as u8 + probe + 1)
                    } else {
                        UIIdleState::Temp
                    }
                }
            },
            EncoderEventType::Down => match self {
                UIIdleState::Temp => {
                    if let Some(last_enabled_probe_offset) = device_state.meat_probe_temp.iter().rev().position(|p| p.is_some()) {
                        UIIdleState::MPTemp(3 - last_enabled_probe_offset as u8)
                    } else if device_state.timer_duration.is_some() {
                        UIIdleState::Timer
                    } else {
                        UIIdleState::Temp
                    }
                },
                UIIdleState::Timer => {
                    UIIdleState::Temp
                },
                UIIdleState::MPTemp(probe) => {
                    if let Some(next_enabled_probe_offset) = device_state.meat_probe_temp[0..probe as usize].iter().rev().position(|p| p.is_some()) {
                        UIIdleState::MPTemp(probe - next_enabled_probe_offset as u8 - 1)
                    } else {
                        UIIdleState::Temp
                    }
                }

            }
        }
    }
}

pub struct UIState<'a> {
    pub power_state: UIPowerState,
    pub on_state: UIOnState,
    pub idle_state: UIIdleState,
    pub device_state: DeviceState,
    pub set_temp_cur: u16,
    pub set_timer_cur: HalDuration,
    pub set_mp_cur: [u16; 4],
    pub button_subscriber: DynamicReceiver<'a, adc::ButtonEvent>,
    pub encoder_subscriber: DynamicReceiver<'a, encoder::EncoderEvent>,
    pub device_state_receiver: DynReceiver<'a, device_state::DeviceState>
}

impl <'a> UIState<'a> {
    pub fn idle() -> Self {
        UIState {
            power_state: UIPowerState::Off,
            on_state: UIOnState::Idle,
            idle_state: UIIdleState::Temp,
            device_state: DeviceState::idle(),
            set_temp_cur: 0,
            set_timer_cur: HalDuration::from_secs(0),
            set_mp_cur: [0; 4],
            button_subscriber: adc::BUTTON_CHANNEL.dyn_receiver(),
            encoder_subscriber: encoder::ENCODER_CHANNEL.dyn_receiver(),
            device_state_receiver: device_state::DEVICE_STATE_CHANGE.dyn_receiver().unwrap(),
        }
    }

    pub fn to_display_state(&self) -> lcd::DisplayState {
        let mut disp = lcd::DisplayState::new();

        if self.power_state == UIPowerState::On {
            disp.backlight = true;

            match self.on_state {
                UIOnState::Idle => match self.idle_state {
                    UIIdleState::Temp => {
                        disp.set_temp(lcd::SegmentState::On);
                        match self.device_state.current_temp {
                            Some (temp) => disp.set_characters_number(thermistor::degrees_c_to_f(temp) as u16, false, [false; 4]),
                            None => disp.set_characters(['E', 'R', 'R', '0'], [true; 4])
                        }
                    },
                    UIIdleState::Timer => {
                        disp.set_time(lcd::SegmentState::On);
                        let time_remaining = self.device_state.timer_duration.unwrap() - self.device_state.timer_elapsed.unwrap();
                        disp.set_characters_time(time_remaining.as_hours() as u8, time_remaining.as_minutes() as u8, false, lcd::SegmentState::On, [false; 4]);
                    },
                    UIIdleState::MPTemp(probe) => {
                        disp.set_meat_probe(probe, lcd::SegmentState::On);
                        match self.device_state.meat_probe_temp[probe as usize] {
                            Some(temp) => disp.set_characters_number(thermistor::degrees_c_to_f(temp) as u16, false, [false; 4]),
                            None => disp.set_characters(['E', 'R', 'R', '1'], [true; 4])
                        };
                    }
                },
                UIOnState::SetTemp => {
                    disp.set_temp(lcd::SegmentState::Blink);
                    disp.set_characters_number(self.set_temp_cur, false, [false; 4]);
                },
                UIOnState::SetTimer => {
                    disp.set_time(lcd::SegmentState::Blink);
                    disp.set_characters_time(
                        self.set_timer_cur.as_hours() as u8,
                        (self.set_timer_cur - HalDuration::from_hours(self.set_timer_cur.as_hours())).as_minutes() as u8,
                        false, lcd::SegmentState::Blink, [false; 4]);
                },
                UIOnState::SetMPTemp(probe) => {
                    disp.set_meat_probe(probe, lcd::SegmentState::Blink);
                    disp.set_characters_number(self.set_mp_cur[probe as usize], false, [false; 4]);
                }
            }
        }

        disp
    }
}

#[embassy_executor::task]
pub async fn ui_task() {
    let mut state = UIState::idle();

    loop {
        state = match state.power_state {
            UIPowerState::Off => ui_power_state_off(state).await,
            UIPowerState::On => ui_power_state_on(state).await
        };
    }
}

async fn ui_power_state_off<'a>(mut state: UIState<'a>) -> UIState<'a> {
    while state.power_state == UIPowerState::Off {
        let button_event = state.button_subscriber.receive().await;
        info!("Got button event: {:?}", button_event);
        if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Enter) {
            state.power_state = UIPowerState::On;
            state.on_state = UIOnState::Idle;
            state.idle_state = UIIdleState::Temp;
        }

        lcd::DISPLAY_STATE.signal(state.to_display_state());
    }
    state
}

async fn ui_power_state_on<'a>(mut state: UIState<'a>) -> UIState<'a> {
    while state.power_state == UIPowerState::On {
        state = match state.on_state {
            UIOnState::Idle => ui_on_state_idle(state).await,
            UIOnState::SetTimer => ui_on_state_set_timer(state).await,
            UIOnState::SetTemp => ui_on_state_set_temp(state).await,
            UIOnState::SetMPTemp(probe) => ui_on_state_set_mp_temp(state, probe).await,
        };
    }
    state
}

async fn ui_on_state_idle<'a>(mut state: UIState<'a>) -> UIState<'a> {
    let mut idle_change_time = Instant::now();

    while (state.power_state == UIPowerState::On) && (state.on_state == UIOnState::Idle) {
        let event = select4(
            state.button_subscriber.receive(),
            state.encoder_subscriber.receive(),
            state.device_state_receiver.changed(),
            Timer::at(idle_change_time + Duration::from_secs(10))
        ).await;

        match event {
            Either4::First(button_event) => {
                if (button_event.event_type == ButtonEventType::Hold) && (button_event.button == Button::Enter) {
                    state.power_state = UIPowerState::Off;
                } else if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Timer) {
                    state.on_state = UIOnState::SetTimer;
                    state.set_timer_cur = if let Some(timer_duration) = state.device_state.timer_duration {
                        timer_duration - state.device_state.timer_elapsed.unwrap()
                    } else {
                        HalDuration::from_minutes(0)
                    };
                } else if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Temp) {
                    state.on_state = UIOnState::SetTemp;
                    state.set_temp_cur = state.device_state.current_temp.unwrap_or(100.0) as u16;
                } else if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::MeatProbe) {
                    if let Some(first_enabled_probe) = state.device_state.meat_probe_temp.iter().position(|p| p.is_some()) {
                        state.on_state = UIOnState::SetMPTemp(first_enabled_probe as u8);
                        state.set_mp_cur[0] = state.device_state.meat_probe_temp[first_enabled_probe].unwrap_or(100.0) as u16;
                    }
                }
            },
            Either4::Second(encoder_event) => {
                state.idle_state = state.idle_state.next_state(&state.device_state, encoder_event.event_type);
                idle_change_time = Instant::now();
            },
            Either4::Third(new_state) => {
                state.device_state = new_state;
                if let UIIdleState::MPTemp(probe) = state.idle_state {
                    if state.device_state.meat_probe_temp[probe as usize].is_none() {
                        state.idle_state = state.idle_state.next_state(&state.device_state, EncoderEventType::Up);
                    }
                }
            },
            Either4::Fourth(()) => {
                state.idle_state = state.idle_state.next_state(&state.device_state, EncoderEventType::Up);
                idle_change_time = Instant::now();
            }
        }

        lcd::DISPLAY_STATE.signal(state.to_display_state());
    }
    state
}

async fn ui_on_state_set_timer<'a>(mut state: UIState<'a>) -> UIState<'a> {
    while (state.power_state == UIPowerState::On) && (state.on_state == UIOnState::SetTimer) {
        let event = select(
            state.button_subscriber.receive(),
            state.encoder_subscriber.receive(),
        ).await;

        match event {
            Either::First(button_event) => {
                if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Enter) {
                    // Set timer
                    state.on_state = UIOnState::Idle;
                } else if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Timer) {
                    state.on_state = UIOnState::Idle;
                }
            },
            Either::Second(encoder_event) => {
                let change = match encoder_event.speed {
                        EncoderSpeed::Fast => HalDuration::from_hours(1),
                        EncoderSpeed::Medium => HalDuration::from_minutes(10),
                        EncoderSpeed::Slow => HalDuration::from_minutes(1),
                };
                state.set_timer_cur = match encoder_event.event_type {
                    EncoderEventType::Up => if (state.set_timer_cur + change) > (HalDuration::from_hours(99) + HalDuration::from_minutes(59)) {
                        HalDuration::from_hours(99) + HalDuration::from_minutes(59)
                    } else {
                        state.set_timer_cur + change
                    },
                    EncoderEventType::Down => if state.set_timer_cur > change {
                        state.set_timer_cur - change
                    } else {
                        HalDuration::from_minutes(0)
                    }
                };
            }
        }

        lcd::DISPLAY_STATE.signal(state.to_display_state());
    }
    state
}

async fn ui_on_state_set_temp<'a>(mut state: UIState<'a>) -> UIState<'a> {
    while (state.power_state == UIPowerState::On) && (state.on_state == UIOnState::SetTemp) {
        let event = select(
            state.button_subscriber.receive(),
            state.encoder_subscriber.receive(),
        ).await;

        match event {
            Either::First(button_event) => {
                if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Enter) {
                    // Set temp
                    state.on_state = UIOnState::Idle;
                } else if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Temp) {
                    state.on_state = UIOnState::Idle;
                }
            },
            Either::Second(encoder_event) => {
                state.set_temp_cur = (state.set_temp_cur as i16 +
                    match encoder_event.speed { EncoderSpeed::Fast => 100, EncoderSpeed::Medium => 10, EncoderSpeed::Slow => 1 } *
                    match encoder_event.event_type { EncoderEventType::Up => 1, EncoderEventType::Down => -1 }
                ).min(800).max(0) as u16;
            }
        }

        lcd::DISPLAY_STATE.signal(state.to_display_state());
    }
    state
}

async fn ui_on_state_set_mp_temp<'a>(mut state: UIState<'a>, probe: u8) -> UIState<'a> {
    while (state.power_state == UIPowerState::On) && state.on_state == UIOnState::SetMPTemp(probe) {
        let event = select(
            state.button_subscriber.receive(),
            state.encoder_subscriber.receive(),
        ).await;

        match event {
            Either::First(button_event) => {
                if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Enter) {
                    state.on_state = UIOnState::Idle;
                } else if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::MeatProbe) {
                    if let Some(next_enabled_probe_offset) = state.device_state.meat_probe_temp[probe as usize + 1..4].iter().position(|p: &Option<f32>| p.is_some()) {
                        state.on_state = UIOnState::SetMPTemp(next_enabled_probe_offset as u8 + probe + 1);
                        state.set_mp_cur[probe as usize] = state.device_state.meat_probe_temp[next_enabled_probe_offset as usize + probe as usize + 1].unwrap() as u16;
                    } else {
                        state.on_state = UIOnState::Idle;
                    }
                }
            },
            Either::Second(encoder_event) => {
                state.set_mp_cur[probe as usize] = (state.set_mp_cur[probe as usize] as i16 +
                    match encoder_event.speed { EncoderSpeed::Fast => 100, EncoderSpeed::Medium => 10, EncoderSpeed::Slow => 1 } *
                    match encoder_event.event_type { EncoderEventType::Up => 1, EncoderEventType::Down => -1 }
                ).min(800).max(0) as u16;
            }
        }

        lcd::DISPLAY_STATE.signal(state.to_display_state());
    }
    state
}




