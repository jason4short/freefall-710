//! Checks the front panel state machine against doc/front_panel_ui_xt.puml.
//!
//! Each test names the diagram's transitions it covers. The timer screen is only in the idle
//! cycle while a timer is running (IDLE_TIMER -> IDLE_TEMP : !en), so tests of the cycle start
//! one first; `idle_passes_over_timer_not_running` covers it stopped.

use freefall_sim_kernel::{Config, Duration, Sim};

use super::{UI_STATE, UIIdleState, UIOnState, UIPowerState, ui_task};
use crate::adc::{BUTTON_CHANNEL, Button, ButtonEvent, ButtonEventType, PROBE_TEMPS};
use crate::device_config::{DEVICE_CONFIG, DeviceConfig};
use crate::device_state::{DEVICE_STATE_CHANGE, DeviceState, device_state_task};
use crate::encoder::{ENCODER_CHANNEL, EncoderEvent, EncoderEventType};
use crate::tests::degrees_f_to_c;

/// A state of the diagram.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Screen {
    Off,
    IdleTemp,
    IdleProbeTemp(u8),
    IdleTimer,
    SetTimer,
    SetTemp,
    SetProbeTemp(u8),
}

/// Reading of every plugged in probe: 140 F.
const PROBE_C: f32 = 60.0;

/// Time after a knob turn, Disp push or the last change for the idle display to move on.
const IDLE_CHANGE_TIME: Duration = Duration::from_secs(10);

/// The UI task and the device state task, run on a simulation.
struct Panel {
    sim: Sim,
    screen: Option<Screen>,
}

impl Panel {
    /// The controller just booted, powered off, with the probes in `plugged` plugged in.
    fn new(plugged: [bool; 4]) -> Self {
        let mut sim = Sim::new(Config::default());
        DEVICE_CONFIG.sender().send(DeviceConfig::default());
        sim.register_firmware(|spawner| async move {
            spawner.spawn(device_state_task().unwrap());
            spawner.spawn(ui_task().unwrap());
        });
        let mut panel = Panel { sim, screen: None };
        panel.plug(plugged);
        panel
    }

    /// Plugs in the probes in `plugged`, and unplugs the rest.
    fn plug(&mut self, plugged: [bool; 4]) {
        PROBE_TEMPS.signal(plugged.map(|plugged| plugged.then_some(PROBE_C)));
        self.run(Duration::from_millis(100));
    }

    /// Powered on, with the probes in `plugged` plugged in.
    fn on(plugged: [bool; 4]) -> Self {
        let mut panel = Panel::new(plugged);
        panel.push(Button::Power);
        panel.expect(Screen::IdleTemp);
        panel
    }

    /// Powered on with every probe plugged in and a timer running, so that every idle screen
    /// is in the cycle, and showing IDLE_TEMP.
    fn on_with_everything() -> Self {
        let mut panel = Panel::on([true; 4]);
        panel.start_timer();
        panel.to_idle_temp();
        panel
    }

    fn run(&mut self, duration: Duration) {
        self.sim.run_for(duration);
        if let Some(ui) = UI_STATE.try_take() {
            self.screen = Some(match (ui.power_state, ui.on_state, ui.idle_state) {
                (UIPowerState::Off, ..) => Screen::Off,
                (UIPowerState::On, UIOnState::Idle, UIIdleState::Temp) => Screen::IdleTemp,
                (UIPowerState::On, UIOnState::Idle, UIIdleState::ProbeTemp(probe)) => {
                    Screen::IdleProbeTemp(probe)
                }
                (UIPowerState::On, UIOnState::Idle, UIIdleState::Timer) => Screen::IdleTimer,
                (UIPowerState::On, UIOnState::SetTimer, _) => Screen::SetTimer,
                (UIPowerState::On, UIOnState::SetTemp, _) => Screen::SetTemp,
                (UIPowerState::On, UIOnState::SetProbeTemp(probe), _) => {
                    Screen::SetProbeTemp(probe)
                }
            });
        }
    }

    fn button(&mut self, button: Button, event_type: ButtonEventType) {
        BUTTON_CHANNEL
            .try_send(ButtonEvent { button, event_type })
            .expect("UI task not taking button events");
    }

    /// A push: the button pressed and released well within the hold time.
    fn push(&mut self, button: Button) {
        self.button(button, ButtonEventType::Down);
        self.run(Duration::from_millis(100));
        self.button(button, ButtonEventType::Up);
        self.run(Duration::from_millis(100));
    }

    /// A hold: the button held down for the 3 s hold time. Released after that, it sends
    /// nothing more.
    fn hold(&mut self, button: Button) {
        self.button(button, ButtonEventType::Down);
        self.run(Duration::from_secs(3));
        self.button(button, ButtonEventType::Hold);
        self.run(Duration::from_millis(100));
    }

    /// One detent of the knob, turned `interval` after the one before.
    fn turn(&mut self, event_type: EncoderEventType, interval: Duration) {
        ENCODER_CHANNEL
            .try_send(EncoderEvent { event_type, interval })
            .expect("UI task not taking knob events");
        self.run(Duration::from_millis(100));
    }

    /// One slow detent of the knob.
    fn knob(&mut self, event_type: EncoderEventType) {
        self.turn(event_type, Duration::from_millis(500));
    }

    /// `count` slow detents up: in an editor, `count` degrees or minutes more.
    fn knob_up_by(&mut self, count: usize) {
        for _ in 0..count {
            self.knob(EncoderEventType::Up);
        }
    }

    /// Waits out the idle display's time on what it shows.
    fn wait_idle_change(&mut self) {
        self.run(IDLE_CHANGE_TIME);
    }

    #[track_caller]
    fn expect(&self, screen: Screen) {
        assert_eq!(self.screen, Some(screen));
    }

    fn device(&self) -> DeviceState {
        DEVICE_STATE_CHANGE
            .try_get()
            .expect("no device state published")
    }

    /// Starts a one hour timer from the idle display, which then shows it.
    fn start_timer(&mut self) {
        self.push(Button::Timer);
        self.expect(Screen::SetTimer);
        // A fast detent steps the timer by an hour.
        self.turn(EncoderEventType::Up, Duration::from_millis(10));
        self.push(Button::Timer);
        self.expect(Screen::IdleTimer);
        assert!(self.device().timer.is_some(), "timer not started");
    }

    /// Turns the knob up from anywhere on the idle display to IDLE_TEMP.
    fn to_idle_temp(&mut self) {
        for _ in 0..6 {
            if self.screen == Some(Screen::IdleTemp) {
                return;
            }
            self.knob(EncoderEventType::Up);
        }
        self.expect(Screen::IdleTemp);
    }

    /// Turns the knob up from IDLE_TEMP to IDLE_PROBE`probe`_TEMP, with every probe plugged
    /// in.
    fn to_idle_probe(&mut self, probe: u8) {
        self.expect(Screen::IdleTemp);
        for _ in 0..=probe {
            self.knob(EncoderEventType::Up);
        }
        self.expect(Screen::IdleProbeTemp(probe));
    }
}

/// `IDLE_PROBEn_TEMP` for every probe in `probes`, in order.
fn idle_probes(probes: &[u8]) -> impl Iterator<Item = Screen> + '_ {
    probes.iter().map(|&probe| Screen::IdleProbeTemp(probe))
}

/// The idle screens after IDLE_TEMP, round to IDLE_TEMP again, with every probe plugged in.
fn forward_cycle() -> Vec<Screen> {
    idle_probes(&[0, 1, 2, 3])
        .chain([Screen::IdleTimer, Screen::IdleTemp])
        .collect()
}

// [*] --> OFF, OFF --> IDLE_TEMP : Power

#[freefall_test::test]
fn starts_off_and_power_push_powers_on() {
    let mut panel = Panel::new([false; 4]);

    // The UI publishes nothing until something happens; a push of a button with no transition
    // from OFF shows where it is.
    panel.push(Button::Temp);
    panel.expect(Screen::Off);
    assert!(!panel.device().power_on);

    panel.push(Button::Power);
    panel.expect(Screen::IdleTemp);
    assert!(panel.device().power_on);
}

// ON -left> OFF : Power hold (3s)

#[freefall_test::test]
fn power_hold_powers_off_from_every_on_state() {
    let mut panel = Panel::on([true; 4]);

    // How to get to each state from IDLE_TEMP.
    let mut paths: Vec<(Screen, Box<dyn Fn(&mut Panel)>)> = vec![
        (Screen::IdleTemp, Box::new(|_| {})),
        (
            Screen::SetTimer,
            Box::new(|panel| panel.push(Button::Timer)),
        ),
        (Screen::SetTemp, Box::new(|panel| panel.push(Button::Temp))),
        (Screen::IdleTimer, Box::new(|panel| panel.start_timer())),
    ];
    for probe in 0..4u8 {
        paths.push((
            Screen::IdleProbeTemp(probe),
            Box::new(move |panel| panel.to_idle_probe(probe)),
        ));
        paths.push((
            Screen::SetProbeTemp(probe),
            Box::new(move |panel| {
                panel.to_idle_probe(probe);
                panel.push(Button::Temp);
            }),
        ));
    }

    for (screen, path) in paths {
        path(&mut panel);
        panel.expect(screen);

        panel.hold(Button::Power);
        assert_eq!(panel.screen, Some(Screen::Off), "Power hold in {screen:?}");
        assert!(!panel.device().power_on, "device left on from {screen:?}");

        panel.push(Button::Power);
        panel.expect(Screen::IdleTemp);
    }
}

// IDLE_TEMP -> IDLE_PROBE1_TEMP -> ... -> IDLE_PROBE4_TEMP -> IDLE_TIMER -> IDLE_TEMP : knob up

#[freefall_test::test]
fn idle_knob_up_cycles_forward() {
    let mut panel = Panel::on_with_everything();
    for screen in forward_cycle() {
        panel.knob(EncoderEventType::Up);
        panel.expect(screen);
    }
}

// The same forward cycle : Disp push

#[freefall_test::test]
fn idle_disp_push_cycles_forward() {
    let mut panel = Panel::on_with_everything();
    for screen in forward_cycle() {
        panel.push(Button::Disp);
        panel.expect(screen);
    }
}

// IDLE_TEMP -> IDLE_TIMER -> IDLE_PROBE4_TEMP -> ... -> IDLE_PROBE1_TEMP -> IDLE_TEMP : knob_down

#[freefall_test::test]
fn idle_knob_down_cycles_backward() {
    let mut panel = Panel::on_with_everything();
    let cycle = [Screen::IdleTimer]
        .into_iter()
        .chain(idle_probes(&[3, 2, 1, 0]))
        .chain([Screen::IdleTemp]);
    for screen in cycle {
        panel.knob(EncoderEventType::Down);
        panel.expect(screen);
    }
}

// The same forward cycle on its own : 10s

#[freefall_test::test]
fn idle_moves_forward_every_10s() {
    let mut panel = Panel::on_with_everything();
    let mut shown = Screen::IdleTemp;
    for screen in forward_cycle() {
        // Not before the time is up...
        panel.run(IDLE_CHANGE_TIME - Duration::from_millis(500));
        panel.expect(shown);
        // ...but once it is.
        panel.run(Duration::from_millis(500));
        panel.expect(screen);
        shown = screen;
    }
}

#[freefall_test::test]
fn idle_10s_restarts_after_a_knob_turn_or_disp_push() {
    let mut panel = Panel::on([true; 4]);

    panel.run(IDLE_CHANGE_TIME - Duration::from_secs(2));
    panel.knob(EncoderEventType::Up);
    panel.expect(Screen::IdleProbeTemp(0));
    panel.run(IDLE_CHANGE_TIME - Duration::from_millis(500));
    panel.expect(Screen::IdleProbeTemp(0));
    panel.run(Duration::from_millis(500));
    panel.expect(Screen::IdleProbeTemp(1));

    panel.run(IDLE_CHANGE_TIME - Duration::from_secs(2));
    panel.push(Button::Disp);
    panel.expect(Screen::IdleProbeTemp(2));
    panel.run(IDLE_CHANGE_TIME - Duration::from_millis(500));
    panel.expect(Screen::IdleProbeTemp(2));
    panel.run(Duration::from_millis(500));
    panel.expect(Screen::IdleProbeTemp(3));
}

// IDLE_PROBEn_TEMP -> IDLE_PROBEn+1_TEMP (or IDLE_TIMER) : !en (a probe not plugged in is passed
// over). The diagram's knob_down arrows have no !en; a probe not plugged in is taken to be
// passed over going back too.

#[freefall_test::test]
fn idle_passes_over_probes_not_plugged_in() {
    let mut panel = Panel::on_with_everything();

    for plugged in [
        [false, true, false, true],
        [true, false, false, false],
        [false; 4],
    ] {
        panel.plug(plugged);
        panel.to_idle_temp();

        let probes: Vec<u8> = (0..4).filter(|&p| plugged[p as usize]).collect();
        let forward: Vec<Screen> = idle_probes(&probes)
            .chain([Screen::IdleTimer, Screen::IdleTemp])
            .collect();
        let backward: Vec<Screen> = forward
            .iter()
            .rev()
            .skip(1)
            .copied()
            .chain([Screen::IdleTemp])
            .collect();

        for &screen in &forward {
            panel.knob(EncoderEventType::Up);
            assert_eq!(
                panel.screen,
                Some(screen),
                "knob up, plugged in: {plugged:?}"
            );
        }
        for &screen in &forward {
            panel.push(Button::Disp);
            assert_eq!(
                panel.screen,
                Some(screen),
                "Disp push, plugged in: {plugged:?}"
            );
        }
        for &screen in &backward {
            panel.knob(EncoderEventType::Down);
            assert_eq!(
                panel.screen,
                Some(screen),
                "knob down, plugged in: {plugged:?}"
            );
        }
        for &screen in &forward {
            panel.wait_idle_change();
            assert_eq!(panel.screen, Some(screen), "10s, plugged in: {plugged:?}");
        }
    }
}

// IDLE_TIMER -> IDLE_TEMP : !en (the timer is passed over when not running)

#[freefall_test::test]
fn idle_passes_over_timer_not_running() {
    let mut panel = Panel::on([true; 4]);
    assert!(panel.device().timer.is_none());

    for screen in idle_probes(&[0, 1, 2, 3]).chain([Screen::IdleTemp]) {
        panel.knob(EncoderEventType::Up);
        assert_eq!(panel.screen, Some(screen), "knob up");
    }
    for screen in idle_probes(&[0, 1, 2, 3]).chain([Screen::IdleTemp]) {
        panel.push(Button::Disp);
        assert_eq!(panel.screen, Some(screen), "Disp push");
    }
    for screen in idle_probes(&[3, 2, 1, 0]).chain([Screen::IdleTemp]) {
        panel.knob(EncoderEventType::Down);
        assert_eq!(panel.screen, Some(screen), "knob down");
    }
    for screen in idle_probes(&[0, 1, 2, 3]).chain([Screen::IdleTemp]) {
        panel.wait_idle_change();
        assert_eq!(panel.screen, Some(screen), "10s");
    }

    // With nothing else to show, the display stays on IDLE_TEMP.
    panel.plug([false; 4]);
    for event_type in [EncoderEventType::Up, EncoderEventType::Down] {
        panel.knob(event_type.clone());
        assert_eq!(panel.screen, Some(Screen::IdleTemp), "knob {event_type:?}");
    }
    panel.push(Button::Disp);
    assert_eq!(panel.screen, Some(Screen::IdleTemp), "Disp push");
    panel.wait_idle_change();
    assert_eq!(panel.screen, Some(Screen::IdleTemp), "10s");
}

// IDLE_TEMP, IDLE_PROBEn_TEMP, IDLE_TIMER -> SET_TIMER : Time push

#[freefall_test::test]
fn time_push_opens_set_timer_from_every_idle_state() {
    let mut panel = Panel::on_with_everything();

    let mut paths: Vec<(Screen, Box<dyn Fn(&mut Panel)>)> = vec![
        (Screen::IdleTemp, Box::new(|_| {})),
        (
            Screen::IdleTimer,
            Box::new(|panel| panel.knob(EncoderEventType::Down)),
        ),
    ];
    for probe in 0..4u8 {
        paths.push((
            Screen::IdleProbeTemp(probe),
            Box::new(move |panel| panel.to_idle_probe(probe)),
        ));
    }

    for (screen, path) in paths {
        path(&mut panel);
        panel.expect(screen);
        panel.push(Button::Timer);
        assert_eq!(
            panel.screen,
            Some(Screen::SetTimer),
            "Time push in {screen:?}"
        );

        // Applied as it was, so the timer runs on for the next path.
        panel.push(Button::Timer);
        panel.expect(Screen::IdleTimer);
        panel.to_idle_temp();
    }
}

// SET_TIMER -> IDLE_TIMER : Time push (apply)

#[freefall_test::test]
fn set_timer_time_push_applies_and_shows_the_timer() {
    let mut panel = Panel::on([false; 4]);
    panel.push(Button::Timer);
    panel.expect(Screen::SetTimer);

    // A slow detent adds a minute.
    panel.knob_up_by(5);
    panel.expect(Screen::SetTimer);
    panel.push(Button::Timer);
    panel.expect(Screen::IdleTimer);
    let (duration, _) = panel.device().timer.expect("timer not started");
    assert_eq!(duration.as_secs(), 5 * 60);
}

// SET_TIMER -> IDLE_TIMER : Time hold (cancel). Cancelling stops the timer, so IDLE_TIMER is
// then passed over (IDLE_TIMER -> IDLE_TEMP : !en): the display ends on IDLE_TEMP, wherever the
// editor was opened from.

#[freefall_test::test]
fn set_timer_time_hold_cancels_and_passes_over_the_stopped_timer() {
    let mut panel = Panel::on_with_everything();

    // Opened from each idle screen, with a timer running: cancelling stops it.
    let mut paths: Vec<(Screen, Box<dyn Fn(&mut Panel)>)> = vec![
        (
            Screen::IdleTimer,
            Box::new(|panel| panel.knob(EncoderEventType::Down)),
        ),
        (Screen::IdleTemp, Box::new(|_| {})),
    ];
    for probe in 0..4u8 {
        paths.push((
            Screen::IdleProbeTemp(probe),
            Box::new(move |panel| panel.to_idle_probe(probe)),
        ));
    }
    for (screen, path) in paths {
        panel.to_idle_temp();
        if panel.device().timer.is_none() {
            panel.start_timer();
            panel.to_idle_temp();
        }
        path(&mut panel);
        panel.expect(screen);

        panel.push(Button::Timer);
        panel.expect(Screen::SetTimer);
        panel.knob_up_by(5);
        panel.hold(Button::Timer);
        assert_eq!(
            panel.screen,
            Some(Screen::IdleTemp),
            "Time hold in SET_TIMER, opened from {screen:?}"
        );
        assert!(
            panel.device().timer.is_none(),
            "cancelled timer still running, opened from {screen:?}"
        );
    }

    // With no timer running, none is started.
    panel.to_idle_probe(0);
    panel.push(Button::Timer);
    panel.expect(Screen::SetTimer);
    panel.knob_up_by(5);
    panel.hold(Button::Timer);
    assert_eq!(
        panel.screen,
        Some(Screen::IdleTemp),
        "Time hold in SET_TIMER, with no timer running"
    );
    assert!(panel.device().timer.is_none(), "cancelled timer started");
}

// IDLE_TEMP -> SET_TEMP : Temp push, SET_TEMP -> IDLE_TEMP : Temp push (apply)

#[freefall_test::test]
fn set_temp_temp_push_applies() {
    let mut panel = Panel::on([false; 4]);
    panel.push(Button::Temp);
    panel.expect(Screen::SetTemp);

    // The editor starts at 250 F, and a slow detent adds a degree.
    panel.knob_up_by(5);
    panel.expect(Screen::SetTemp);
    panel.push(Button::Temp);
    panel.expect(Screen::IdleTemp);
    let set_c = panel
        .device()
        .set_temp
        .expect("set temperature not applied");
    assert!(
        (set_c - degrees_f_to_c(255.0)).abs() < 0.01,
        "set to {set_c} C, expected 255 F"
    );
}

// SET_TEMP -> IDLE_TEMP : Temp hold (cancel)

#[freefall_test::test]
fn set_temp_temp_hold_cancels() {
    let mut panel = Panel::on([false; 4]);

    // With no set temperature, none is set...
    panel.push(Button::Temp);
    panel.expect(Screen::SetTemp);
    panel.knob_up_by(5);
    panel.hold(Button::Temp);
    panel.expect(Screen::IdleTemp);
    assert!(
        panel.device().set_temp.is_none(),
        "cancelled set temperature applied"
    );

    // ...and one that was set is turned off.
    panel.push(Button::Temp);
    panel.push(Button::Temp);
    assert!(
        panel.device().set_temp.is_some(),
        "set temperature not applied"
    );
    panel.push(Button::Temp);
    panel.expect(Screen::SetTemp);
    panel.hold(Button::Temp);
    panel.expect(Screen::IdleTemp);
    assert!(
        panel.device().set_temp.is_none(),
        "set temperature still on after cancel"
    );
}

// IDLE_TIMER -> SET_TEMP : Temp push

#[freefall_test::test]
fn idle_timer_temp_push_opens_set_temp() {
    let mut panel = Panel::on([false; 4]);
    panel.start_timer();
    panel.expect(Screen::IdleTimer);

    panel.push(Button::Temp);
    assert_eq!(
        panel.screen,
        Some(Screen::SetTemp),
        "Temp push in IDLE_TIMER"
    );

    // Applying returns to IDLE_TEMP, not where it was opened from.
    panel.push(Button::Temp);
    panel.expect(Screen::IdleTemp);
    assert!(
        panel.device().set_temp.is_some(),
        "set temperature not applied"
    );
}

// IDLE_PROBEn_TEMP -> SET_PROBEn_TEMP : Temp push,
// SET_PROBEn_TEMP -> IDLE_PROBEn_TEMP : Temp push (apply)

#[freefall_test::test]
fn set_probe_temp_temp_push_applies_to_that_probe() {
    let mut panel = Panel::on([true; 4]);
    for probe in 0..4u8 {
        panel.to_idle_temp();
        panel.to_idle_probe(probe);
        panel.push(Button::Temp);
        panel.expect(Screen::SetProbeTemp(probe));

        // The editor starts at the probe's reading, 140 F, and a slow detent adds a degree.
        panel.knob_up_by(5);
        panel.push(Button::Temp);
        panel.expect(Screen::IdleProbeTemp(probe));

        let set = panel.device().probe_set_temp;
        let set_c = set[probe as usize].expect("probe setpoint not applied");
        assert!(
            (set_c - degrees_f_to_c(145.0)).abs() < 0.01,
            "probe {probe} set to {set_c} C, expected 145 F"
        );
        assert_eq!(
            set[probe as usize + 1..],
            [None; 4][probe as usize + 1..],
            "probes after {probe} set"
        );
    }
}

// SET_PROBEn_TEMP -> IDLE_PROBEn_TEMP : Temp hold (cancel)

#[freefall_test::test]
fn set_probe_temp_temp_hold_cancels() {
    let mut panel = Panel::on([true; 4]);
    for probe in 0..4u8 {
        // Set, so that cancelling has something to turn off.
        panel.to_idle_temp();
        panel.to_idle_probe(probe);
        panel.push(Button::Temp);
        panel.push(Button::Temp);
        assert!(
            panel.device().probe_set_temp[probe as usize].is_some(),
            "probe {probe} setpoint not applied"
        );

        panel.push(Button::Temp);
        panel.expect(Screen::SetProbeTemp(probe));
        panel.knob_up_by(5);
        panel.hold(Button::Temp);
        panel.expect(Screen::IdleProbeTemp(probe));
        assert_eq!(
            panel.device().probe_set_temp,
            [None; 4],
            "probe {probe} setpoint still on after cancel"
        );
    }
}

// SET_PROBEn_TEMP -> IDLE_PROBEn+1_TEMP : Disp push, SET_PROBE4_TEMP -> IDLE_TIMER : Disp push

#[freefall_test::test]
fn set_probe_temp_disp_push_moves_on_without_applying() {
    let mut panel = Panel::on_with_everything();

    // Probe 1 already has a setpoint, which stays as it was.
    panel.to_idle_probe(0);
    panel.push(Button::Temp);
    panel.push(Button::Temp);
    let set = panel.device().probe_set_temp;
    assert!(set[0].is_some(), "probe 0 setpoint not applied");
    panel.to_idle_temp();

    let next = idle_probes(&[1, 2, 3]).chain([Screen::IdleTimer]);
    for (probe, screen) in (0..4u8).zip(next) {
        panel.to_idle_temp();
        panel.to_idle_probe(probe);
        panel.push(Button::Temp);
        panel.expect(Screen::SetProbeTemp(probe));
        panel.knob_up_by(5);
        panel.push(Button::Disp);
        assert_eq!(
            panel.screen,
            Some(screen),
            "Disp push in SET_PROBE{}_TEMP",
            probe + 1
        );
        assert_eq!(
            panel.device().probe_set_temp,
            set,
            "setpoint applied from probe {probe}"
        );
    }
}

// Pushes, holds and knob turns the diagram has no transition for leave the state as it is.

#[freefall_test::test]
fn inputs_without_a_transition_change_nothing() {
    let mut panel = Panel::new([true; 4]);
    for button in [Button::Timer, Button::Disp, Button::Temp, Button::Connect] {
        panel.push(button);
        assert_eq!(panel.screen, Some(Screen::Off), "{button:?} push while off");
    }

    panel.push(Button::Power);
    panel.start_timer();
    panel.to_idle_temp();

    // The idle display, on each kind of screen. Each input starts from the screen freshly
    // turned to, since the 10s to the next screen runs on through a hold.
    let screens: [(Screen, &[EncoderEventType]); 3] = [
        // Down to IDLE_TIMER and back, to restart the 10s.
        (
            Screen::IdleTemp,
            &[EncoderEventType::Down, EncoderEventType::Up],
        ),
        (Screen::IdleProbeTemp(0), &[EncoderEventType::Up]),
        (Screen::IdleTimer, &[EncoderEventType::Down]),
    ];
    for (screen, path) in screens {
        let show = |panel: &mut Panel| {
            panel.to_idle_temp();
            for event_type in path {
                panel.knob(event_type.clone());
            }
            panel.expect(screen);
        };
        for button in [Button::Connect, Button::Power] {
            show(&mut panel);
            panel.push(button);
            assert_eq!(panel.screen, Some(screen), "{button:?} push in {screen:?}");
        }
        for button in [Button::Temp, Button::Timer, Button::Disp, Button::Connect] {
            show(&mut panel);
            panel.hold(button);
            assert_eq!(panel.screen, Some(screen), "{button:?} hold in {screen:?}");
        }
    }

    // Each kind of set state: how to open it from IDLE_TEMP, and the pushes and holds it
    // ignores.
    let set_states: [(Screen, fn(&mut Panel), &[Button], &[Button]); 3] = [
        (
            Screen::SetTimer,
            |panel| panel.push(Button::Timer),
            &[Button::Temp, Button::Disp, Button::Connect, Button::Power],
            &[Button::Temp, Button::Disp, Button::Connect],
        ),
        (
            Screen::SetTemp,
            |panel| panel.push(Button::Temp),
            &[Button::Timer, Button::Disp, Button::Connect, Button::Power],
            &[Button::Timer, Button::Disp, Button::Connect],
        ),
        (
            Screen::SetProbeTemp(0),
            |panel| {
                panel.to_idle_probe(0);
                panel.push(Button::Temp);
            },
            &[Button::Timer, Button::Connect, Button::Power],
            &[Button::Timer, Button::Disp, Button::Connect],
        ),
    ];
    for (screen, open, pushes, holds) in set_states {
        panel.to_idle_temp();
        open(&mut panel);
        panel.expect(screen);
        for &button in pushes {
            panel.push(button);
            assert_eq!(panel.screen, Some(screen), "{button:?} push in {screen:?}");
        }
        for &button in holds {
            panel.hold(button);
            assert_eq!(panel.screen, Some(screen), "{button:?} hold in {screen:?}");
        }
        for event_type in [EncoderEventType::Up, EncoderEventType::Down] {
            panel.knob(event_type.clone());
            assert_eq!(
                panel.screen,
                Some(screen),
                "knob {event_type:?} in {screen:?}"
            );
        }
        // The diagram has no 10s transition out of a set state.
        panel.run(IDLE_CHANGE_TIME * 3);
        assert_eq!(panel.screen, Some(screen), "30s in {screen:?}");

        // Out through the state's apply push, back to the idle display.
        let apply = if screen == Screen::SetTimer {
            Button::Timer
        } else {
            Button::Temp
        };
        panel.push(apply);
    }
}


#[freefall_test::test]
fn disabled_auto_cycle_keeps_manual_selection_working() {
    let mut panel = Panel::on_with_everything();
    let mut config = DEVICE_CONFIG.anon_receiver().try_get().unwrap();
    config.display_auto_cycle = false;
    DEVICE_CONFIG.sender().send(config);
    panel.run(Duration::from_secs(25));
    panel.expect(Screen::IdleTemp);
    panel.push(Button::Disp);
    panel.expect(Screen::IdleProbeTemp(0));
    panel.run(Duration::from_secs(25));
    panel.expect(Screen::IdleProbeTemp(0));
}
