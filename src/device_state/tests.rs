//! Combining the temperature feedback sources, and the device state task's
//! rules for what a setpoint, timer or power change does.

use esp_hal::time::{Duration as HalDuration, Instant as HalInstant};
use freefall_sim_kernel::{Config, Duration, Sim};

use super::*;
use crate::device_config::{DEVICE_CONFIG, DeviceConfig, FeedbackCombine, FeedbackSourceConfig};
use crate::network::http::control::{SERVER_DEVICE_STATE_UPDATE, ServerDeviceStateUpdate};
use crate::tests::device_state;
use crate::ui::{UI_DEVICE_STATE_UPDATE, UIDeviceStateUpdate};

fn sources(thermocouple: bool, probe: [bool; 4], combine: FeedbackCombine) -> FeedbackSourceConfig {
    FeedbackSourceConfig { thermocouple, probe, combine }
}

const ALL: [bool; 4] = [true; 4];

#[freefall_test::test]
fn average_of_the_selected_sources() {
    let cfg = sources(true, ALL, FeedbackCombine::Average);
    let probes = [Some(100.0), Some(110.0), Some(120.0), Some(130.0)];
    assert_eq!(
        resolve_current_temp(&cfg, Some(140.0), &probes),
        Some(120.0)
    );

    let cfg = sources(true, [false; 4], FeedbackCombine::Average);
    assert_eq!(
        resolve_current_temp(&cfg, Some(140.0), &probes),
        Some(140.0)
    );

    let cfg = sources(false, [false, true, false, true], FeedbackCombine::Average);
    assert_eq!(
        resolve_current_temp(&cfg, Some(140.0), &probes),
        Some(120.0)
    );
}

#[freefall_test::test]
fn median_of_odd_and_even_counts() {
    let cfg = sources(true, [true, true, false, false], FeedbackCombine::Median);
    // 100, 300 and 110: the middle one.
    let probes = [Some(300.0), Some(110.0), None, None];
    assert_eq!(
        resolve_current_temp(&cfg, Some(100.0), &probes),
        Some(110.0)
    );

    // Four readings: the mean of the middle two.
    let cfg = sources(true, [true, true, true, false], FeedbackCombine::Median);
    let probes = [Some(300.0), Some(110.0), Some(120.0), None];
    assert_eq!(
        resolve_current_temp(&cfg, Some(100.0), &probes),
        Some(115.0)
    );
}

#[freefall_test::test]
fn midrange_is_halfway_between_extremes() {
    let cfg = sources(true, ALL, FeedbackCombine::Midrange);
    let probes = [Some(105.0), Some(150.0), Some(120.0), Some(110.0)];
    assert_eq!(
        resolve_current_temp(&cfg, Some(100.0), &probes),
        Some(125.0)
    );
}

#[freefall_test::test]
fn missing_and_non_finite_readings_are_left_out() {
    let cfg = sources(true, ALL, FeedbackCombine::Average);
    let probes = [None, Some(f32::NAN), Some(100.0), Some(f32::INFINITY)];
    assert_eq!(resolve_current_temp(&cfg, None, &probes), Some(100.0));
    assert_eq!(
        resolve_current_temp(&cfg, Some(f32::NEG_INFINITY), &probes),
        Some(100.0)
    );

    // Nothing selected has a reading: no temperature, rather than a made-up one.
    let cfg = sources(false, [true, false, false, false], FeedbackCombine::Median);
    assert_eq!(
        resolve_current_temp(&cfg, Some(100.0), &[None, Some(1.0), Some(2.0), Some(3.0)]),
        None
    );
    let cfg = sources(true, [false; 4], FeedbackCombine::Midrange);
    assert_eq!(resolve_current_temp(&cfg, Some(f32::NAN), &[None; 4]), None);
}

/// The device state task, run alone on a simulation.
struct StateTask {
    sim: Sim,
}

impl StateTask {
    fn new() -> Self {
        let mut sim = Sim::new(Config::default());
        DEVICE_CONFIG.sender().send(DeviceConfig::default());
        sim.register_firmware(|spawner| async move {
            spawner.spawn(device_state_task().unwrap());
        });
        let mut task = StateTask { sim };
        task.run();
        task
    }

    fn run(&mut self) {
        self.sim.run_for(Duration::from_millis(100));
    }

    /// An update as the HTTP API sends it.
    fn server(&mut self, update: ServerDeviceStateUpdate) {
        assert!(
            SERVER_DEVICE_STATE_UPDATE.try_send(update).is_ok(),
            "device state task not taking updates"
        );
        self.run();
    }

    /// An update as the front panel sends it.
    fn ui(&mut self, update: UIDeviceStateUpdate) {
        assert!(
            UI_DEVICE_STATE_UPDATE.try_send(update).is_ok(),
            "device state task not taking updates"
        );
        self.run();
    }

    fn probes(&mut self, probes: [Option<f32>; 4]) {
        adc::PROBE_TEMPS.signal(probes);
        self.run();
    }
}

#[freefall_test::test]
fn setpoints_and_timers_ignored_while_off() {
    let mut task = StateTask::new();
    task.probes([Some(40.0); 4]);

    task.server(ServerDeviceStateUpdate::SetTemp(Some(120.0)));
    task.server(ServerDeviceStateUpdate::SetProbeTemp(0, Some(70.0)));
    task.server(ServerDeviceStateUpdate::SetTime(
        Some(HalDuration::from_secs(600)),
        HalInstant::now(),
    ));
    task.ui(UIDeviceStateUpdate::SetTemp(Some(110.0)));
    task.ui(UIDeviceStateUpdate::SetProbeTemp(1, Some(70.0)));

    let state = device_state();
    assert!(!state.power_on);
    assert_eq!(state.set_temp, None);
    assert_eq!(state.probe_set_temp, [None; 4]);
    assert!(state.timer.is_none());

    // Once on, the same updates are taken.
    task.server(ServerDeviceStateUpdate::Power(true));
    task.server(ServerDeviceStateUpdate::SetTemp(Some(120.0)));
    task.ui(UIDeviceStateUpdate::SetProbeTemp(1, Some(70.0)));
    let state = device_state();
    assert_eq!(state.set_temp, Some(120.0));
    assert_eq!(state.probe_set_temp, [None, Some(70.0), None, None]);
}

#[freefall_test::test]
fn powering_off_ends_the_cook() {
    let mut task = StateTask::new();
    task.probes([Some(40.0); 4]);
    task.server(ServerDeviceStateUpdate::Power(true));
    task.server(ServerDeviceStateUpdate::SetTemp(Some(120.0)));
    task.server(ServerDeviceStateUpdate::SetProbeTemp(2, Some(70.0)));
    task.server(ServerDeviceStateUpdate::SetTime(
        Some(HalDuration::from_secs(600)),
        HalInstant::now(),
    ));
    task.server(ServerDeviceStateUpdate::FanPause(true));
    task.server(ServerDeviceStateUpdate::SetProbeName(
        2,
        Some("brisket".try_into().unwrap()),
    ));
    let state = device_state();
    assert!(state.power_on && state.fan_pause && state.timer.is_some());

    task.server(ServerDeviceStateUpdate::Power(false));
    let state = device_state();
    assert!(!state.power_on);
    assert_eq!(state.set_temp, None);
    assert_eq!(state.probe_set_temp, [None; 4]);
    assert!(state.timer.is_none());
    assert!(!state.fan_pause);
    // A probe's name belongs to the probe, not the cook.
    assert_eq!(
        state.probe_names[2].map(String::from),
        Some("brisket".into())
    );
}

#[freefall_test::test]
fn powering_off_from_the_panel_ends_the_cook() {
    let mut task = StateTask::new();
    task.server(ServerDeviceStateUpdate::Power(true));
    task.ui(UIDeviceStateUpdate::SetTemp(Some(120.0)));
    task.ui(UIDeviceStateUpdate::TogglePause);
    assert!(device_state().fan_pause);

    task.ui(UIDeviceStateUpdate::Power(false));
    let state = device_state();
    assert!(!state.power_on);
    assert_eq!(state.set_temp, None);
    assert!(!state.fan_pause);
}

#[freefall_test::test]
fn unplugging_a_probe_clears_its_setpoint() {
    let mut task = StateTask::new();
    task.probes([Some(40.0), Some(41.0), None, None]);
    task.server(ServerDeviceStateUpdate::Power(true));
    task.server(ServerDeviceStateUpdate::SetProbeTemp(0, Some(70.0)));
    task.server(ServerDeviceStateUpdate::SetProbeTemp(1, Some(80.0)));

    task.probes([None, Some(41.0), None, None]);
    let state = device_state();
    assert_eq!(state.probe_temp, [None, Some(41.0), None, None]);
    assert_eq!(state.probe_set_temp, [None, Some(80.0), None, None]);
}

#[freefall_test::test]
fn timer_cancelled_only_by_its_own_start_and_replaced_by_a_newer_one() {
    let mut task = StateTask::new();
    task.server(ServerDeviceStateUpdate::Power(true));
    let first = HalInstant::now();
    task.server(ServerDeviceStateUpdate::SetTime(
        Some(HalDuration::from_secs(600)),
        first,
    ));
    let start_of = || device_state().timer.map(|(_, start)| start);
    assert_eq!(start_of(), Some(first));

    // A cancel for some other (older) timer leaves this one running.
    let second = HalInstant::now();
    assert!(second > first);
    task.server(ServerDeviceStateUpdate::SetTime(None, second));
    assert_eq!(start_of(), Some(first));

    // A timer started later replaces it; one started earlier doesn't.
    task.server(ServerDeviceStateUpdate::SetTime(
        Some(HalDuration::from_secs(1200)),
        second,
    ));
    assert_eq!(start_of(), Some(second));
    task.ui(UIDeviceStateUpdate::SetTime(
        Some(HalDuration::from_secs(60)),
        first,
    ));
    assert_eq!(device_state().timer.map(|(d, _)| d.as_secs()), Some(1200));

    // Its own start time cancels it.
    task.ui(UIDeviceStateUpdate::SetTime(None, second));
    assert!(device_state().timer.is_none());
}

#[freefall_test::test]
fn sensor_readings_update_the_pit_temperature() {
    let mut task = StateTask::new();
    crate::thermocouple::THERMOCOUPLE_VALUE.signal(Some(150.0));
    task.run();
    task.probes([Some(60.0), None, None, None]);
    let state = device_state();
    assert_eq!(state.thermocouple_temp, Some(150.0));
    assert_eq!(state.probe_temp[0], Some(60.0));
    // The default feedback is the thermocouple alone.
    assert_eq!(state.current_temp, Some(150.0));

    crate::thermocouple::THERMOCOUPLE_VALUE.signal(None);
    task.run();
    assert_eq!(device_state().current_temp, None);
}

#[freefall_test::test]
fn probe_target_survives_a_short_dropout() {
    let hold = embassy_time::Duration::from_secs(10);
    let mut state = DeviceState::idle();
    let mut since = [None; 4];
    let t0 = embassy_time::Instant::from_secs(100);
    state.probe_set_temp[0] = Some(74.0);
    apply_probe_readings(&mut state, &mut since, &[Some(60.0), None, None, None], t0, hold);
    assert_eq!(state.probe_set_temp[0], Some(74.0));

    // Unplugged for 9 s: target kept, reading gone.
    let t = |s: u64| t0 + embassy_time::Duration::from_secs(s);
    apply_probe_readings(&mut state, &mut since, &[None; 4], t(1), hold);
    apply_probe_readings(&mut state, &mut since, &[None; 4], t(9), hold);
    assert_eq!(state.probe_temp[0], None);
    assert_eq!(state.probe_set_temp[0], Some(74.0));

    // Back in: the clock restarts, so another short dropout is fine too.
    apply_probe_readings(&mut state, &mut since, &[Some(61.0), None, None, None], t(10), hold);
    apply_probe_readings(&mut state, &mut since, &[None; 4], t(15), hold);
    apply_probe_readings(&mut state, &mut since, &[None; 4], t(24), hold);
    assert_eq!(state.probe_set_temp[0], Some(74.0));

    // Out for the full hold: target dropped.
    apply_probe_readings(&mut state, &mut since, &[None; 4], t(25), hold);
    assert_eq!(state.probe_set_temp[0], None);
}

#[freefall_test::test]
fn without_a_hold_a_dropout_clears_the_target_at_once() {
    let mut state = DeviceState::idle();
    let mut since = [None; 4];
    state.probe_set_temp[2] = Some(70.0);
    apply_probe_readings(&mut state, &mut since, &[None; 4], embassy_time::Instant::from_secs(5), embassy_time::Duration::from_secs(0));
    assert_eq!(state.probe_set_temp[2], None);
}
