//! Masterbuilt 710 front panel tasks: feeds keys, knob and device state to
//! [`crate::panel_710::Panel`], carries out its commands, and drives the LCD.

use core::cell::RefCell;
use core::sync::atomic::Ordering;

use embassy_futures::select::{Either4, select4};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Duration, Instant, Timer};
use esp_hal::gpio::{self, AnyPin, Output};
use esp_hal::spi::master::AnySpi;
use esp_hal::time::{Duration as HalDuration, Instant as HalInstant};

#[allow(unused_imports)]
use log::info;

#[path = "gravity_800/bus.rs"]
mod bus;
use bus::Bus;

use crate::adc::{self, Button, ButtonEventType};
use crate::device_config::{self, TemperatureUnit};
use crate::device_state::{self, DeviceState};
use crate::panel_710::{Cmd, Inputs, Key, KeyEvent, Panel};
use crate::ui::{UI_DEVICE_STATE_UPDATE, UIDeviceStateUpdate};
use crate::{DoorState, buzzer, encoder, heater};

/// Backlight is active low (bench-confirmed).
const BACKLIGHT_ON: gpio::Level = gpio::Level::Low;
const BACKLIGHT_OFF: gpio::Level = gpio::Level::High;
/// MQTT counts as connected while something arrived within this long (pings go out every 30 s).
const MQTT_FRESH_S: u32 = 90;

static PANEL: Mutex<CriticalSectionRawMutex, RefCell<Option<Panel>>> = Mutex::new(RefCell::new(None));

/// The panel's clock: ms since boot on the same timer the device state uses for timers.
fn now_ms() -> u64 {
    HalInstant::now().duration_since_epoch().as_millis()
}

fn with_panel<R>(f: impl FnOnce(&mut Panel) -> R) -> R {
    PANEL.lock(|p| {
        let mut p = p.borrow_mut();
        f(p.get_or_insert_with(|| Panel::new(now_ms())))
    })
}

fn inputs(state: &DeviceState) -> Inputs {
    let status = heater::HEATER_STATUS.lock(|s| *s.borrow());
    let fahrenheit = device_config::DEVICE_CONFIG
        .anon_receiver()
        .try_get()
        .is_none_or(|c| matches!(c.temp_unit, TemperatureUnit::Fahrenheit));
    let last_rx = crate::network::mqtt::LAST_RX_S.load(Ordering::Relaxed);
    let connected = last_rx != 0 && (Instant::now().as_secs() as u32).saturating_sub(last_rx) <= MQTT_FRESH_S;
    Inputs {
        power_on: state.power_on,
        set_temp_c: state.set_temp,
        timer: state
            .timer
            .map(|(dur, start)| (dur.as_millis(), start.duration_since_epoch().as_millis())),
        chamber_c: state.current_temp,
        probe_c: state.probe_temp,
        probe_set_c: state.probe_set_temp,
        door_open: state.lid_state == DoorState::Open,
        fault: status.fault,
        relay_on: status.relay_on,
        connected,
        fahrenheit,
        last_set_c: device_state::last_set_temp_c(),
    }
}

fn key_of(button: Button) -> Key {
    match button {
        Button::Temp => Key::Temp,
        Button::Timer => Key::Timer,
        Button::Probe => Key::Probe,
        Button::Connect => Key::Connect,
        Button::Enter => Key::Power,
    }
}

/// Carries out the panel's commands. `state` is the last device state seen, for
/// the start time of the timer being cleared.
async fn run(cmds: crate::panel_710::Cmds, state: &DeviceState) {
    let sender = UI_DEVICE_STATE_UPDATE.sender();
    for cmd in cmds {
        match cmd {
            Cmd::Power(on) => sender.send(UIDeviceStateUpdate::Power(on)).await,
            Cmd::SetTemp(t) => sender.send(UIDeviceStateUpdate::SetTemp(t)).await,
            Cmd::StartTimer(ms) => {
                sender
                    .send(UIDeviceStateUpdate::SetTime(Some(HalDuration::from_millis(ms)), HalInstant::now()))
                    .await
            }
            Cmd::ClearTimer => {
                if let Some((_, start)) = state.timer {
                    sender.send(UIDeviceStateUpdate::SetTime(None, start)).await;
                }
            }
            Cmd::SetProbeTemp(p, t) => sender.send(UIDeviceStateUpdate::SetProbeTemp(p, t)).await,
            Cmd::Beep(ms) => buzzer::beep_once(Duration::from_millis(ms as u64)),
            Cmd::Alarm(true) => buzzer::beep_continuous(Duration::from_millis(500), Duration::from_millis(500)),
            Cmd::Alarm(false) => buzzer::set_state(false),
            Cmd::OpenPairing => {
                // The Connect hold opens the BLE setup window and also restarts the
                // network: the no-unplug fix when the phone icon says it's offline.
                #[cfg(feature = "ble")]
                crate::ble::CONNECT_PRESSED_S.store((Instant::now().as_secs() as u32).max(1), Ordering::Relaxed);
                crate::network::l1::NETWORK_KICK.signal(());
                info!("[panel] BLE setup window open, network restart requested");
            }
        }
    }
}

#[embassy_executor::task]
pub async fn ui_task() {
    let buttons = adc::BUTTON_CHANNEL.dyn_receiver();
    let knob = encoder::ENCODER_CHANNEL.dyn_receiver();
    let mut device = device_state::DEVICE_STATE_CHANGE.dyn_receiver().unwrap();
    let mut state = DeviceState::idle();

    loop {
        let event = select4(
            buttons.receive(),
            knob.receive(),
            device.changed(),
            Timer::after(Duration::from_millis(50)),
        )
        .await;
        if let Either4::Third(s) = &event {
            state = *s;
        }
        let now = now_ms();
        let inp = inputs(&state);
        let cmds = with_panel(|p| {
            let mut cmds = p.on_inputs(inp, now);
            let more = match event {
                Either4::First(b) => {
                    let ev = match b.event_type {
                        ButtonEventType::Down => KeyEvent::Down,
                        ButtonEventType::Up => KeyEvent::Up,
                        ButtonEventType::Hold => KeyEvent::Hold,
                    };
                    p.on_key(key_of(b.button), ev, now)
                }
                Either4::Second(e) => {
                    let up = matches!(e.event_type, encoder::EncoderEventType::Up);
                    p.on_knob(up, e.interval.as_millis() as u32, now)
                }
                _ => crate::panel_710::Cmds::new(),
            };
            cmds.extend(more);
            cmds.extend(p.tick(now));
            cmds
        });
        run(cmds, &state).await;
    }
}

pub struct Display<'a> {
    bus: Bus<'a>,
    backlight: Output<'a>,
}

impl<'a> Display<'a> {
    pub fn new(
        spi_periph: AnySpi<'a>,
        sck_pin: AnyPin<'a>,
        mosi_pin: AnyPin<'a>,
        cs_pin: AnyPin<'a>,
        backlight_pin: AnyPin<'a>,
    ) -> Self {
        let backlight = Output::new(
            backlight_pin,
            BACKLIGHT_OFF,
            gpio::OutputConfig::default()
                .with_drive_mode(gpio::DriveMode::PushPull)
                .with_drive_strength(gpio::DriveStrength::_10mA),
        );
        Display { bus: Bus::new(spi_periph, sck_pin, mosi_pin, cs_pin), backlight }
    }

    fn init(&mut self) {
        self.backlight.set_level(BACKLIGHT_OFF);
        self.bus.write_command([0x85, 0x20]); // BIAS 1/3 10:4 COM
        self.bus.write_command([0x83, 0x00]); // RC 256K
        self.bus.write_command([0x80, 0x00]); // SYS DIS
        self.bus.write_command([0x80, 0xa0]); // WDT DIS
        self.bus.write_command([0x80, 0x20]); // SYS EN
        self.bus.write_command([0x80, 0x60]); // LCD ON
    }
}

/// Redraws the LCD from the panel about 25 times a second, only when it changed.
#[embassy_executor::task]
pub async fn display_task(mut display: Display<'static>) {
    display.init();
    let mut last: Option<([u8; crate::electric_710::LCD_BYTES], bool)> = None;
    loop {
        crate::heater::DISPLAY_BEAT_S.store((Instant::now().as_secs() as u32).max(1), Ordering::Relaxed);
        let shown = with_panel(|p| p.frame(now_ms()));
        if last != Some(shown) {
            let (frame, lit) = shown;
            display.bus.write_segments(&frame).await;
            display.backlight.set_level(if lit { BACKLIGHT_ON } else { BACKLIGHT_OFF });
            last = Some(shown);
        }
        Timer::after(Duration::from_millis(40)).await;
    }
}
