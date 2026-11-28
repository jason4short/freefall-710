use core::cell::RefCell;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use embassy_time::Duration;
use embassy_time::Instant;
use esp_hal::{gpio::AnyPin, uart, uart::AnyUart};
use heapless::Vec;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

#[cfg(model = "gravity_xt")]
use crate::DoorState;
use crate::device_config::{self, DeviceConfig};
use crate::thermistor;

#[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Button {
    Timer,
    Probe,
    Temp,
    Enter,
    Connect,
}

#[cfg(model = "gravity_xt")]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Button {
    Timer,
    Disp,
    Temp,
    Power,
    Connect,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ButtonEventType {
    Down,
    Up,
    Hold,
}

#[derive(Debug, Clone, Copy)]
pub struct ButtonEvent {
    pub button: Button,
    pub event_type: ButtonEventType,
}

pub static BUTTON_CHANNEL: Channel<CriticalSectionRawMutex, ButtonEvent, 2> = Channel::new();
#[cfg(model = "gravity_xt")]
pub static DOOR_STATE_SIGNAL: Signal<CriticalSectionRawMutex, (DoorState, DoorState)> =
    Signal::new();
pub static BOARD_TEMP: Mutex<CriticalSectionRawMutex, RefCell<f32>> =
    Mutex::new(RefCell::new(25.0));
pub static PROBE_TEMPS: Signal<CriticalSectionRawMutex, [Option<f32>; 4]> = Signal::new();
pub static RAW_CHANNELS: Mutex<CriticalSectionRawMutex, RefCell<Option<[u16; 7]>>> =
    Mutex::new(RefCell::new(None));

#[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
#[derive(Debug, Clone, Copy, PartialEq)]
enum ButtonState {
    None,
    Timer,
    Probe,
    Temp,
    Enter,
    Connect,
}

#[cfg(model = "gravity_xt")]
#[derive(Debug, Clone, Copy, PartialEq)]
enum ButtonState {
    None,
    Timer,
    Disp,
    Temp,
    Power,
    Connect,
}

impl From<ButtonState> for Option<Button> {
    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
    fn from(state: ButtonState) -> Self {
        match state {
            ButtonState::None => Option::None,
            ButtonState::Timer => Some(Button::Timer),
            ButtonState::Probe => Some(Button::Probe),
            ButtonState::Temp => Some(Button::Temp),
            ButtonState::Enter => Some(Button::Enter),
            ButtonState::Connect => Some(Button::Connect),
        }
    }

    #[cfg(model = "gravity_xt")]
    fn from(state: ButtonState) -> Self {
        match state {
            ButtonState::None => Option::None,
            ButtonState::Timer => Some(Button::Timer),
            ButtonState::Disp => Some(Button::Disp),
            ButtonState::Temp => Some(Button::Temp),
            ButtonState::Power => Some(Button::Power),
            ButtonState::Connect => Some(Button::Connect),
        }
    }
}

#[derive(Debug, Clone)]
struct ADCData {
    channel_values: [u16; 7],
    button_state: ButtonState,
    board_temp: u16,
    probe_temp: [Option<u16>; 4],
    /// 710 cabinet sensor (channel 5); None when open or shorted.
    #[cfg(model = "electric_710")]
    chamber: Option<u16>,
    #[cfg(model = "gravity_xt")]
    hopper_lid: DoorState,
    #[cfg(model = "gravity_xt")]
    ash_door: DoorState,
}

fn parse_adc_data(adc_data: &[u8; 16]) -> Option<ADCData> {
    if adc_data[0] != 0xe1 {
        return None; // Invalid header byte
    }

    // Calculate checksum
    let checksum: u8 = adc_data[..15]
        .iter()
        .fold(0u8, |acc, &b| acc.wrapping_add(b));
    if checksum != adc_data[15] {
        return None; // Invalid checksum
    }

    // Get the raw ADC channel values
    let mut channel_values: [u16; 7] = [0u16; 7];
    for i in 0..7 {
        channel_values[i] = u16::from_be_bytes([adc_data[2 * i + 1], adc_data[2 * i + 2]]);
    }

    // Figure out which button is pressed, by mapping the values into buckets by switch.
    // See [button_multipexing_calc.ods] for derivation of the thresholds.
    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    let button_state = match channel_values[0] {
        3971.. => ButtonState::None,
        3452..3931 => ButtonState::Timer,
        2375..3412 => ButtonState::Probe,
        1312..2335 => ButtonState::Temp,
        624..1272 => ButtonState::Enter,
        0..574 => ButtonState::Connect,
        _ => ButtonState::None,
    };
    #[cfg(model = "gravity_xt")]
    let button_state = match channel_values[0] {
        3951.. => ButtonState::None,
        3452..3931 => ButtonState::Timer,
        2335..3412 => ButtonState::Disp,
        1272..2295 => ButtonState::Temp,
        614..1232 => ButtonState::Power,
        0..574 => ButtonState::Connect,
        _ => ButtonState::None,
    };

    // 710: five keys on a direction pad, confirmed on the bench (doc/electric_710.md):
    // Left = Temp, Right = Timer, Up = Probe, Down = Connect, Center = Power (Enter).
    #[cfg(model = "electric_710")]
    let button_state = match crate::electric_710::decode_keys(channel_values[0]) {
        crate::electric_710::PanelKeys::Key01 => ButtonState::Temp,
        crate::electric_710::PanelKeys::Key02 => ButtonState::Timer,
        crate::electric_710::PanelKeys::Key04 => ButtonState::Probe,
        crate::electric_710::PanelKeys::Key08 => ButtonState::Connect,
        crate::electric_710::PanelKeys::Key10 => ButtonState::Enter,
        _ => ButtonState::None,
    };

    // Door switch states
    #[cfg(model = "gravity_xt")]
    let (hopper_lid, ash_door) = match channel_values[3] {
        3900.. => (DoorState::Open, DoorState::Open),
        2451..2999 => (DoorState::Open, DoorState::Closed),
        1901..2199 => (DoorState::Closed, DoorState::Open),
        0..1799 => (DoorState::Closed, DoorState::Closed),
        _ => (DoorState::Closed, DoorState::Closed),
    };

    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    let probe_samples: [u16; 4] = channel_values[1..5].try_into().unwrap();
    #[cfg(model = "gravity_xt")]
    let probe_samples: [u16; 4] = [
        channel_values[6],
        channel_values[4],
        channel_values[2],
        channel_values[1],
    ];

    #[cfg(model = "electric_710")]
    let probe_samples: [u16; 4] = crate::electric_710::probe_channels(&channel_values);

    Some(ADCData {
        channel_values,
        button_state,
        #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
        board_temp: channel_values[5],
        #[cfg(model = "gravity_xt")]
        board_temp: channel_values[5],
        // The 710 has no board NTC; channel 6 is unused by the stock firmware.
        #[cfg(model = "electric_710")]
        board_temp: channel_values[6],
        #[cfg(not(model = "electric_710"))]
        probe_temp: probe_samples.map(|v| if v >= 0xff0 { None } else { Some(v) }),
        #[cfg(model = "electric_710")]
        probe_temp: probe_samples.map(|v| crate::electric_710::raw_to_c(v).map(|_| v)),
        #[cfg(model = "electric_710")]
        chamber: {
            let v = crate::electric_710::chamber_channel(&channel_values);
            crate::electric_710::raw_to_c(v).map(|_| v)
        },
        #[cfg(model = "gravity_xt")]
        hopper_lid,
        #[cfg(model = "gravity_xt")]
        ash_door,
    })
}

#[embassy_executor::task]
pub async fn adc_task(uart_periph: AnyUart<'static>, rx_pin: AnyPin<'static>) {
    let mut adc_mesg_raw = [0u8; 16];
    let mut buf_pos: usize = 0;

    // Button state tracking
    let mut prev_button_state = ButtonState::None;
    let mut prev_button_sample = ButtonState::None;
    let mut last_button_change = Instant::now();
    let mut button_timeout = false;

    // Door switch state tracking
    #[cfg(model = "gravity_xt")]
    let mut prev_hopper_lid_state = DoorState::Closed;
    #[cfg(model = "gravity_xt")]
    let mut prev_ash_door_state = DoorState::Closed;

    let button_sender = BUTTON_CHANNEL.sender();
    // Set while a press is only waking the display (710 fire screen).
    #[allow(unused_mut)]
    let mut swallow_press = false;

    let mut config_rcvr = device_config::DEVICE_CONFIG.anon_receiver();

    // Thermistor sample buffers
    let mut board_temp_samples = Vec::<u16, 10>::new();
    let mut probe_temp_samples = Vec::<[Option<u16>; 4], 10>::new();
    #[cfg(model = "electric_710")]
    let mut chamber_samples = Vec::<Option<u16>, 10>::new();

    let mut adc_uart = uart::UartRx::new(
        uart_periph,
        uart::Config::default()
            .with_baudrate(9600)
            .with_baudrate_tolerance(uart::BaudrateTolerance::Closest)
            .with_data_bits(uart::DataBits::_8)
            .with_parity(uart::Parity::None)
            .with_stop_bits(uart::StopBits::_1)
            .with_hw_flow_ctrl(uart::HwFlowControl {
                cts: uart::CtsConfig::Disabled,
                rts: uart::RtsConfig::Disabled,
            })
            .with_clock_source(uart::ClockSource::Apb),
    )
    .unwrap()
    .with_rx(rx_pin)
    .into_async();

    loop {
        let mut buf = [0u8; 1];
        match embassy_time::with_timeout(Duration::from_millis(10), adc_uart.read_async(&mut buf))
            .await
        {
            Ok(adc_rslt) => {
                // Ignore RX errors; only accumulate bytes on a successful read
                if adc_rslt.is_ok() && buf_pos < adc_mesg_raw.len() {
                    adc_mesg_raw[buf_pos] = buf[0];
                    buf_pos += 1;

                    if buf_pos == adc_mesg_raw.len()
                        && let Some(parsed_data) = parse_adc_data(&adc_mesg_raw)
                    {
                        RAW_CHANNELS.lock(|raw| raw.replace(Some(parsed_data.channel_values)));
                        #[cfg(model = "electric_710")]
                        if !matches!(parsed_data.button_state, ButtonState::None) {
                            crate::heater::LOCAL_ARMED.store(true, core::sync::atomic::Ordering::Relaxed);
                        }
                        #[cfg(all(model = "electric_710", feature = "ble"))]
                        if matches!(parsed_data.button_state, ButtonState::Connect) {
                            crate::ble::CONNECT_PRESSED_S
                                .store((Instant::now().as_secs() as u32).max(1), core::sync::atomic::Ordering::Relaxed);
                        }

                        // Generate button update events
                        let timeout = if !button_timeout
                            && ((Instant::now() - last_button_change) > Duration::from_secs(3))
                        {
                            button_timeout = true;
                            true
                        } else {
                            false
                        };

                        let button_state = if prev_button_sample == parsed_data.button_state {
                            parsed_data.button_state
                        } else {
                            prev_button_state
                        };
                        prev_button_sample = parsed_data.button_state;

                        if (timeout || ((prev_button_state != button_state) && !button_timeout))
                            && let Some(button) = Option::<Button>::from(prev_button_state)
                            && !swallow_press
                        {
                            let event = ButtonEvent {
                                button,
                                event_type: if timeout {
                                    ButtonEventType::Hold
                                } else {
                                    ButtonEventType::Up
                                },
                            };
                            button_sender.send(event).await;
                        }

                        if prev_button_state != button_state {
                            if let Some(button) = Option::<Button>::from(button_state) {
                                // 710: while the fire screen shows, the first press only
                                // wakes the display (so a tap can't change the setpoint).
                                #[cfg(model = "electric_710")]
                                {
                                    swallow_press = crate::diag_710::display_asleep();
                                    crate::diag_710::wake();
                                }
                                if !swallow_press {
                                    button_sender
                                        .send(ButtonEvent { button, event_type: ButtonEventType::Down })
                                        .await;
                                }
                            }

                            prev_button_state = button_state;
                            last_button_change = Instant::now();
                            button_timeout = false;
                        }

                        // Generate door switch updates
                        #[cfg(model = "gravity_xt")]
                        if (prev_hopper_lid_state != parsed_data.hopper_lid)
                            || (prev_ash_door_state != parsed_data.ash_door)
                        {
                            DOOR_STATE_SIGNAL
                                .signal((parsed_data.hopper_lid, parsed_data.ash_door));
                            prev_hopper_lid_state = parsed_data.hopper_lid;
                            prev_ash_door_state = parsed_data.ash_door;
                        }

                        let config = config_rcvr.try_get().unwrap_or_else(DeviceConfig::default);

                        // Push the latest board NTC sample into the buffer, then, if the buffer is full, calculate the NTC temperature and clear the buffer
                        _ = board_temp_samples.push(parsed_data.board_temp);
                        if board_temp_samples.is_full() {
                            let (min, max, sum) = board_temp_samples
                                .iter()
                                .fold((u16::MAX, 0u16, 0u32), |(min, max, sum), &v| {
                                    (min.min(v), max.max(v), sum + v as u32)
                                });
                            let avg = ((sum - min as u32 - max as u32)
                                / (board_temp_samples.len() as u32 - 2))
                                as u16;
                            BOARD_TEMP.lock(|temp| {
                                temp.replace(thermistor::adc_to_degrees_c(
                                    avg,
                                    thermistor::ThermistorType::BoardNTC,
                                    &config.board_ntc_cal,
                                ))
                            });
                            board_temp_samples.clear();
                        }

                        // Push the latest probe samples into the buffer, then, if the buffer is full, calculate the NTC temperature and clear the buffer
                        // To simplify the signaling to other components, all four channels are accumulated together
                        _ = probe_temp_samples.push(parsed_data.probe_temp);
                        if probe_temp_samples.is_full() {
                            let res = probe_temp_samples.iter().fold(
                                [(u16::MAX, 0u16, Some(0u32)); 4],
                                |mut acc, &v| {
                                    for probe in 0..4 {
                                        acc[probe] = match (v[probe], acc[probe]) {
                                            (Some(val), (min, max, Some(sum))) => {
                                                (min.min(val), max.max(val), Some(sum + val as u32))
                                            }
                                            (_, (min, max, _)) => (min, max, None),
                                        }
                                    }
                                    acc
                                },
                            );

                            let probe_temps_c = core::array::from_fn(|probe| {
                                let (min, max, sum) = res[probe];
                                if let Some(sum) = sum {
                                    let avg = ((sum - min as u32 - max as u32)
                                        / (probe_temp_samples.len() as u32 - 2))
                                        as u16;
                                    #[cfg(not(model = "electric_710"))]
                                    let c = Some(thermistor::adc_to_degrees_c(
                                        avg,
                                        thermistor::ThermistorType::Probe,
                                        &config.probe_cal[probe],
                                    ));
                                    #[cfg(model = "electric_710")]
                                    let c = crate::electric_710::raw_to_c(avg);
                                    c
                                } else {
                                    None
                                }
                            });
                            PROBE_TEMPS.signal(probe_temps_c);
                            probe_temp_samples.clear();
                        }

                        // 710 chamber: drop min and max of 10, average the rest (as stock),
                        // then publish it as the grill temperature and stamp it for the heater.
                        #[cfg(model = "electric_710")]
                        {
                            _ = chamber_samples.push(parsed_data.chamber);
                            if chamber_samples.is_full() {
                                let chamber_c = if chamber_samples.iter().all(Option::is_some) {
                                    let vals = chamber_samples.iter().flatten();
                                    let (min, max, sum) = vals.fold(
                                        (u16::MAX, 0u16, 0u32),
                                        |(min, max, sum), &v| (min.min(v), max.max(v), sum + v as u32),
                                    );
                                    let avg = ((sum - min as u32 - max as u32)
                                        / (chamber_samples.len() as u32 - 2))
                                        as u16;
                                    crate::electric_710::raw_to_c(avg)
                                } else {
                                    None
                                };
                                crate::thermocouple::THERMOCOUPLE_VALUE.signal(chamber_c);
                                crate::heater::CHAMBER_SAMPLE.lock(|c| {
                                    c.replace(chamber_c.map(|t| (t, Instant::now().as_millis())))
                                });
                                chamber_samples.clear();
                            }
                        }
                    }
                }
            }
            Err(_) => {
                // Timeout error, clear buffer position
                buf_pos = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use freefall_sim_kernel::{Config, Duration, Sim};

    use super::*;
    use crate::tests::{PARTITION_CSV_PATH, tb};

    /// A frame as the front-panel ADC sends it: header, seven big-endian
    /// channels, checksum.
    fn frame(channels: [u16; 7]) -> [u8; 16] {
        let mut frame = [0u8; 16];
        frame[0] = 0xe1;
        for (i, value) in channels.iter().enumerate() {
            frame[2 * i + 1..2 * i + 3].copy_from_slice(&value.to_be_bytes());
        }
        frame[15] = frame[..15].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        frame
    }

    /// Unit test: a plain function, called directly. Nothing is simulated.
    #[freefall_test::test]
    fn frames_are_decoded_and_corrupt_ones_rejected() {
        // Probe 0 at 1000, probe 2 at 2000, the others unplugged, the board at 2048.
        #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
        let good = frame([4095, 1000, 0xff0, 2000, 4095, 2048, 0]);
        #[cfg(model = "gravity_xt")]
        let good = frame([4095, 4095, 2000, 0, 0xff0, 2048, 1000]);
        let data = parse_adc_data(&good).unwrap();
        assert_eq!(data.button_state, ButtonState::None);
        assert_eq!(data.probe_temp, [Some(1000), None, Some(2000), None]);
        assert_eq!(data.board_temp, 2048);

        let mut bad_checksum = good;
        bad_checksum[15] ^= 0x01;
        assert!(parse_adc_data(&bad_checksum).is_none());
    }

    /// The button the test presses, as the testbench and the firmware name it.
    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    const BUTTON: (tb::Button, Button) = (tb::Button::Enter, Button::Enter);
    #[cfg(model = "gravity_xt")]
    const BUTTON: (tb::Button, Button) = (tb::Button::Power, Button::Power);

    /// Stand alone ADC task test
    /// Check probes and button presses are correctly published.
    #[freefall_test::test]
    fn task_reports_probes_and_buttons() {
        let mut sim = Sim::new(Config::default());
        let mut board = tb::TestBench::new(&mut sim, PARTITION_CSV_PATH);
        let peripherals = esp_hal::init(esp_hal::Config::default());
        #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
        let rx_pin = peripherals.GPIO32.into();
        #[cfg(model = "gravity_xt")]
        let rx_pin = peripherals.GPIO35.into();
        sim.register_firmware(|spawner| async move {
            spawner.spawn(adc_task(peripherals.UART1.into(), rx_pin).unwrap());
        });

        board.set_probe_c(0, Some(60.0));
        board.set_probe_c(2, Some(95.0));
        sim.run_for(Duration::from_secs(2));

        let probes = PROBE_TEMPS
            .try_take()
            .expect("no probe temperatures published");
        assert!((probes[0].unwrap() - 60.0).abs() < 0.2, "{probes:?}");
        assert!((probes[2].unwrap() - 95.0).abs() < 0.2, "{probes:?}");
        assert_eq!((probes[1], probes[3]), (None, None));
        assert!(
            BUTTON_CHANNEL.try_receive().is_err(),
            "button event with no button held"
        );

        board.set_button(BUTTON.0);
        sim.run_for(Duration::from_millis(300));
        board.set_button(tb::Button::None);
        sim.run_for(Duration::from_millis(300));

        let down = BUTTON_CHANNEL.try_receive().expect("no button down event");
        assert_eq!(
            (down.button, down.event_type),
            (BUTTON.1, ButtonEventType::Down)
        );
        let up = BUTTON_CHANNEL.try_receive().expect("no button up event");
        assert_eq!((up.button, up.event_type), (BUTTON.1, ButtonEventType::Up));
    }

    /// Stand alone ADC task test
    /// Check each combination of the door switches is published.
    #[cfg(model = "gravity_xt")]
    #[freefall_test::test]
    fn task_reports_door_switches() {
        let mut sim = Sim::new(Config::default());
        let mut board = tb::TestBench::new(&mut sim, PARTITION_CSV_PATH);
        let peripherals = esp_hal::init(esp_hal::Config::default());
        sim.register_firmware(|spawner| async move {
            spawner.spawn(adc_task(peripherals.UART1.into(), peripherals.GPIO35.into()).unwrap());
        });
        sim.run_for(Duration::from_millis(300));
        assert!(
            DOOR_STATE_SIGNAL.try_take().is_none(),
            "door change published with both doors closed"
        );

        let state = |open| {
            if open {
                DoorState::Open
            } else {
                DoorState::Closed
            }
        };
        for (hopper_lid_open, ash_door_open) in
            [(true, false), (true, true), (false, true), (false, false)]
        {
            board.set_hopper_lid_open(hopper_lid_open);
            board.set_ash_door_open(ash_door_open);
            sim.run_for(Duration::from_millis(300));
            assert_eq!(
                DOOR_STATE_SIGNAL.try_take(),
                Some((state(hopper_lid_open), state(ash_door_open))),
                "hopper lid open {hopper_lid_open}, ash door open {ash_door_open}"
            );
        }
    }
}

/// 710 bring-up: logs the panel's raw channels with decoded keys and temperatures
/// every 2 s, and at once when a key changes, plus net knob detents. Lets keys,
/// probes, chamber and knob be checked over the serial log with no WiFi.
#[cfg(model = "electric_710")]
#[embassy_executor::task]
pub async fn bench_log_task() {
    use crate::electric_710::{chamber_channel, decode_keys, probe_channels, raw_to_c};
    let mut last_keys = None;
    let mut last_print = Instant::now();
    let mut last_detents = 0;
    let fmt = |v: u16| -> heapless::String<12> {
        let mut s = heapless::String::new();
        let _ = match raw_to_c(v) {
            Some(c) => core::fmt::write(&mut s, format_args!("{:.0}F", c * 1.8 + 32.0)),
            None => core::fmt::write(&mut s, format_args!("--")),
        };
        s
    };
    loop {
        embassy_time::Timer::after_millis(100).await;
        let detents = crate::encoder::ENCODER_DETENTS.load(core::sync::atomic::Ordering::Relaxed);
        if detents != last_detents {
            info!("[bench] knob {:+} (net {})", detents - last_detents, detents);
            last_detents = detents;
        }
        let raw = RAW_CHANNELS.lock(|r| *r.borrow());
        let Some(ch) = raw else {
            if Instant::now() - last_print > Duration::from_secs(5) {
                info!("[bench] no panel frames on GPIO33 yet");
                last_print = Instant::now();
            }
            continue;
        };
        let keys = decode_keys(ch[0]);
        let changed = last_keys != Some(keys);
        if changed || Instant::now() - last_print > Duration::from_secs(2) {
            let p = probe_channels(&ch);
            info!(
                "[bench] keys {:?} (ch0 {}) chamber {} ({}) probes 1:{} 2:{} 3:{} 4:{} raw {:?}",
                keys, ch[0], fmt(chamber_channel(&ch)), chamber_channel(&ch),
                fmt(p[0]), fmt(p[1]), fmt(p[2]), fmt(p[3]), ch
            );
            last_keys = Some(keys);
            last_print = Instant::now();
        }
    }
}
