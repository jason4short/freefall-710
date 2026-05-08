use embassy_sync::pubsub::DynSubscriber;
use embassy_futures::select::{select, select3, Either, Either3};
use embassy_time::Timer;
use esp_hal::time::Duration as HalDuration;

use crate::{adc::{self, Button, ButtonEventType}, device_state::DeviceState, encoder::{self, EncoderEventType}, lcd};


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
                    } else if let Some(first_enabled_probe) = device_state.meat_probe_set_temp.iter().position(|p| p.is_some()) {
                        UIIdleState::MPTemp(first_enabled_probe as u8 + 1)
                    } else {
                        UIIdleState::Temp
                    }
                },
                UIIdleState::Timer => {
                    if let Some(first_enabled_probe) = device_state.meat_probe_set_temp.iter().position(|p| p.is_some()) {
                        UIIdleState::MPTemp(first_enabled_probe as u8 + 1)
                    } else {
                        UIIdleState::Temp
                    }
                },
                UIIdleState::MPTemp(probe) => {
                    if let Some(next_enabled_probe_offset) = device_state.meat_probe_set_temp[probe as usize-1..4].iter().position(|p| p.is_some()) {
                        UIIdleState::MPTemp(next_enabled_probe_offset as u8 + probe)
                    } else {
                        UIIdleState::Temp
                    }
                }
            },
            EncoderEventType::Down => match self {
                UIIdleState::Temp => {
                    if let Some(last_enabled_probe_offset) = device_state.meat_probe_set_temp.iter().rev().position(|p| p.is_some()) {
                        UIIdleState::MPTemp((3 - last_enabled_probe_offset as u8) + 1)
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
                    if let Some(next_enabled_probe_offset) = device_state.meat_probe_set_temp[0..probe as usize].iter().rev().position(|p| p.is_some()) {
                        UIIdleState::MPTemp(probe - next_enabled_probe_offset as u8)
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
    pub selected_char: u8,
    pub button_subscriber: DynSubscriber<'a, adc::ButtonEvent>,
    pub encoder_subscriber: DynSubscriber<'a, encoder::EncoderEvent>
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
            selected_char: 0,
            button_subscriber: adc::BUTTON_CHANNEL.dyn_subscriber().unwrap(),
            encoder_subscriber: encoder::ENCODER_CHANNEL.dyn_subscriber().unwrap()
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
                        disp.set_characters_number(self.device_state.current_temp, false, [false; 4]);
                        disp.characters[3] = ('°', lcd::SegmentState::On);

                    },
                    UIIdleState::Timer => {
                        disp.set_time(lcd::SegmentState::On);
                        let time_remaining = self.device_state.timer_duration.unwrap() - self.device_state.timer_elapsed.unwrap();
                        disp.set_characters_time(time_remaining.as_hours() as u8, time_remaining.as_minutes() as u8, false, lcd::SegmentState::On, [false; 4]);
                    },
                    UIIdleState::MPTemp(probe) => {
                        disp.set_meat_probe(probe - 1, lcd::SegmentState::On);
                        disp.set_characters_number(self.device_state.meat_probe_temp[probe as usize - 1].unwrap_or(9999), false, [false; 4]);
                        disp.characters[3] = ('°', lcd::SegmentState::On);
                    }
                },
                UIOnState::SetTemp => {
                    disp.set_temp(lcd::SegmentState::Blink);
                    let mut blink_char = [false; 4];
                    blink_char[self.selected_char as usize] = true;
                    disp.set_characters_number(self.set_temp_cur, false, blink_char);
                    disp.characters[3] = ('°', lcd::SegmentState::On);
                },
                UIOnState::SetTimer => {
                    disp.set_time(lcd::SegmentState::Blink);
                    let mut blink_char = [false; 4];
                    blink_char[self.selected_char as usize] = true;
                    disp.set_characters_time(self.set_timer_cur.as_hours() as u8, self.set_timer_cur.as_minutes() as u8, false, lcd::SegmentState::Blink, blink_char);
                },
                UIOnState::SetMPTemp(probe) => {
                    disp.set_meat_probe(probe - 1, lcd::SegmentState::Blink);
                    let mut blink_char = [false; 4];
                    blink_char[self.selected_char as usize] = true;
                    disp.set_characters_number(self.set_mp_cur[probe as usize - 1], false, blink_char);
                    disp.characters[3] = ('°', lcd::SegmentState::On);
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
        let button_event = state.button_subscriber.next_message_pure().await;
        if (button_event.event_type == ButtonEventType::Hold) && (button_event.button == Button::Enter) {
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
    while (state.power_state == UIPowerState::On) && (state.on_state == UIOnState::Idle) {
        let event = select3(
            state.button_subscriber.next_message_pure(),
            state.encoder_subscriber.next_message_pure(),
            Timer::after_secs(10)
        ).await;

        match event {
            Either3::First(button_event) => {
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
                    state.set_temp_cur = state.device_state.current_temp;
                } else if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::MeatProbe) {
                    state.on_state = UIOnState::SetMPTemp(1);
                    state.set_mp_cur[0] = state.device_state.meat_probe_temp[0].unwrap();
                }
            },
            Either3::Second(encoder_event) => {
                state.idle_state = state.idle_state.next_state(&state.device_state, encoder_event.event_type);
            },
            Either3::Third(()) => {
                state.idle_state = state.idle_state.next_state(&state.device_state, EncoderEventType::Up);
            }
        }

        lcd::DISPLAY_STATE.signal(state.to_display_state());
    }
    state   
}

async fn ui_on_state_set_timer<'a>(mut state: UIState<'a>) -> UIState<'a> {
    while (state.power_state == UIPowerState::On) && (state.on_state == UIOnState::SetTimer) {
        let event = select(
            state.button_subscriber.next_message_pure(),
            state.encoder_subscriber.next_message_pure(),
        ).await;

        match event {
            Either::First(button_event) => {
                if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Enter) {
                    // Set timer
                    state.on_state = UIOnState::Idle;
                } else if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Timer) {
                    state.on_state = UIOnState::Idle;
                } else if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Connect) {
                    state.selected_char = (state.selected_char + 1) % 4;
                }
            },
            Either::Second(encoder_event) => {
                let change = match state.selected_char {
                        3 => HalDuration::from_hours(10),
                        2 => HalDuration::from_hours(1),
                        1 => HalDuration::from_minutes(10),
                        _ => HalDuration::from_minutes(1),
                };
                state.set_timer_cur = match encoder_event.event_type {
                    EncoderEventType::Up => state.set_timer_cur + change,
                    EncoderEventType::Down => state.set_timer_cur - change
                };

                if state.set_timer_cur > (HalDuration::from_hours(99) + HalDuration::from_minutes(59)) {
                    state.set_timer_cur = HalDuration::from_hours(99) + HalDuration::from_minutes(59);
                }
            }
        }

        lcd::DISPLAY_STATE.signal(state.to_display_state());
    }
    state   
}

async fn ui_on_state_set_temp<'a>(mut state: UIState<'a>) -> UIState<'a> {
    while (state.power_state == UIPowerState::On) && (state.on_state == UIOnState::SetTimer) {
        let event = select(
            state.button_subscriber.next_message_pure(),
            state.encoder_subscriber.next_message_pure(),
        ).await;

        match event {
            Either::First(button_event) => {
                if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Enter) {
                    // Set temp
                    state.on_state = UIOnState::Idle;
                } else if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Temp) {
                    state.on_state = UIOnState::Idle;
                } else if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Connect) {
                    state.selected_char = (state.selected_char + 1) % 3;
                }
            },
            Either::Second(encoder_event) => {
                state.set_temp_cur = (state.set_temp_cur as i16 +
                    match state.selected_char { 2 => 100, 1 => 10, _ => 1 } *
                    match encoder_event.event_type { EncoderEventType::Up => 1, EncoderEventType::Down => -1 }
                ).min(800).max(0) as u16;
            }
        }

        lcd::DISPLAY_STATE.signal(state.to_display_state());
    }
    state   
}

async fn ui_on_state_set_mp_temp<'a>(mut state: UIState<'a>, probe: u8) -> UIState<'a> {
    while (state.power_state == UIPowerState::On) && (state.on_state == UIOnState::SetTimer) {
        let event = select(
            state.button_subscriber.next_message_pure(),
            state.encoder_subscriber.next_message_pure(),
        ).await;

        match event {
            Either::First(button_event) => {
                if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Enter) {
                    // Set timer
                    state.on_state = UIOnState::Idle;
                } else if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Temp) {
                    if probe == 4 {
                        state.on_state = UIOnState::Idle;
                    } else {
                        state.on_state = UIOnState::SetMPTemp(probe + 1);
                        state.set_mp_cur[probe as usize] = state.device_state.meat_probe_temp[probe as usize].unwrap();
                    }
                } else if (button_event.event_type == ButtonEventType::Down) && (button_event.button == Button::Connect) {
                    state.selected_char = (state.selected_char + 1) % 3;
                }
            },
            Either::Second(encoder_event) => {
                state.set_mp_cur[probe as usize - 1] = (state.set_mp_cur[probe as usize - 1] as i16 +
                    match state.selected_char { 2 => 100, 1 => 10, _ => 1 } *
                    match encoder_event.event_type { EncoderEventType::Up => 1, EncoderEventType::Down => -1 }
                ).min(800).max(0) as u16;
            }
        }

        lcd::DISPLAY_STATE.signal(state.to_display_state());
    }
    state   
}




