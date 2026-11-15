//! Front panel UI of the Gravity 800 and 1150. See doc/front_panel_ui_800.puml.

use embassy_futures::select::{Either, Either3, Either4, select, select3, select4};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::{DynamicReceiver, DynamicSender};
use embassy_sync::signal::Signal;
use embassy_sync::watch::DynReceiver;
use embassy_time::{Duration, Instant, Timer};
use esp_hal::time::{Duration as HalDuration, Instant as HalInstant};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

use crate::ui::{
    UI_DEVICE_STATE_UPDATE, UIDeviceStateUpdate, probe_editor_start, set_temp_to_unit,
    step_set_temp, temp_increment, timer_increment,
};
use crate::{
    adc::{self, Button, ButtonEventType},
    buzzer,
    device_config::{self, TemperatureUnit},
    device_state::{self, DeviceState},
    encoder::{self, EncoderEventType},
    thermistor,
};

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

/// What the front panel is showing. Published to the display task on every change.
#[derive(Clone, Copy)]
pub struct UIState {
    pub power_state: UIPowerState,
    pub on_state: UIOnState,
    pub idle_state: UIIdleState,
    pub device_state: DeviceState,
    pub set_temp_cur: u16,
    pub set_timer_cur: HalDuration,
    pub set_probe_cur: u16,
    pub timer_alarm_active: bool,
    pub probe_alarm_active: [bool; 4],
    /// Unit that temperatures are to be shown in.
    pub temp_unit: TemperatureUnit,
}

pub static UI_STATE: Signal<CriticalSectionRawMutex, UIState> = Signal::new();

impl UIState {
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
            temp_unit: TemperatureUnit::Celsius,
        }
    }
}

struct UIStateMachine<'a> {
    ui: UIState,
    button_subscriber: DynamicReceiver<'a, adc::ButtonEvent>,
    encoder_subscriber: DynamicReceiver<'a, encoder::EncoderEvent>,
    device_state_receiver: DynReceiver<'a, device_state::DeviceState>,
    device_state_update_sender: DynamicSender<'a, UIDeviceStateUpdate>,
}

impl UIStateMachine<'_> {
    fn new() -> Self {
        UIStateMachine {
            ui: UIState::idle(),
            button_subscriber: adc::BUTTON_CHANNEL.dyn_receiver(),
            encoder_subscriber: encoder::ENCODER_CHANNEL.dyn_receiver(),
            device_state_receiver: device_state::DEVICE_STATE_CHANGE.dyn_receiver().unwrap(),
            device_state_update_sender: UI_DEVICE_STATE_UPDATE.dyn_sender(),
        }
    }

    /// Sends the current state to the display task, to be shown with temperatures in
    /// `temp_unit`.
    fn publish(&mut self, temp_unit: TemperatureUnit) {
        self.ui.temp_unit = temp_unit;
        UI_STATE.signal(self.ui);
    }
}

#[embassy_executor::task]
pub async fn ui_task() {
    let mut state = UIStateMachine::new();

    loop {
        state = match state.ui.power_state {
            UIPowerState::Off => ui_power_state_off(state).await,
            UIPowerState::On => ui_power_state_on(state).await,
        };
    }
}

async fn ui_power_state_off<'a>(mut state: UIStateMachine<'a>) -> UIStateMachine<'a> {
    while state.ui.power_state == UIPowerState::Off {
        let event = select(
            state.button_subscriber.receive(),
            state.device_state_receiver.changed(),
        )
        .await;
        match event {
            Either::First(button_event) => {
                if (button_event.event_type == ButtonEventType::Up)
                    && (button_event.button == Button::Enter)
                {
                    state.ui.power_state = UIPowerState::On;
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Temp;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::Power(true))
                        .await;
                }
            }
            Either::Second(new_state) => {
                if new_state.power_on {
                    state.ui.power_state = UIPowerState::On;
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Temp;
                }

                state.ui.device_state = new_state;
            }
        };

        state.publish(TemperatureUnit::Celsius); // No need to get current temperature unit because display is off
    }
    state
}

async fn ui_power_state_on<'a>(mut state: UIStateMachine<'a>) -> UIStateMachine<'a> {
    while state.ui.power_state == UIPowerState::On {
        state = match state.ui.on_state {
            UIOnState::Idle => ui_on_state_idle(state).await,
            UIOnState::SetTimer => ui_on_state_set_timer(state).await,
            UIOnState::SetTemp => ui_on_state_set_temp(state).await,
            UIOnState::SetProbeTemp(probe) => ui_on_state_set_probe_temp(state, probe).await,
        };
    }
    state
}

async fn ui_on_state_idle<'a>(mut state: UIStateMachine<'a>) -> UIStateMachine<'a> {
    let mut idle_change_time = Instant::now();

    while (state.ui.power_state == UIPowerState::On) && (state.ui.on_state == UIOnState::Idle) {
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
                    state.ui.power_state = UIPowerState::Off;
                    state.ui.timer_alarm_active = false;
                    state.ui.probe_alarm_active = [false; 4];
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::Power(false))
                        .await;
                    buzzer::set_state(false);
                } else if (button_event.event_type == ButtonEventType::Up)
                    && (button_event.button == Button::Enter)
                {
                    if state.ui.timer_alarm_active {
                        if let Some((_, start)) = state.ui.device_state.timer {
                            state
                                .device_state_update_sender
                                .send(UIDeviceStateUpdate::SetTime(None, start))
                                .await;
                        }
                    } else if state.ui.probe_alarm_active.iter().any(|&active| active) {
                        for (i, &active) in state.ui.probe_alarm_active.iter().enumerate() {
                            if active {
                                state
                                    .device_state_update_sender
                                    .send(UIDeviceStateUpdate::SetProbeTemp(i as u8, None))
                                    .await;
                                break;
                            }
                        }
                    } else {
                        state
                            .device_state_update_sender
                            .send(UIDeviceStateUpdate::TogglePause)
                            .await;
                    }
                } else if (button_event.event_type == ButtonEventType::Up)
                    && (button_event.button == Button::Timer)
                {
                    state.ui.on_state = UIOnState::SetTimer;
                    state.ui.set_timer_cur = if let Some((dur, start)) = state.ui.device_state.timer
                    {
                        let time_elapsed = HalInstant::now() - start;
                        if time_elapsed < dur {
                            dur - time_elapsed
                        } else {
                            HalDuration::from_minutes(0)
                        }
                    } else {
                        HalDuration::from_minutes(0)
                    };
                } else if (button_event.event_type == ButtonEventType::Up)
                    && (button_event.button == Button::Temp)
                {
                    state.ui.on_state = UIOnState::SetTemp;
                    let temp_unit = device_config::DEVICE_CONFIG
                        .anon_receiver()
                        .try_get()
                        .unwrap()
                        .temp_unit;
                    state.ui.set_temp_cur = match state.ui.device_state.set_temp {
                        Some(temp) => set_temp_to_unit(temp, temp_unit),
                        None => match temp_unit {
                            TemperatureUnit::Fahrenheit => 250,
                            TemperatureUnit::Celsius => 120,
                        },
                    }
                } else if (button_event.event_type == ButtonEventType::Up)
                    && (button_event.button == Button::Probe)
                    && let Some(first_enabled_probe) = state
                        .ui
                        .device_state
                        .probe_temp
                        .iter()
                        .position(|p| p.is_some())
                {
                    state.ui.on_state = UIOnState::SetProbeTemp(first_enabled_probe as u8);
                    let temp_unit = device_config::DEVICE_CONFIG
                        .anon_receiver()
                        .try_get()
                        .unwrap()
                        .temp_unit;
                    state.ui.set_probe_cur =
                        probe_editor_start(&state.ui.device_state, first_enabled_probe, temp_unit);
                }
            }
            Either4::Second(encoder_event) => {
                state.ui.idle_state = state
                    .ui
                    .idle_state
                    .next_state(&state.ui.device_state, encoder_event.event_type);
                idle_change_time = Instant::now();
            }
            Either4::Third(new_state) => {
                if new_state.lid_state != state.ui.device_state.lid_state {
                    buzzer::beep_once(Duration::from_millis(50));
                }

                let alarm_active =
                    state.ui.probe_alarm_active.iter().any(|&a| a) || state.ui.timer_alarm_active;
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
                        state.ui.idle_state = UIIdleState::ProbeTemp(i as u8);
                        new_alarm_active |= true;
                        true
                    } else {
                        false
                    }
                }
                let new_timer_alarm_active = if let Some((timer_dur, timer_start)) = new_state.timer
                    && (HalInstant::now() - timer_start) >= timer_dur
                {
                    state.ui.idle_state = UIIdleState::Timer;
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

                state.ui.device_state = new_state;
                state.ui.timer_alarm_active = new_timer_alarm_active;
                state.ui.probe_alarm_active = new_probe_alarm_active;

                if let UIIdleState::ProbeTemp(probe) = state.ui.idle_state
                    && state.ui.device_state.probe_temp[probe as usize].is_none()
                {
                    state.ui.idle_state = state
                        .ui
                        .idle_state
                        .next_state(&state.ui.device_state, EncoderEventType::Up);
                }
                if state.ui.idle_state == UIIdleState::Timer
                    && state.ui.device_state.timer.is_none()
                {
                    state.ui.idle_state = state
                        .ui
                        .idle_state
                        .next_state(&state.ui.device_state, EncoderEventType::Up);
                }

                if !new_state.power_on {
                    state.ui.power_state = UIPowerState::Off;
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Temp;
                    state.ui.timer_alarm_active = false;
                    state.ui.probe_alarm_active = [false; 4];
                    buzzer::set_state(false);
                }
            }
            Either4::Fourth(()) => {
                let auto_cycle = device_config::DEVICE_CONFIG
                    .anon_receiver()
                    .try_get()
                    .unwrap()
                    .display_auto_cycle;
                if auto_cycle
                    && !(state.ui.probe_alarm_active.iter().any(|&a| a)
                        || state.ui.timer_alarm_active)
                {
                    state.ui.idle_state = state
                        .ui
                        .idle_state
                        .next_state(&state.ui.device_state, EncoderEventType::Up);
                }
                idle_change_time = Instant::now();
            }
        }

        state.publish(
            device_config::DEVICE_CONFIG
                .anon_receiver()
                .try_get()
                .unwrap()
                .temp_unit,
        );
    }
    state
}

async fn ui_on_state_set_timer<'a>(mut state: UIStateMachine<'a>) -> UIStateMachine<'a> {
    let screen_enter_start = state.ui.device_state.timer.map(|(_, s)| s);

    while (state.ui.power_state == UIPowerState::On) && (state.ui.on_state == UIOnState::SetTimer) {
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
                    state.ui.power_state = UIPowerState::Off;
                    state.ui.timer_alarm_active = false;
                    state.ui.probe_alarm_active = [false; 4];
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::Power(false))
                        .await;
                    buzzer::set_state(false);
                } else if (button_event.event_type == ButtonEventType::Up)
                    && (button_event.button == Button::Enter)
                {
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Timer;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetTime(
                            Some(state.ui.set_timer_cur),
                            HalInstant::now(),
                        ))
                        .await;
                } else if (button_event.event_type == ButtonEventType::Up)
                    && (button_event.button == Button::Connect)
                {
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Temp;
                    if let Some(start) = screen_enter_start {
                        state
                            .device_state_update_sender
                            .send(UIDeviceStateUpdate::SetTime(None, start))
                            .await;
                    }
                } else if (button_event.event_type == ButtonEventType::Up)
                    && (button_event.button == Button::Timer)
                {
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = if state.ui.device_state.timer.is_some() {
                        UIIdleState::Timer
                    } else {
                        UIIdleState::Temp
                    };
                }
            }
            Either3::Second(encoder_event) => {
                let change = timer_increment(encoder_event.interval);
                state.ui.set_timer_cur = match encoder_event.event_type {
                    EncoderEventType::Up => {
                        if (state.ui.set_timer_cur + change)
                            > (HalDuration::from_hours(99) + HalDuration::from_minutes(59))
                        {
                            HalDuration::from_hours(99) + HalDuration::from_minutes(59)
                        } else {
                            state.ui.set_timer_cur + change
                        }
                    }
                    EncoderEventType::Down => {
                        if state.ui.set_timer_cur > change {
                            state.ui.set_timer_cur - change
                        } else {
                            HalDuration::from_minutes(0)
                        }
                    }
                };
            }
            Either3::Third(new_state) => {
                state.ui.device_state = new_state;
                if !new_state.power_on {
                    state.ui.power_state = UIPowerState::Off;
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Temp;
                    state.ui.timer_alarm_active = false;
                    state.ui.probe_alarm_active = [false; 4];
                    buzzer::set_state(false);
                }
            }
        }

        state.publish(TemperatureUnit::Celsius);
    }
    state
}

async fn ui_on_state_set_temp<'a>(mut state: UIStateMachine<'a>) -> UIStateMachine<'a> {
    // Capture current temperature unit on entering set_temp state. If the unit configuration changes, wait
    // unit new temperature is set to start using the unit on the display.
    let temp_unit = device_config::DEVICE_CONFIG
        .anon_receiver()
        .try_get()
        .unwrap()
        .temp_unit;
    while (state.ui.power_state == UIPowerState::On) && (state.ui.on_state == UIOnState::SetTemp) {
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
                    state.ui.power_state = UIPowerState::Off;
                    state.ui.timer_alarm_active = false;
                    state.ui.probe_alarm_active = [false; 4];
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::Power(false))
                        .await;
                    buzzer::set_state(false);
                } else if (button_event.event_type == ButtonEventType::Up)
                    && (button_event.button == Button::Enter)
                {
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Temp;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetTemp(Some(
                            thermistor::degrees_c_from_unit(
                                state.ui.set_temp_cur as f32,
                                temp_unit,
                            ),
                        )))
                        .await;
                } else if (button_event.event_type == ButtonEventType::Up)
                    && (button_event.button == Button::Connect)
                {
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Temp;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetTemp(None))
                        .await;
                } else if (button_event.event_type == ButtonEventType::Up)
                    && (button_event.button == Button::Temp)
                {
                    state.ui.on_state = UIOnState::Idle;
                }
            }
            Either3::Second(encoder_event) => {
                state.ui.set_temp_cur = step_set_temp(
                    state.ui.set_temp_cur,
                    temp_increment(encoder_event),
                    temp_unit,
                );
            }
            Either3::Third(new_state) => {
                state.ui.device_state = new_state;
                if !new_state.power_on {
                    state.ui.power_state = UIPowerState::Off;
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Temp;
                    state.ui.timer_alarm_active = false;
                    state.ui.probe_alarm_active = [false; 4];
                    buzzer::set_state(false);
                }
            }
        }

        state.publish(temp_unit);
    }
    state
}

async fn ui_on_state_set_probe_temp<'a>(
    mut state: UIStateMachine<'a>,
    probe: u8,
) -> UIStateMachine<'a> {
    // Capture current temperature unit on entering set_temp state. If the unit configuration changes, wait
    // unit new temperature is set to start using the unit on the display.
    let temp_unit = device_config::DEVICE_CONFIG
        .anon_receiver()
        .try_get()
        .unwrap()
        .temp_unit;
    while (state.ui.power_state == UIPowerState::On)
        && state.ui.on_state == UIOnState::SetProbeTemp(probe)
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
                    state.ui.power_state = UIPowerState::Off;
                    state.ui.timer_alarm_active = false;
                    state.ui.probe_alarm_active = [false; 4];
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::Power(false))
                        .await;
                    buzzer::set_state(false);
                } else if (button_event.event_type == ButtonEventType::Up)
                    && (button_event.button == Button::Enter)
                {
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::ProbeTemp(probe);
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetProbeTemp(
                            probe,
                            Some(thermistor::degrees_c_from_unit(
                                state.ui.set_probe_cur as f32,
                                temp_unit,
                            )),
                        ))
                        .await;
                } else if (button_event.event_type == ButtonEventType::Up)
                    && (button_event.button == Button::Connect)
                {
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Temp;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetProbeTemp(probe, None))
                        .await;
                } else if (button_event.event_type == ButtonEventType::Up)
                    && (button_event.button == Button::Probe)
                {
                    if let Some(next_enabled_probe_offset) = state.ui.device_state.probe_temp
                        [probe as usize + 1..4]
                        .iter()
                        .position(|p: &Option<f32>| p.is_some())
                    {
                        let next_probe = next_enabled_probe_offset + probe as usize + 1;
                        state.ui.on_state = UIOnState::SetProbeTemp(next_probe as u8);
                        state.ui.set_probe_cur =
                            probe_editor_start(&state.ui.device_state, next_probe, temp_unit);
                    } else {
                        state.ui.on_state = UIOnState::Idle;
                        state.ui.idle_state = UIIdleState::Temp;
                    }
                }
            }
            Either3::Second(encoder_event) => {
                state.ui.set_probe_cur = step_set_temp(
                    state.ui.set_probe_cur,
                    temp_increment(encoder_event),
                    temp_unit,
                );
            }
            Either3::Third(new_state) => {
                state.ui.device_state = new_state;
                if !new_state.power_on {
                    state.ui.power_state = UIPowerState::Off;
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Temp;
                    state.ui.timer_alarm_active = false;
                    state.ui.probe_alarm_active = [false; 4];
                    buzzer::set_state(false);
                } else if new_state.probe_temp[probe as usize].is_none() {
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Temp;
                }
            }
        }

        state.publish(temp_unit);
    }
    state
}

#[cfg(test)]
mod tests;
