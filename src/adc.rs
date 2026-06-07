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

use crate::device_config::{self, DeviceConfig};
use crate::thermistor;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Button {
    Timer,
    Probe,
    Temp,
    Enter,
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
pub static BOARD_TEMP: Mutex<CriticalSectionRawMutex, RefCell<f32>> =
    Mutex::new(RefCell::new(75.0));
pub static PROBE_TEMPS: Signal<CriticalSectionRawMutex, [Option<f32>; 4]> = Signal::new();

#[derive(Debug, Clone, Copy, PartialEq)]
enum ButtonState {
    None,
    Timer,
    Probe,
    Temp,
    Enter,
    Connect,
}

impl From<ButtonState> for Option<Button> {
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
}

#[derive(Debug, Clone)]
struct ADCData {
    button_state: ButtonState,
    board_temp: u16,
    probe_temp: [Option<u16>; 4],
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
    let mut channel_values: [u16; 6] = [0u16; 6];
    for i in 0..6 {
        channel_values[i] = u16::from_be_bytes([adc_data[2 * i + 1], adc_data[2 * i + 2]]);
    }

    // Figure out which button is pressed, by mapping the values into buckets by switch.
    // See [button_multipexing_calc.ods] for derivation of the thresholds.
    let button_state = match channel_values[0] {
        3971.. => ButtonState::None,
        3452..3931 => ButtonState::Timer,
        2375..3412 => ButtonState::Probe,
        1312..2335 => ButtonState::Temp,
        624..1272 => ButtonState::Enter,
        0..574 => ButtonState::Connect,
        _ => ButtonState::None,
    };

    let probe_samples: [u16; 4] = channel_values[1..5].try_into().unwrap();

    Some(ADCData {
        button_state,
        board_temp: channel_values[5],
        probe_temp: probe_samples.map(|v| if v >= 0xff0 { None } else { Some(v) }),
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

    let button_sender = BUTTON_CHANNEL.sender();

    let mut config_rcvr = device_config::DEVICE_CONFIG.anon_receiver();

    // Thermistor sample buffers
    let mut board_temp_samples = Vec::<u16, 10>::new();
    let mut probe_temp_samples = Vec::<[Option<u16>; 4], 10>::new();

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
            Ok(adc_rslt) => match adc_rslt {
                Ok(_) => {
                    if buf_pos < adc_mesg_raw.len() {
                        adc_mesg_raw[buf_pos] = buf[0];
                        buf_pos = buf_pos + 1;

                        if buf_pos == adc_mesg_raw.len() {
                            if let Some(parsed_data) = parse_adc_data(&adc_mesg_raw) {
                                // Generate button update events
                                let timeout = if !button_timeout
                                    && ((Instant::now() - last_button_change)
                                        > Duration::from_secs(3))
                                {
                                    button_timeout = true;
                                    true
                                } else {
                                    false
                                };

                                let button_state = if prev_button_sample == parsed_data.button_state
                                {
                                    parsed_data.button_state
                                } else {
                                    prev_button_state
                                };
                                prev_button_sample = parsed_data.button_state;

                                if timeout
                                    || ((prev_button_state != button_state) && !button_timeout)
                                {
                                    if let Some(button) = Option::<Button>::from(prev_button_state)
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
                                }

                                if prev_button_state != button_state {
                                    if let Some(button) = Option::<Button>::from(button_state) {
                                        button_sender
                                            .send(ButtonEvent {
                                                button,
                                                event_type: ButtonEventType::Down,
                                            })
                                            .await;
                                    }

                                    prev_button_state = button_state;
                                    last_button_change = Instant::now();
                                    button_timeout = false;
                                }

                                let config =
                                    config_rcvr.try_get().unwrap_or_else(DeviceConfig::default);

                                // Push the latest board NTC sample into the buffer, then, if the buffer is full, calculate the NTC temperature and clear the buffer
                                _ = board_temp_samples.push(parsed_data.board_temp);
                                if board_temp_samples.is_full() {
                                    let (min, max, sum) = board_temp_samples.iter().fold(
                                        (u16::MAX, 0u16, 0u32),
                                        |(min, max, sum), &v| {
                                            (min.min(v), max.max(v), sum + v as u32)
                                        },
                                    );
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
                                                    (Some(val), (min, max, Some(sum))) => (
                                                        min.min(val),
                                                        max.max(val),
                                                        Some(sum + val as u32),
                                                    ),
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
                                            Some(thermistor::adc_to_degrees_c(
                                                avg,
                                                thermistor::ThermistorType::Probe,
                                                &config.probe_cal[probe],
                                            ))
                                        } else {
                                            None
                                        }
                                    });
                                    PROBE_TEMPS.signal(probe_temps_c);
                                    probe_temp_samples.clear();
                                }
                            }
                        }
                    }
                }
                Err(_) => {} // RX error, just ignore it and wait for the next iteration
            },
            Err(_) => {
                // Timeout error, clear buffer position
                buf_pos = 0;
            }
        }
    }
}
