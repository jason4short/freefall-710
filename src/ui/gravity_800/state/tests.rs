//! Checks the front panel state machine against doc/front_panel_ui_800.puml.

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

/// Time after a knob turn or the last change for the idle display to move on.
const IDLE_CHANGE_TIME: Duration = Duration::from_secs(10);

/// The UI task and the device state task, run on a simulation.
struct Panel {
    sim: Sim,
    screen: Option<Screen>,
}

impl Panel {
    /// The controller just booted, powered off, with the probes in `plugged`
    /// plugged in.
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
        panel.push(Button::Enter);
        panel.expect(Screen::IdleTemp);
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

    /// A hold: the button held down for the 3 s hold time. Released after
    /// that, it sends nothing more.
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

    /// Waits out the idle display's time on what it shows.
    fn wait_idle_change(&mut self) {
        self.run(IDLE_CHANGE_TIME);
    }

    #[track_caller]
    fn expect(&self, screen: Screen) {
        assert_eq!(self.screen, Some(screen));
    }

    /// Expects one of the idle display's states: the diagram does not say
    /// which one a return to IDLE shows.
    #[track_caller]
    fn expect_idle(&self) {
        assert!(
            matches!(
                self.screen,
                Some(Screen::IdleTemp | Screen::IdleProbeTemp(_) | Screen::IdleTimer)
            ),
            "expected IDLE, in {:?}",
            self.screen
        );
    }

    fn device(&self) -> DeviceState {
        DEVICE_STATE_CHANGE
            .try_get()
            .expect("no device state published")
    }

    /// Starts a one hour timer from the idle display.
    fn start_timer(&mut self) {
        self.push(Button::Timer);
        self.expect(Screen::SetTimer);
        // A fast detent steps the timer by an hour.
        self.turn(EncoderEventType::Up, Duration::from_millis(10));
        self.push(Button::Enter);
        self.expect_idle();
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
}

/// `IDLE_PROBEn_TEMP` for every probe in `probes`, in order.
fn idle_probes(probes: &[u8]) -> impl Iterator<Item = Screen> + '_ {
    probes.iter().map(|&probe| Screen::IdleProbeTemp(probe))
}

// [*] --> OFF, and OFF --> IDLE : Ok

#[freefall_test::test]
fn starts_off_and_ok_powers_on() {
    let mut panel = Panel::new([false; 4]);

    // The UI publishes nothing until something happens; a push of a button
    // with no transition from OFF shows where it is.
    panel.push(Button::Temp);
    panel.expect(Screen::Off);
    assert!(!panel.device().power_on);

    panel.push(Button::Enter);
    panel.expect(Screen::IdleTemp);
    assert!(panel.device().power_on);
}

// ON -left> OFF : Ok hold (3s)

#[freefall_test::test]
fn ok_hold_powers_off_from_every_on_state() {
    let mut panel = Panel::on([true; 4]);

    // How to get to each state from IDLE_TEMP.
    let mut paths: Vec<(Screen, Box<dyn Fn(&mut Panel)>)> = vec![
        (Screen::IdleTemp, Box::new(|_| {})),
        (
            Screen::SetTimer,
            Box::new(|panel| panel.push(Button::Timer)),
        ),
        (Screen::SetTemp, Box::new(|panel| panel.push(Button::Temp))),
        (
            Screen::IdleTimer,
            Box::new(|panel| {
                panel.start_timer();
                panel.to_idle_temp();
                panel.knob(EncoderEventType::Down);
            }),
        ),
    ];
    for probe in 0..4u8 {
        paths.push((
            Screen::IdleProbeTemp(probe),
            Box::new(move |panel| (0..=probe).for_each(|_| panel.knob(EncoderEventType::Up))),
        ));
        paths.push((
            Screen::SetProbeTemp(probe),
            Box::new(move |panel| (0..=probe).for_each(|_| panel.push(Button::Probe))),
        ));
    }

    for (screen, path) in paths {
        path(&mut panel);
        panel.expect(screen);

        panel.hold(Button::Enter);
        panel.expect(Screen::Off);
        assert!(!panel.device().power_on, "device left on from {screen:?}");

        panel.push(Button::Enter);
        panel.expect(Screen::IdleTemp);
    }
}

// IDLE_TEMP -> IDLE_PROBE1_TEMP -> ... -> IDLE_PROBE4_TEMP -> IDLE_TIMER -> IDLE_TEMP : knob up

#[freefall_test::test]
fn idle_knob_up_cycles_forward() {
    let mut panel = Panel::on([true; 4]);
    panel.start_timer();
    panel.to_idle_temp();

    let cycle = idle_probes(&[0, 1, 2, 3]).chain([Screen::IdleTimer, Screen::IdleTemp]);
    for screen in cycle {
        panel.knob(EncoderEventType::Up);
        panel.expect(screen);
    }
}

// IDLE_TEMP -> IDLE_TIMER -> IDLE_PROBE4_TEMP -> ... -> IDLE_PROBE1_TEMP -> IDLE_TEMP : knob down

#[freefall_test::test]
fn idle_knob_down_cycles_backward() {
    let mut panel = Panel::on([true; 4]);
    panel.start_timer();
    panel.to_idle_temp();

    let cycle = [Screen::IdleTimer]
        .into_iter()
        .chain(idle_probes(&[3, 2, 1, 0]))
        .chain([Screen::IdleTemp]);
    for screen in cycle {
        panel.knob(EncoderEventType::Down);
        panel.expect(screen);
    }
}

// The same forward cycle on its own: 10s

#[freefall_test::test]
fn idle_moves_forward_every_10s() {
    let mut panel = Panel::on([true; 4]);
    panel.start_timer();
    panel.to_idle_temp();

    let cycle = idle_probes(&[0, 1, 2, 3]).chain([Screen::IdleTimer, Screen::IdleTemp]);
    let mut shown = Screen::IdleTemp;
    for screen in cycle {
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
fn idle_10s_restarts_after_a_knob_turn() {
    let mut panel = Panel::on([true; 4]);
    panel.run(IDLE_CHANGE_TIME - Duration::from_secs(2));
    panel.knob(EncoderEventType::Up);
    panel.expect(Screen::IdleProbeTemp(0));

    panel.run(IDLE_CHANGE_TIME - Duration::from_millis(500));
    panel.expect(Screen::IdleProbeTemp(0));
    panel.run(Duration::from_millis(500));
    panel.expect(Screen::IdleProbeTemp(1));
}

// IDLE_PROBEn_TEMP -> IDLE_PROBEn+1_TEMP : !en (a probe not plugged in is passed over)

#[freefall_test::test]
fn idle_passes_over_probes_not_plugged_in() {
    let mut panel = Panel::on([false; 4]);
    panel.start_timer();
    panel.to_idle_temp();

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

// IDLE -> SET_TIMER : Time push, SET_TIMER -> IDLE : Ok push (apply), Connect push (cancel)

#[freefall_test::test]
fn set_timer_ok_applies() {
    let mut panel = Panel::on([false; 4]);
    panel.push(Button::Timer);
    panel.expect(Screen::SetTimer);

    for _ in 0..5 {
        panel.knob(EncoderEventType::Up);
    }
    panel.expect(Screen::SetTimer);
    panel.push(Button::Enter);
    panel.expect_idle();
    let (duration, _) = panel.device().timer.expect("timer not started");
    assert_eq!(duration.as_secs(), 5 * 60);
}

#[freefall_test::test]
fn set_timer_connect_cancels() {
    let mut panel = Panel::on([false; 4]);
    panel.push(Button::Timer);
    panel.expect(Screen::SetTimer);

    for _ in 0..5 {
        panel.knob(EncoderEventType::Up);
    }
    panel.push(Button::Connect);
    panel.expect_idle();
    assert!(panel.device().timer.is_none(), "cancelled timer started");
}

// IDLE -> SET_TEMP : Temp push, SET_TEMP -> IDLE : Ok push (apply), Connect push (cancel)

#[freefall_test::test]
fn set_temp_ok_applies() {
    let mut panel = Panel::on([false; 4]);
    panel.push(Button::Temp);
    panel.expect(Screen::SetTemp);

    // The editor starts at 250 F, and a slow detent adds a degree.
    for _ in 0..5 {
        panel.knob(EncoderEventType::Up);
    }
    panel.expect(Screen::SetTemp);
    panel.push(Button::Enter);
    panel.expect_idle();
    let set_c = panel
        .device()
        .set_temp
        .expect("set temperature not applied");
    assert!(
        (set_c - degrees_f_to_c(255.0)).abs() < 0.01,
        "set to {set_c} C"
    );
}

#[freefall_test::test]
fn set_temp_connect_cancels() {
    let mut panel = Panel::on([false; 4]);
    panel.push(Button::Temp);
    panel.expect(Screen::SetTemp);

    for _ in 0..5 {
        panel.knob(EncoderEventType::Up);
    }
    panel.push(Button::Connect);
    panel.expect_idle();
    assert!(
        panel.device().set_temp.is_none(),
        "cancelled set temperature applied"
    );
}

// IDLE -> SET_PROBE1_TEMP : MP push, SET_PROBEn_TEMP -> SET_PROBEn+1_TEMP : MP push,
// SET_PROBEn_TEMP -> IDLE : Ok push (apply), Connect push (cancel)

#[freefall_test::test]
fn mp_push_steps_through_probe_setpoints() {
    let mut panel = Panel::on([true; 4]);
    panel.push(Button::Probe);
    panel.expect(Screen::SetProbeTemp(0));
    for probe in 1..4 {
        panel.push(Button::Probe);
        panel.expect(Screen::SetProbeTemp(probe));
    }
}

#[freefall_test::test]
fn set_probe_temp_ok_applies_to_that_probe() {
    let mut panel = Panel::on([true; 4]);
    for probe in 0..4u8 {
        for _ in 0..=probe {
            panel.push(Button::Probe);
        }
        panel.expect(Screen::SetProbeTemp(probe));

        // The editor starts at the probe's reading, 140 F, and a slow detent
        // adds a degree.
        for _ in 0..5 {
            panel.knob(EncoderEventType::Up);
        }
        panel.push(Button::Enter);
        panel.expect_idle();

        let set = panel.device().probe_set_temp;
        let set_c = set[probe as usize].expect("probe setpoint not applied");
        assert!(
            (set_c - degrees_f_to_c(145.0)).abs() < 0.01,
            "probe {probe} set to {set_c} C"
        );
        assert_eq!(
            set[probe as usize + 1..],
            [None; 4][probe as usize + 1..],
            "probe {probe}"
        );
    }
}

#[freefall_test::test]
fn set_probe_temp_connect_cancels() {
    let mut panel = Panel::on([true; 4]);
    for probe in 0..4u8 {
        for _ in 0..=probe {
            panel.push(Button::Probe);
        }
        panel.expect(Screen::SetProbeTemp(probe));

        for _ in 0..5 {
            panel.knob(EncoderEventType::Up);
        }
        panel.push(Button::Connect);
        panel.expect_idle();
        assert_eq!(
            panel.device().probe_set_temp,
            [None; 4],
            "cancelled from probe {probe}"
        );
    }
}

// IDLE_TIMER -> IDLE_TEMP : !en (the timer is passed over when not running)

#[freefall_test::test]
fn idle_passes_over_timer_not_running() {
    let mut panel = Panel::on([true; 4]);
    assert!(panel.device().timer.is_none());

    for screen in idle_probes(&[0, 1, 2, 3]).chain([Screen::IdleTemp]) {
        panel.knob(EncoderEventType::Up);
        panel.expect(screen);
    }
    for screen in idle_probes(&[3, 2, 1, 0]).chain([Screen::IdleTemp]) {
        panel.knob(EncoderEventType::Down);
        panel.expect(screen);
    }
    for screen in idle_probes(&[0, 1, 2, 3]).chain([Screen::IdleTemp]) {
        panel.wait_idle_change();
        panel.expect(screen);
    }

    // With nothing else to show, the display stays on IDLE_TEMP.
    panel.plug([false; 4]);
    for event_type in [EncoderEventType::Up, EncoderEventType::Down] {
        panel.knob(event_type);
        panel.expect(Screen::IdleTemp);
    }
    panel.wait_idle_change();
    panel.expect(Screen::IdleTemp);
}

// SET_TIMER -> IDLE : Time push (back)

#[freefall_test::test]
fn set_timer_time_push_goes_back_without_applying() {
    let mut panel = Panel::on([false; 4]);

    // With no timer running...
    panel.push(Button::Timer);
    panel.expect(Screen::SetTimer);
    for _ in 0..5 {
        panel.knob(EncoderEventType::Up);
    }
    panel.push(Button::Timer);
    panel.expect_idle();
    assert!(panel.device().timer.is_none(), "timer started");

    // ...and with one running, which carries on as it was.
    panel.start_timer();
    let running = panel.device().timer;
    panel.push(Button::Timer);
    panel.expect(Screen::SetTimer);
    for _ in 0..5 {
        panel.knob(EncoderEventType::Up);
    }
    panel.push(Button::Timer);
    panel.expect_idle();
    assert_eq!(panel.device().timer, running, "running timer changed");
}

// SET_TEMP -> IDLE : Temp push (back)

#[freefall_test::test]
fn set_temp_temp_push_goes_back_without_applying() {
    let mut panel = Panel::on([false; 4]);

    // With no set temperature...
    panel.push(Button::Temp);
    panel.expect(Screen::SetTemp);
    for _ in 0..5 {
        panel.knob(EncoderEventType::Up);
    }
    panel.push(Button::Temp);
    panel.expect_idle();
    assert!(panel.device().set_temp.is_none(), "set temperature applied");

    // ...and with one set at 250 F, which stays as it was.
    panel.push(Button::Temp);
    panel.push(Button::Enter);
    let set = panel.device().set_temp;
    assert!(set.is_some(), "set temperature not applied");
    panel.push(Button::Temp);
    panel.expect(Screen::SetTemp);
    for _ in 0..5 {
        panel.knob(EncoderEventType::Up);
    }
    panel.push(Button::Temp);
    panel.expect_idle();
    assert_eq!(panel.device().set_temp, set, "set temperature changed");
}

// SET_PROBEn_TEMP -> SET_PROBEn+1_TEMP : MP push | !en, SET_PROBE4_TEMP -> IDLE : MP push | !en (back)

#[freefall_test::test]
fn mp_push_passes_over_probes_not_plugged_in_and_goes_back_after_the_last() {
    let mut panel = Panel::on([true; 4]);
    for probe in 0..4 {
        panel.push(Button::Probe);
        panel.expect(Screen::SetProbeTemp(probe));
        panel.knob(EncoderEventType::Up);
    }
    panel.push(Button::Probe);
    panel.expect_idle();
    assert_eq!(panel.device().probe_set_temp, [None; 4], "setpoint applied");

    for (plugged, probes) in [
        ([false, true, false, true], &[1u8, 3][..]),
        ([true, false, true, false], &[0, 2]),
        ([false, false, true, false], &[2]),
    ] {
        panel.plug(plugged);
        for &probe in probes {
            panel.push(Button::Probe);
            assert_eq!(
                panel.screen,
                Some(Screen::SetProbeTemp(probe)),
                "plugged in: {plugged:?}"
            );
            panel.knob(EncoderEventType::Up);
        }
        panel.push(Button::Probe);
        panel.expect_idle();
        assert_eq!(panel.device().probe_set_temp, [None; 4], "setpoint applied");
    }
}

// Pushes the diagram has no transition for leave the state as it is.

#[freefall_test::test]
fn pushes_without_a_transition_change_nothing() {
    let mut panel = Panel::new([true; 4]);
    for button in [Button::Timer, Button::Temp, Button::Probe, Button::Connect] {
        panel.push(button);
        assert_eq!(panel.screen, Some(Screen::Off), "{button:?} push while off");
    }

    panel.push(Button::Enter);
    panel.push(Button::Connect);
    assert_eq!(
        panel.screen,
        Some(Screen::IdleTemp),
        "Connect push while idle"
    );

    let ignored: [(Button, Screen, &[Button]); 3] = [
        (
            Button::Timer,
            Screen::SetTimer,
            &[Button::Temp, Button::Probe],
        ),
        (
            Button::Temp,
            Screen::SetTemp,
            &[Button::Timer, Button::Probe],
        ),
        (
            Button::Probe,
            Screen::SetProbeTemp(0),
            &[Button::Timer, Button::Temp],
        ),
    ];
    for (open, screen, buttons) in ignored {
        panel.push(open);
        panel.expect(screen);
        for &button in buttons {
            panel.push(button);
            assert_eq!(panel.screen, Some(screen), "{button:?} push in {screen:?}");
        }
        panel.knob(EncoderEventType::Up);
        assert_eq!(panel.screen, Some(screen), "knob turned in {screen:?}");
        panel.push(Button::Connect);
        panel.expect_idle();
    }
}

#[freefall_test::test]
fn disabled_auto_cycle_keeps_manual_selection_working() {
    let mut panel = Panel::new([true; 4]);
    let mut config = DEVICE_CONFIG.anon_receiver().try_get().unwrap();
    panel.push(Button::Enter);
    panel.expect(Screen::IdleTemp);
    panel.start_timer();
    panel.knob(EncoderEventType::Up);
    config.display_auto_cycle = false;
    DEVICE_CONFIG.sender().send(config);
    panel.run(Duration::from_secs(25));
    panel.expect(Screen::IdleTemp);
    panel.knob(EncoderEventType::Up);
    panel.expect(Screen::IdleProbeTemp(0));
    panel.run(Duration::from_secs(25));
    panel.expect(Screen::IdleProbeTemp(0));
}
