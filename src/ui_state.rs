use embassy_futures::select::{Either, Either3, Either4, select, select3, select4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::{Channel, DynamicReceiver, DynamicSender};
use embassy_sync::watch::DynReceiver;
use embassy_time::{Duration, Instant, Timer};
use esp_hal::time::{Duration as HalDuration, Instant as HalInstant};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::device_config::TemperatureUnit;
use crate::lid_switch::LidState;
use crate::thermistor::degrees_c_to_f;
use crate::{
    adc::{self, Button, ButtonEventType},
    device_state::{self, DeviceState},
    encoder::{self, EncoderEventType, EncoderSpeed},
    lcd, thermistor,
};
use crate::{buzzer, device_config};

#[derive(Clone)]
pub enum UIDeviceStateUpdate {
    Power(bool),
    SetTemp(Option<f32>),
    SetTime(Option<HalDuration>, HalInstant),
    SetProbeTemp(u8, Option<f32>),
}
pub static UI_DEVICE_STATE_UPDATE: Channel<CriticalSectionRawMutex, UIDeviceStateUpdate, 4> =
    Channel::new();

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UIPowerState {
    Off,
    On,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UIOnState {
    Idle,
    SetTimer,
    SetTemp,
    SetProbeTemp(u8),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UIIdleState {
    Temp,
    Timer,
    ProbeTemp(u8),
}

impl UIIdleState {
    pub fn next_state(self, device_state: &DeviceState, event_type: EncoderEventType) -> Self {
        match event_type {
            EncoderEventType::Up => match self {
                UIIdleState::Timer => UIIdleState::Temp,
                UIIdleState::Temp => {
                    if let Some(first_enabled_probe) =
                        device_state.probe_temp.iter().position(|p| p.is_some())
                    {
                        UIIdleState::ProbeTemp(first_enabled_probe as u8)
                    } else if device_state.timer.is_some() {
                        UIIdleState::Timer
                    } else {
                        UIIdleState::Temp
                    }
                }
                UIIdleState::ProbeTemp(probe) => {
                    if let Some(next_enabled_probe_offset) = device_state.probe_temp
                        [probe as usize + 1..4]
                        .iter()
                        .position(|p: &Option<f32>| p.is_some())
                    {
                        UIIdleState::ProbeTemp(next_enabled_probe_offset as u8 + probe + 1)
                    } else if device_state.timer.is_some() {
                        UIIdleState::Timer
                    } else {
                        UIIdleState::Temp
                    }
                }
            },
            EncoderEventType::Down => match self {
                UIIdleState::Timer => {
                    if let Some(last_enabled_probe_offset) = device_state
                        .probe_temp
                        .iter()
                        .rev()
                        .position(|p| p.is_some())
                    {
                        UIIdleState::ProbeTemp(3 - last_enabled_probe_offset as u8)
                    } else {
                        UIIdleState::Temp
                    }
                }
                UIIdleState::Temp => {
                    if device_state.timer.is_some() {
                        UIIdleState::Timer
                    } else if let Some(last_enabled_probe_offset) = device_state
                        .probe_temp
                        .iter()
                        .rev()
                        .position(|p| p.is_some())
                    {
                        UIIdleState::ProbeTemp(3 - last_enabled_probe_offset as u8)
                    } else {
                        UIIdleState::Temp
                    }
                }
                UIIdleState::ProbeTemp(probe) => {
                    if let Some(next_enabled_probe_offset) = device_state.probe_temp
                        [0..probe as usize]
                        .iter()
                        .rev()
                        .position(|p| p.is_some())
                    {
                        UIIdleState::ProbeTemp(probe - next_enabled_probe_offset as u8 - 1)
                    } else {
                        UIIdleState::Temp
                    }
                }
            },
        }
    }
}

pub struct UIState<'a> {
    power_state: UIPowerState,
    on_state: UIOnState,
    idle_state: UIIdleState,
    device_state: DeviceState,
    set_temp_cur: u16,
    set_timer_cur: HalDuration,
    set_probe_cur: u16,
    timer_alarm_active: bool,
    probe_alarm_active: [bool; 4],
    button_subscriber: DynamicReceiver<'a, adc::ButtonEvent>,
    encoder_subscriber: DynamicReceiver<'a, encoder::EncoderEvent>,
    device_state_receiver: DynReceiver<'a, device_state::DeviceState>,
    device_state_update_sender: DynamicSender<'a, UIDeviceStateUpdate>,
}

impl<'a> UIState<'a> {
    pub fn idle() -> Self {
        UIState {
            power_state: UIPowerState::Off,
            on_state: UIOnState::Idle,
            idle_state: UIIdleState::Temp,
            device_state: DeviceState::idle(),
            set_temp_cur: 0,
            set_timer_cur: HalDuration::from_secs(0),
            set_probe_cur: 0,
            timer_alarm_active: false,
            probe_alarm_active: [false; 4],
            button_subscriber: adc::BUTTON_CHANNEL.dyn_receiver(),
            encoder_subscriber: encoder::ENCODER_CHANNEL.dyn_receiver(),
            device_state_receiver: device_state::DEVICE_STATE_CHANGE.dyn_receiver().unwrap(),
            device_state_update_sender: UI_DEVICE_STATE_UPDATE.dyn_sender(),
        }
    }

    pub fn to_display_state(&self, temp_unit: TemperatureUnit) -> lcd::DisplayState {
        let mut disp = lcd::DisplayState::new();

        if self.power_state == UIPowerState::On {
            disp.backlight = true;

            if self.device_state.lid_state == LidState::Open {
                disp.set_smoke(lcd::SegmentState::On);
            }

            match self.on_state {
                UIOnState::Idle => match self.idle_state {
                    UIIdleState::Temp => {
                        disp.set_temp(lcd::SegmentState::On);
                        match self.device_state.current_temp {
                            Some(temp) => disp.set_characters_number(
                                match temp_unit {
                                    TemperatureUnit::Celsius => temp,
                                    TemperatureUnit::Fahrenheit => thermistor::degrees_c_to_f(temp),
                                } as u16,
                                false,
                                [false; 4],
                            ),
                            None => disp.set_characters(['E', 'R', 'R', '0'], [true; 4]),
                        }
                    }
                    UIIdleState::Timer => {
                        disp.set_time(lcd::SegmentState::On);
                        match self.device_state.timer {
                            Some((dur, start)) => {
                                let time_elapsed = HalInstant::now() - start;
                                if time_elapsed < dur {
                                    let time_remaining = dur - time_elapsed;
                                    disp.set_characters_time(
                                        time_remaining.as_hours() as u8,
                                        (time_remaining
                                            - HalDuration::from_hours(time_remaining.as_hours()))
                                        .as_millis()
                                        .div_ceil(60000)
                                            as u8,
                                        false,
                                        lcd::SegmentState::On,
                                        [false; 4],
                                    );
                                } else {
                                    disp.set_characters_time(
                                        0,
                                        0,
                                        false,
                                        lcd::SegmentState::On,
                                        [false; 4],
                                    );
                                }
                            }
                            None => {
                                disp.set_characters_time(
                                    0,
                                    0,
                                    false,
                                    lcd::SegmentState::On,
                                    [false; 4],
                                );
                            }
                        }
                    }
                    UIIdleState::ProbeTemp(probe) => {
                        disp.set_probe(probe, lcd::SegmentState::On);
                        match self.device_state.probe_temp[probe as usize] {
                            Some(temp) => disp.set_characters_number(
                                match temp_unit {
                                    TemperatureUnit::Celsius => temp,
                                    TemperatureUnit::Fahrenheit => thermistor::degrees_c_to_f(temp),
                                } as u16,
                                false,
                                [false; 4],
                            ),
                            None => disp.set_characters(['E', 'R', 'R', '1'], [true; 4]),
                        };
                    }
                },
                UIOnState::SetTemp => {
                    disp.set_temp(lcd::SegmentState::Blink);
                    disp.set_characters_number(self.set_temp_cur, false, [false; 4]);
                }
                UIOnState::SetTimer => {
                    disp.set_time(lcd::SegmentState::Blink);
                    disp.set_characters_time(
                        self.set_timer_cur.as_hours() as u8,
                        (self.set_timer_cur
                            - HalDuration::from_hours(self.set_timer_cur.as_hours()))
                        .as_minutes() as u8,
                        false,
                        lcd::SegmentState::Blink,
                        [false; 4],
                    );
                }
                UIOnState::SetProbeTemp(probe) => {
                    disp.set_probe(probe, lcd::SegmentState::Blink);
                    disp.set_characters_number(self.set_probe_cur, false, [false; 4]);
                }
            }

            if self.timer_alarm_active {
                disp.set_time(lcd::SegmentState::BlinkFast);
            }
            for (probe, &probe_alarm) in self.probe_alarm_active.iter().enumerate() {
                if probe_alarm {
                    disp.set_probe(probe as u8, lcd::SegmentState::BlinkFast);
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
            UIPowerState::On => ui_power_state_on(state).await,
        };
    }
}

async fn ui_power_state_off<'a>(mut state: UIState<'a>) -> UIState<'a> {
    while state.power_state == UIPowerState::Off {
        let event = select(
            state.button_subscriber.receive(),
            state.device_state_receiver.changed(),
        )
        .await;
        match event {
            Either::First(button_event) => {
                if (button_event.event_type == ButtonEventType::Down)
                    && (button_event.button == Button::Enter)
                {
                    state.power_state = UIPowerState::On;
                    state.on_state = UIOnState::Idle;
                    state.idle_state = UIIdleState::Temp;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::Power(true))
                        .await;
                }
            }
            Either::Second(new_state) => {
                if new_state.power_on {
                    state.power_state = UIPowerState::On;
                    state.on_state = UIOnState::Idle;
                    state.idle_state = UIIdleState::Temp;
                }

                state.device_state = new_state;
            }
        };

        lcd::DISPLAY_STATE.signal(state.to_display_state(TemperatureUnit::Celsius)); // No need to get current temperature unit because display is off
    }
    state
}

async fn ui_power_state_on<'a>(mut state: UIState<'a>) -> UIState<'a> {
    while state.power_state == UIPowerState::On {
        state = match state.on_state {
            UIOnState::Idle => ui_on_state_idle(state).await,
            UIOnState::SetTimer => ui_on_state_set_timer(state).await,
            UIOnState::SetTemp => ui_on_state_set_temp(state).await,
            UIOnState::SetProbeTemp(probe) => ui_on_state_set_probe_temp(state, probe).await,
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
            Timer::at(idle_change_time + Duration::from_secs(10)),
        )
        .await;

        match event {
            Either4::First(button_event) => {
                if (button_event.event_type == ButtonEventType::Hold)
                    && (button_event.button == Button::Enter)
                {
                    state.power_state = UIPowerState::Off;
                    state.timer_alarm_active = false;
                    state.probe_alarm_active = [false; 4];
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::Power(false))
                        .await;
                    buzzer::set_state(false);
                } else if (button_event.event_type == ButtonEventType::Down)
                    && (button_event.button == Button::Enter)
                {
                    if state.timer_alarm_active {
                        if let Some((_, start)) = state.device_state.timer {
                            state
                                .device_state_update_sender
                                .send(UIDeviceStateUpdate::SetTime(None, start))
                                .await;
                        }
                    } else {
                        for (i, &active) in state.probe_alarm_active.iter().enumerate() {
                            if active {
                                state
                                    .device_state_update_sender
                                    .send(UIDeviceStateUpdate::SetProbeTemp(i as u8, None))
                                    .await;
                                break;
                            }
                        }
                    }
                } else if (button_event.event_type == ButtonEventType::Down)
                    && (button_event.button == Button::Timer)
                {
                    state.on_state = UIOnState::SetTimer;
                    state.set_timer_cur = if let Some((dur, start)) = state.device_state.timer {
                        let time_elapsed = HalInstant::now() - start;
                        if time_elapsed < dur {
                            dur - time_elapsed
                        } else {
                            HalDuration::from_minutes(0)
                        }
                    } else {
                        HalDuration::from_minutes(0)
                    };
                } else if (button_event.event_type == ButtonEventType::Down)
                    && (button_event.button == Button::Temp)
                {
                    state.on_state = UIOnState::SetTemp;
                    state.set_temp_cur = match state.device_state.set_temp {
                        Some(temp) => degrees_c_to_f(temp) as u16,
                        None => match device_config::DEVICE_CONFIG
                            .anon_receiver()
                            .try_get()
                            .unwrap()
                            .temp_unit
                        {
                            TemperatureUnit::Fahrenheit => 250,
                            TemperatureUnit::Celsius => 120,
                        },
                    }
                } else if (button_event.event_type == ButtonEventType::Down)
                    && (button_event.button == Button::Probe)
                    && let Some(first_enabled_probe) = state
                        .device_state
                        .probe_temp
                        .iter()
                        .position(|p| p.is_some())
                {
                    state.on_state = UIOnState::SetProbeTemp(first_enabled_probe as u8);
                    let temp_unit = device_config::DEVICE_CONFIG
                        .anon_receiver()
                        .try_get()
                        .unwrap()
                        .temp_unit;
                    if let Some(set_temp) = state.device_state.probe_set_temp[first_enabled_probe] {
                        state.set_probe_cur = match temp_unit {
                            TemperatureUnit::Fahrenheit => degrees_c_to_f(set_temp) as u16,
                            TemperatureUnit::Celsius => set_temp as u16,
                        };
                    } else if let Some(cur_temp) =
                        state.device_state.probe_temp[first_enabled_probe]
                    {
                        state.set_probe_cur = match temp_unit {
                            TemperatureUnit::Fahrenheit => degrees_c_to_f(cur_temp) as u16,
                            TemperatureUnit::Celsius => cur_temp as u16,
                        };
                    } else {
                        state.set_probe_cur = match temp_unit {
                            TemperatureUnit::Fahrenheit => 100,
                            TemperatureUnit::Celsius => 40,
                        };
                    }
                }
            }
            Either4::Second(encoder_event) => {
                state.idle_state = state
                    .idle_state
                    .next_state(&state.device_state, encoder_event.event_type);
                idle_change_time = Instant::now();
            }
            Either4::Third(new_state) => {
                if new_state.lid_state != state.device_state.lid_state {
                    buzzer::beep_once(Duration::from_millis(50));
                }

                let alarm_active =
                    state.probe_alarm_active.iter().any(|&a| a) || state.timer_alarm_active;
                let mut new_alarm_active = false;
                let mut new_probe_alarm_active = [false; 4];
                for (i, (set_temp, cur_temp)) in new_state
                    .probe_set_temp
                    .iter()
                    .zip(new_state.probe_temp.iter())
                    .enumerate()
                    .rev()
                {
                    new_probe_alarm_active[i] = if let (Some(set), Some(cur)) = (set_temp, cur_temp)
                        && cur >= set
                    {
                        state.idle_state = UIIdleState::ProbeTemp(i as u8);
                        new_alarm_active |= true;
                        true
                    } else {
                        false
                    }
                }
                let new_timer_alarm_active = if let Some((timer_dur, timer_start)) = new_state.timer
                    && (HalInstant::now() - timer_start) >= timer_dur
                {
                    state.idle_state = UIIdleState::Timer;
                    new_alarm_active |= true;
                    true
                } else {
                    false
                };

                if new_alarm_active && !alarm_active {
                    buzzer::beep_continuous(Duration::from_millis(500), Duration::from_millis(500));
                } else if !new_alarm_active && alarm_active {
                    buzzer::set_state(false);
                }

                state.device_state = new_state;
                state.timer_alarm_active = new_timer_alarm_active;
                state.probe_alarm_active = new_probe_alarm_active;

                if let UIIdleState::ProbeTemp(probe) = state.idle_state
                    && state.device_state.probe_temp[probe as usize].is_none()
                {
                    state.idle_state = state
                        .idle_state
                        .next_state(&state.device_state, EncoderEventType::Up);
                }
                if state.idle_state == UIIdleState::Timer && state.device_state.timer.is_none() {
                    state.idle_state = state
                        .idle_state
                        .next_state(&state.device_state, EncoderEventType::Up);
                }

                if !new_state.power_on {
                    state.power_state = UIPowerState::Off;
                    state.on_state = UIOnState::Idle;
                    state.idle_state = UIIdleState::Temp;
                    state.timer_alarm_active = false;
                    state.probe_alarm_active = [false; 4];
                    buzzer::set_state(false);
                }
            }
            Either4::Fourth(()) => {
                if !(state.probe_alarm_active.iter().any(|&a| a) || state.timer_alarm_active) {
                    state.idle_state = state
                        .idle_state
                        .next_state(&state.device_state, EncoderEventType::Up);
                }
                idle_change_time = Instant::now();
            }
        }

        lcd::DISPLAY_STATE.signal(
            state.to_display_state(
                device_config::DEVICE_CONFIG
                    .anon_receiver()
                    .try_get()
                    .unwrap()
                    .temp_unit,
            ),
        );
    }
    state
}

async fn ui_on_state_set_timer<'a>(mut state: UIState<'a>) -> UIState<'a> {
    let screen_enter_start = state.device_state.timer.map(|(_, s)| s);

    while (state.power_state == UIPowerState::On) && (state.on_state == UIOnState::SetTimer) {
        let event = select3(
            state.button_subscriber.receive(),
            state.encoder_subscriber.receive(),
            state.device_state_receiver.changed(),
        )
        .await;

        match event {
            Either3::First(button_event) => {
                if (button_event.event_type == ButtonEventType::Hold)
                    && (button_event.button == Button::Enter)
                {
                    state.power_state = UIPowerState::Off;
                    state.timer_alarm_active = false;
                    state.probe_alarm_active = [false; 4];
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::Power(false))
                        .await;
                    buzzer::set_state(false);
                } else if (button_event.event_type == ButtonEventType::Down)
                    && (button_event.button == Button::Enter)
                {
                    state.on_state = UIOnState::Idle;
                    state.idle_state = UIIdleState::Timer;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetTime(
                            Some(state.set_timer_cur),
                            HalInstant::now(),
                        ))
                        .await;
                } else if (button_event.event_type == ButtonEventType::Down)
                    && (button_event.button == Button::Connect)
                {
                    state.on_state = UIOnState::Idle;
                    state.idle_state = UIIdleState::Temp;
                    if let Some(start) = screen_enter_start {
                        state
                            .device_state_update_sender
                            .send(UIDeviceStateUpdate::SetTime(None, start))
                            .await;
                    }
                } else if (button_event.event_type == ButtonEventType::Down)
                    && (button_event.button == Button::Timer)
                {
                    state.on_state = UIOnState::Idle;
                    state.idle_state = if state.device_state.timer.is_some() {
                        UIIdleState::Timer
                    } else {
                        UIIdleState::Temp
                    };
                }
            }
            Either3::Second(encoder_event) => {
                let change = match encoder_event.speed {
                    EncoderSpeed::Fast => HalDuration::from_hours(1),
                    EncoderSpeed::Medium => HalDuration::from_minutes(10),
                    EncoderSpeed::Slow => HalDuration::from_minutes(1),
                };
                state.set_timer_cur = match encoder_event.event_type {
                    EncoderEventType::Up => {
                        if (state.set_timer_cur + change)
                            > (HalDuration::from_hours(99) + HalDuration::from_minutes(59))
                        {
                            HalDuration::from_hours(99) + HalDuration::from_minutes(59)
                        } else {
                            state.set_timer_cur + change
                        }
                    }
                    EncoderEventType::Down => {
                        if state.set_timer_cur > change {
                            state.set_timer_cur - change
                        } else {
                            HalDuration::from_minutes(0)
                        }
                    }
                };
            }
            Either3::Third(new_state) => {
                state.device_state = new_state;
                if !new_state.power_on {
                    state.power_state = UIPowerState::Off;
                    state.on_state = UIOnState::Idle;
                    state.idle_state = UIIdleState::Temp;
                    state.timer_alarm_active = false;
                    state.probe_alarm_active = [false; 4];
                    buzzer::set_state(false);
                }
            }
        }

        lcd::DISPLAY_STATE.signal(state.to_display_state(TemperatureUnit::Celsius));
    }
    state
}

async fn ui_on_state_set_temp<'a>(mut state: UIState<'a>) -> UIState<'a> {
    // Capture current temperature unit on entering set_temp state. If the unit configuration changes, wait
    // unit new temperature is set to start using the unit on the display.
    let temp_unit = device_config::DEVICE_CONFIG
        .anon_receiver()
        .try_get()
        .unwrap()
        .temp_unit;
    while (state.power_state == UIPowerState::On) && (state.on_state == UIOnState::SetTemp) {
        let event = select3(
            state.button_subscriber.receive(),
            state.encoder_subscriber.receive(),
            state.device_state_receiver.changed(),
        )
        .await;

        match event {
            Either3::First(button_event) => {
                if (button_event.event_type == ButtonEventType::Hold)
                    && (button_event.button == Button::Enter)
                {
                    state.power_state = UIPowerState::Off;
                    state.timer_alarm_active = false;
                    state.probe_alarm_active = [false; 4];
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::Power(false))
                        .await;
                    buzzer::set_state(false);
                } else if (button_event.event_type == ButtonEventType::Down)
                    && (button_event.button == Button::Enter)
                {
                    state.on_state = UIOnState::Idle;
                    state.idle_state = UIIdleState::Temp;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetTemp(Some(match temp_unit {
                            TemperatureUnit::Fahrenheit => {
                                thermistor::degrees_f_to_c(state.set_temp_cur as f32)
                            }
                            TemperatureUnit::Celsius => state.set_temp_cur as f32,
                        })))
                        .await;
                } else if (button_event.event_type == ButtonEventType::Down)
                    && (button_event.button == Button::Connect)
                {
                    state.on_state = UIOnState::Idle;
                    state.idle_state = UIIdleState::Temp;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetTemp(None))
                        .await;
                } else if (button_event.event_type == ButtonEventType::Down)
                    && (button_event.button == Button::Temp)
                {
                    state.on_state = UIOnState::Idle;
                }
            }
            Either3::Second(encoder_event) => {
                state.set_temp_cur = (state.set_temp_cur as i16
                    + match encoder_event.speed {
                        EncoderSpeed::Fast => 100,
                        EncoderSpeed::Medium => 10,
                        EncoderSpeed::Slow => 1,
                    } * match encoder_event.event_type {
                        EncoderEventType::Up => 1,
                        EncoderEventType::Down => -1,
                    })
                .clamp(0, 800) as u16;
            }
            Either3::Third(new_state) => {
                state.device_state = new_state;
                if !new_state.power_on {
                    state.power_state = UIPowerState::Off;
                    state.on_state = UIOnState::Idle;
                    state.idle_state = UIIdleState::Temp;
                    state.timer_alarm_active = false;
                    state.probe_alarm_active = [false; 4];
                    buzzer::set_state(false);
                }
            }
        }

        lcd::DISPLAY_STATE.signal(state.to_display_state(temp_unit));
    }
    state
}

async fn ui_on_state_set_probe_temp<'a>(mut state: UIState<'a>, probe: u8) -> UIState<'a> {
    // Capture current temperature unit on entering set_temp state. If the unit configuration changes, wait
    // unit new temperature is set to start using the unit on the display.
    let temp_unit = device_config::DEVICE_CONFIG
        .anon_receiver()
        .try_get()
        .unwrap()
        .temp_unit;
    while (state.power_state == UIPowerState::On)
        && state.on_state == UIOnState::SetProbeTemp(probe)
    {
        let event = select3(
            state.button_subscriber.receive(),
            state.encoder_subscriber.receive(),
            state.device_state_receiver.changed(),
        )
        .await;

        match event {
            Either3::First(button_event) => {
                if (button_event.event_type == ButtonEventType::Hold)
                    && (button_event.button == Button::Enter)
                {
                    state.power_state = UIPowerState::Off;
                    state.timer_alarm_active = false;
                    state.probe_alarm_active = [false; 4];
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::Power(false))
                        .await;
                    buzzer::set_state(false);
                } else if (button_event.event_type == ButtonEventType::Down)
                    && (button_event.button == Button::Enter)
                {
                    state.on_state = UIOnState::Idle;
                    state.idle_state = UIIdleState::ProbeTemp(probe);
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetProbeTemp(
                            probe,
                            Some(match temp_unit {
                                TemperatureUnit::Fahrenheit => {
                                    thermistor::degrees_f_to_c(state.set_probe_cur as f32)
                                }
                                TemperatureUnit::Celsius => state.set_probe_cur as f32,
                            }),
                        ))
                        .await;
                } else if (button_event.event_type == ButtonEventType::Down)
                    && (button_event.button == Button::Connect)
                {
                    state.on_state = UIOnState::Idle;
                    state.idle_state = UIIdleState::Temp;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetProbeTemp(probe, None))
                        .await;
                } else if (button_event.event_type == ButtonEventType::Down)
                    && (button_event.button == Button::Probe)
                {
                    if let Some(next_enabled_probe_offset) = state.device_state.probe_temp
                        [probe as usize + 1..4]
                        .iter()
                        .position(|p: &Option<f32>| p.is_some())
                    {
                        state.on_state =
                            UIOnState::SetProbeTemp(next_enabled_probe_offset as u8 + probe + 1);
                        if let Some(set_temp) = state.device_state.probe_set_temp
                            [next_enabled_probe_offset + probe as usize + 1]
                        {
                            state.set_probe_cur = degrees_c_to_f(set_temp) as u16;
                        } else if let Some(cur_temp) = state.device_state.probe_temp
                            [next_enabled_probe_offset + probe as usize + 1]
                        {
                            state.set_probe_cur = degrees_c_to_f(cur_temp) as u16;
                        } else {
                            state.set_probe_cur = 100;
                        }
                    } else {
                        state.on_state = UIOnState::Idle;
                        state.idle_state = UIIdleState::Temp;
                    }
                }
            }
            Either3::Second(encoder_event) => {
                state.set_probe_cur = (state.set_probe_cur as i16
                    + match encoder_event.speed {
                        EncoderSpeed::Fast => 100,
                        EncoderSpeed::Medium => 10,
                        EncoderSpeed::Slow => 1,
                    } * match encoder_event.event_type {
                        EncoderEventType::Up => 1,
                        EncoderEventType::Down => -1,
                    })
                .clamp(0, 800) as u16;
            }
            Either3::Third(new_state) => {
                state.device_state = new_state;
                if !new_state.power_on {
                    state.power_state = UIPowerState::Off;
                    state.on_state = UIOnState::Idle;
                    state.idle_state = UIIdleState::Temp;
                    state.timer_alarm_active = false;
                    state.probe_alarm_active = [false; 4];
                    buzzer::set_state(false);
                } else if new_state.probe_temp[probe as usize].is_none() {
                    state.on_state = UIOnState::Idle;
                    state.idle_state = UIIdleState::Temp;
                }
            }
        }

        lcd::DISPLAY_STATE.signal(state.to_display_state(temp_unit));
    }
    state
}
