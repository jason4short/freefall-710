//! Front panel UI of the Gravity XT. See doc/front_panel_ui_xt.puml.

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
    adc::{self, Button, ButtonEvent, ButtonEventType},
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
    /// The screen after this one: temperature, each connected probe, then the timer if one is
    /// set.
    fn next(self, device_state: &DeviceState) -> Self {
        let first_probe = match self {
            UIIdleState::Temp => 0,
            UIIdleState::ProbeTemp(probe) => probe as usize + 1,
            UIIdleState::Timer => return UIIdleState::Temp,
        };
        match device_state.probe_temp[first_probe..]
            .iter()
            .position(|p| p.is_some())
        {
            Some(offset) => UIIdleState::ProbeTemp((first_probe + offset) as u8),
            None if device_state.timer.is_some() => UIIdleState::Timer,
            None => UIIdleState::Temp,
        }
    }

    /// The screen before this one.
    fn previous(self, device_state: &DeviceState) -> Self {
        let end_probe = match self {
            UIIdleState::Temp if device_state.timer.is_some() => return UIIdleState::Timer,
            UIIdleState::Temp | UIIdleState::Timer => device_state.probe_temp.len(),
            UIIdleState::ProbeTemp(probe) => probe as usize,
        };
        device_state.probe_temp[..end_probe]
            .iter()
            .rposition(|p| p.is_some())
            .map_or(UIIdleState::Temp, |probe| {
                UIIdleState::ProbeTemp(probe as u8)
            })
    }
}

fn pushed(event: &ButtonEvent, button: Button) -> bool {
    event.button == button && event.event_type == ButtonEventType::Up
}

fn held(event: &ButtonEvent, button: Button) -> bool {
    event.button == button && event.event_type == ButtonEventType::Hold
}

fn temp_unit() -> TemperatureUnit {
    device_config::DEVICE_CONFIG
        .anon_receiver()
        .try_get()
        .unwrap()
        .temp_unit
}

pub fn to_display_temp(temp_c: f32, unit: TemperatureUnit) -> u16 {
    thermistor::degrees_c_to_unit(temp_c, unit) as u16
}

fn from_display_temp(temp: u16, unit: TemperatureUnit) -> f32 {
    thermistor::degrees_c_from_unit(temp as f32, unit)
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

impl UIStateMachine<'_> {
    /// Goes to the off state without telling the device, for when it is already off.
    fn reset_to_off(&mut self) {
        self.ui.power_state = UIPowerState::Off;
        self.ui.on_state = UIOnState::Idle;
        self.ui.idle_state = UIIdleState::Temp;
        self.ui.timer_alarm_active = false;
        self.ui.probe_alarm_active = [false; 4];
        buzzer::set_state(false);
    }

    async fn power_off(&mut self) {
        self.reset_to_off();
        self.device_state_update_sender
            .send(UIDeviceStateUpdate::Power(false))
            .await;
    }

    /// Takes a new device state while a value is being set.
    fn update_device_state(&mut self, new_state: DeviceState) {
        self.ui.device_state = new_state;
        if !new_state.power_on {
            self.reset_to_off();
        }
    }

    /// Silences whichever alarm is sounding by clearing what set it off.
    async fn dismiss_alarm(&mut self) {
        if self.ui.timer_alarm_active {
            if let Some((_, start)) = self.ui.device_state.timer {
                self.device_state_update_sender
                    .send(UIDeviceStateUpdate::SetTime(None, start))
                    .await;
            }
        } else if let Some(probe) = self.ui.probe_alarm_active.iter().position(|&active| active) {
            self.device_state_update_sender
                .send(UIDeviceStateUpdate::SetProbeTemp(probe as u8, None))
                .await;
        }
    }

    /// Beep for entering or leaving a set state. Left out while an alarm is sounding, as it
    /// would stop the alarm.
    fn set_state_beep(&self) {
        if !(self.ui.timer_alarm_active || self.ui.probe_alarm_active.iter().any(|&active| active))
        {
            buzzer::beep_once(Duration::from_millis(50));
        }
    }

    fn start_set_temp(&mut self) {
        self.set_state_beep();
        let unit = temp_unit();
        self.ui.on_state = UIOnState::SetTemp;
        self.ui.set_temp_cur = match self.ui.device_state.set_temp {
            Some(temp) => set_temp_to_unit(temp, unit),
            None => match unit {
                TemperatureUnit::Fahrenheit => 250,
                TemperatureUnit::Celsius => 120,
            },
        };
    }

    fn start_set_probe_temp(&mut self, probe: u8) {
        self.set_state_beep();
        let unit = temp_unit();
        self.ui.on_state = UIOnState::SetProbeTemp(probe);
        self.ui.set_probe_cur = probe_editor_start(&self.ui.device_state, probe as usize, unit);
    }

    fn start_set_timer(&mut self) {
        self.set_state_beep();
        self.ui.on_state = UIOnState::SetTimer;
        self.ui.set_timer_cur = match self.ui.device_state.timer {
            Some((dur, start)) if (HalInstant::now() - start) < dur => {
                dur - (HalInstant::now() - start)
            }
            _ => HalDuration::from_minutes(0),
        };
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
                if pushed(&button_event, Button::Power) {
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
                if held(&button_event, Button::Power) {
                    state.power_off().await;
                } else if pushed(&button_event, Button::Power) {
                    if state.ui.timer_alarm_active
                        || state.ui.probe_alarm_active.iter().any(|&active| active)
                    {
                        state.dismiss_alarm().await;
                    } else {
                        state
                            .device_state_update_sender
                            .send(UIDeviceStateUpdate::TogglePause)
                            .await;
                    }
                } else if pushed(&button_event, Button::Disp) {
                    state.ui.idle_state = state.ui.idle_state.next(&state.ui.device_state);
                    idle_change_time = Instant::now();
                } else if pushed(&button_event, Button::Temp) {
                    match state.ui.idle_state {
                        UIIdleState::Temp => state.start_set_temp(),
                        UIIdleState::ProbeTemp(probe) => state.start_set_probe_temp(probe),
                        UIIdleState::Timer => {
                            // Applied or cancelled, the editor returns to IDLE_TEMP.
                            state.ui.idle_state = UIIdleState::Temp;
                            state.start_set_temp();
                        }
                    }
                } else if pushed(&button_event, Button::Timer) {
                    state.start_set_timer();
                }
            }
            Either4::Second(encoder_event) => {
                state.ui.idle_state = match encoder_event.event_type {
                    EncoderEventType::Up => state.ui.idle_state.next(&state.ui.device_state),
                    EncoderEventType::Down => state.ui.idle_state.previous(&state.ui.device_state),
                };
                idle_change_time = Instant::now();
            }
            Either4::Third(new_state) => {
                let door_changed = (new_state.hopper_lid_state
                    != state.ui.device_state.hopper_lid_state)
                    || (new_state.ash_door_state != state.ui.device_state.ash_door_state);

                if door_changed {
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

                // Move on from a probe that has been unplugged.
                if let UIIdleState::ProbeTemp(probe) = state.ui.idle_state
                    && state.ui.device_state.probe_temp[probe as usize].is_none()
                {
                    state.ui.idle_state = state.ui.idle_state.next(&state.ui.device_state);
                }

                // Move on from the timer once it has been cleared.
                if state.ui.idle_state == UIIdleState::Timer
                    && state.ui.device_state.timer.is_none()
                {
                    state.ui.idle_state = state.ui.idle_state.next(&state.ui.device_state);
                }

                if !new_state.power_on {
                    state.reset_to_off();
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
                    state.ui.idle_state = state.ui.idle_state.next(&state.ui.device_state);
                }
                idle_change_time = Instant::now();
            }
        }

        state.publish(temp_unit());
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
                if held(&button_event, Button::Power) {
                    state.power_off().await;
                } else if pushed(&button_event, Button::Timer) {
                    // Apply
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Timer;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetTime(
                            Some(state.ui.set_timer_cur),
                            HalInstant::now(),
                        ))
                        .await;
                } else if held(&button_event, Button::Timer) {
                    // Cancel, back to IDLE_TIMER. With the timer stopped that is passed over.
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Timer.next(&state.ui.device_state);
                    if let Some(start) = screen_enter_start {
                        state
                            .device_state_update_sender
                            .send(UIDeviceStateUpdate::SetTime(None, start))
                            .await;
                    }
                }
            }
            Either3::Second(encoder_event) => {
                let change = timer_increment(encoder_event.interval);
                let max = HalDuration::from_hours(99) + HalDuration::from_minutes(59);
                state.ui.set_timer_cur = match encoder_event.event_type {
                    EncoderEventType::Up => (state.ui.set_timer_cur + change).min(max),
                    EncoderEventType::Down => {
                        if state.ui.set_timer_cur > change {
                            state.ui.set_timer_cur - change
                        } else {
                            HalDuration::from_minutes(0)
                        }
                    }
                };
            }
            Either3::Third(new_state) => state.update_device_state(new_state),
        }

        state.publish(TemperatureUnit::Celsius);
    }
    // Still on, so the set state was left rather than the power turned off.
    if state.ui.power_state == UIPowerState::On {
        state.set_state_beep();
    }
    state
}

async fn ui_on_state_set_temp<'a>(mut state: UIStateMachine<'a>) -> UIStateMachine<'a> {
    // Capture current temperature unit on entering set_temp state. If the unit configuration changes, wait
    // unit new temperature is set to start using the unit on the display.
    let temp_unit = temp_unit();
    while (state.ui.power_state == UIPowerState::On) && (state.ui.on_state == UIOnState::SetTemp) {
        let event = select3(
            state.button_subscriber.receive(),
            state.encoder_subscriber.receive(),
            state.device_state_receiver.changed(),
        )
        .await;

        match event {
            Either3::First(button_event) => {
                if held(&button_event, Button::Power) {
                    state.power_off().await;
                } else if pushed(&button_event, Button::Temp) {
                    // Apply
                    state.ui.on_state = UIOnState::Idle;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetTemp(Some(from_display_temp(
                            state.ui.set_temp_cur,
                            temp_unit,
                        ))))
                        .await;
                } else if held(&button_event, Button::Temp) {
                    // Cancel
                    state.ui.on_state = UIOnState::Idle;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetTemp(None))
                        .await;
                }
            }
            Either3::Second(encoder_event) => {
                state.ui.set_temp_cur = step_set_temp(
                    state.ui.set_temp_cur,
                    temp_increment(encoder_event),
                    temp_unit,
                );
            }
            Either3::Third(new_state) => state.update_device_state(new_state),
        }

        state.publish(temp_unit);
    }
    // Still on, so the set state was left rather than the power turned off.
    if state.ui.power_state == UIPowerState::On {
        state.set_state_beep();
    }
    state
}

async fn ui_on_state_set_probe_temp<'a>(
    mut state: UIStateMachine<'a>,
    probe: u8,
) -> UIStateMachine<'a> {
    // Capture current temperature unit on entering set_temp state. If the unit configuration changes, wait
    // unit new temperature is set to start using the unit on the display.
    let temp_unit = temp_unit();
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
                if held(&button_event, Button::Power) {
                    state.power_off().await;
                } else if pushed(&button_event, Button::Temp) {
                    // Apply
                    state.ui.on_state = UIOnState::Idle;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetProbeTemp(
                            probe,
                            Some(from_display_temp(state.ui.set_probe_cur, temp_unit)),
                        ))
                        .await;
                } else if held(&button_event, Button::Temp) {
                    // Cancel
                    state.ui.on_state = UIOnState::Idle;
                    state
                        .device_state_update_sender
                        .send(UIDeviceStateUpdate::SetProbeTemp(probe, None))
                        .await;
                } else if pushed(&button_event, Button::Disp) {
                    // Move on to the next screen, leaving the probe's set temperature as it was.
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = state.ui.idle_state.next(&state.ui.device_state);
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
                state.update_device_state(new_state);
                if new_state.power_on && new_state.probe_temp[probe as usize].is_none() {
                    state.ui.on_state = UIOnState::Idle;
                    state.ui.idle_state = UIIdleState::Temp;
                }
            }
        }

        state.publish(temp_unit);
    }
    // Still on, so the set state was left rather than the power turned off.
    if state.ui.power_state == UIPowerState::On {
        state.set_state_beep();
    }
    state
}

#[cfg(test)]
mod tests;
