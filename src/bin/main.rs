#![no_std]
#![no_main]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is generally not safe to do with esp_hal types, especially those \
    holding buffers for the duration of a data transfer."
)]
#![deny(clippy::large_stack_frames)]

use core::cell::RefCell;
use embassy_executor::Spawner;
use embassy_time::{Duration, Timer};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use esp_hal::clock::CpuClock;
use esp_hal::mcpwm::operator::PwmPinConfig;
use esp_hal::mcpwm::timer::PwmWorkingMode;
use esp_hal::mcpwm::{McPwm, PeripheralClockConfig};
use esp_hal::time::Rate;
use esp_hal::timer::timg::TimerGroup;
use esp_hal::{Async, gpio, spi, time, uart};

use log::info;
use freefall_800_fw::lcd;
use freefall_800_fw::buzzer;
use freefall_800_fw::encoder;
use freefall_800_fw::thermistor;
use freefall_800_fw::thermocouple;


#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

extern crate alloc;

// This creates a default app-descriptor required by the esp-idf bootloader.
// For more information see: <https://docs.espressif.com/projects/esp-idf/en/stable/esp32/api-reference/system/app_image_format.html#application-description>
esp_bootloader_esp_idf::esp_app_desc!();

static ADC_DATA: Mutex<CriticalSectionRawMutex, RefCell<ADCData>> = Mutex::new(RefCell::new(ADCData {
    button_state: ButtonState::None,
    channels: [0u16; 5]
}));

#[derive(Debug, Clone, Copy)]
enum ButtonState {
    None,
    Timer,
    Up,
    Temp,
    Enter,
    Down
}

#[derive(Debug, Clone)]
struct ADCData {
    button_state: ButtonState,
    channels: [u16; 5],
}

fn parse_adc_data(adc_data: &[u8; 16]) -> Option<ADCData> {
    if adc_data[0] != 0xe1 {
        return None; // Invalid header byte
    }

    // Calculate checksum
    let checksum : u8 = adc_data[..15].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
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
        3951.. => ButtonState::None,
        3432..3951 => ButtonState::Timer,
        2355..3432 => ButtonState::Up,
        1292..2355 => ButtonState::Temp,
        594..1292 => ButtonState::Enter,
        0..594 => ButtonState::Down,
    };

    Some(ADCData { button_state, channels: channel_values[1..6].try_into().unwrap() })
}

#[embassy_executor::task]
async fn adc_rx_task(mut adc_uart: uart::UartRx<'static, Async>) {
    let mut local_adc_data = [0u8; 16];
    let mut buf_pos: usize = 0;

    loop {
        let mut buf = [0u8; 1];
        match embassy_time::with_timeout(Duration::from_millis(10), adc_uart.read_async(&mut buf)).await {
            Ok(adc_rslt) => match adc_rslt{
                Ok(_) => {
                    if buf_pos < local_adc_data.len() {
                        local_adc_data[buf_pos] = buf[0];
                        buf_pos = buf_pos + 1;

                        if buf_pos == local_adc_data.len() {
                            if let Some(parsed_data) = parse_adc_data(&local_adc_data) {
                                ADC_DATA.lock(|adc_data| {
                                    let mut dat = adc_data.borrow_mut();
                                    *dat = parsed_data;
                                });
                            }
                        }
                    }
                },
                Err(_) => { }// RX error, just ignore it and wait for the next iteration
            },
            Err(_) => {
                // Timeout error, clear buffer position
                buf_pos = 0;
            }
        }
    }
}

#[allow(
    clippy::large_stack_frames,
    reason = "it's not unusual to allocate larger buffers etc. in main"
)]
#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    // generator version: 1.2.0

    esp_println::logger::init_logger_from_env();

    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(config);

    esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: 98768);

    let timg0 = TimerGroup::new(peripherals.TIMG0);
    esp_rtos::start(timg0.timer0);

    info!("Embassy initialized!");

    let radio_init = esp_radio::init().expect("Failed to initialize Wi-Fi/BLE controller");
    let (mut _wifi_controller, _interfaces) =
        esp_radio::wifi::new(&radio_init, peripherals.WIFI, Default::default())
            .expect("Failed to initialize Wi-Fi controller");

    // Configure ADC UART
    let adc_uart = uart::UartRx::new(peripherals.UART1, uart::Config::default()
        .with_baudrate(9600)
        .with_baudrate_tolerance(uart::BaudrateTolerance::Closest)
        .with_data_bits(uart::DataBits::_8)
        .with_parity(uart::Parity::None)
        .with_stop_bits(uart::StopBits::_1)
        .with_hw_flow_ctrl(uart::HwFlowControl { cts: uart::CtsConfig::Disabled, rts: uart::RtsConfig::Disabled })
        .with_clock_source(uart::ClockSource::Apb)
    ).unwrap().with_rx(peripherals.GPIO32).into_async();

    // Configure display peripherals
    let mut disp_spi = spi::master::Spi::new(peripherals.SPI3, spi::master::Config::default()
        .with_frequency(time::Rate::from_mhz(1))
        .with_mode(spi::Mode::_3) // Drive on fallint edge, sample on rising edge, clock idle high
        .with_write_bit_order(spi::BitOrder::MsbFirst)
    ).unwrap()
    .with_mosi(peripherals.GPIO23)
    .with_sck(peripherals.GPIO22)
    .with_cs(peripherals.GPIO21)
    .into_async();

    let mut backlight: gpio::Output<'_> = gpio::Output::new(peripherals.GPIO13, gpio::Level::High, gpio::OutputConfig::default()
        .with_drive_mode(gpio::DriveMode::PushPull)
        .with_drive_strength(gpio::DriveStrength::_10mA)
    );

    // Configure door switch input
    let door_switch = gpio::Input::new(peripherals.GPIO25, gpio::InputConfig::default().with_pull(gpio::Pull::None));

    // Configure fan driver
    let fan_clock_cfg = PeripheralClockConfig::with_frequency(Rate::from_mhz(1)).unwrap();
    let mut fan_mcpwm = McPwm::new(peripherals.MCPWM0, fan_clock_cfg);
    fan_mcpwm.operator0.set_timer(&fan_mcpwm.timer0);
    let mut  fan = fan_mcpwm.operator0.with_pin_a(peripherals.GPIO17, PwmPinConfig::UP_ACTIVE_HIGH);
    fan_mcpwm.timer0.start(fan_clock_cfg.timer_clock_with_frequency(99, PwmWorkingMode::Increase, Rate::from_khz(1)).unwrap());
    fan.set_timestamp(0); // Initialize fan to disabled

    // Configure encoder knob
    encoder::init(peripherals.PCNT, peripherals.GPIO18.into(), peripherals.GPIO5.into());
    encoder::configure_time(esp_hal::time::Duration::from_minutes(0), esp_hal::time::Duration::from_hours(100), esp_hal::time::Duration::from_minutes(0));

    // Configure display
    lcd::init_lcd(&mut disp_spi);
    let mut display_state = lcd::DisplayState::new();
    display_state.update_display(&mut disp_spi);
    backlight.set_low(); // Turn on backlight

    // Configure thermocouple peripheral
    let thermo = thermocouple::Thermocouple::new(
        peripherals.SPI2.into(),
        peripherals.GPIO27.into(),
        peripherals.GPIO4.into()
    );

    // Spawn tasks
    _ = spawner.spawn(adc_rx_task(adc_uart));
    _ = spawner.spawn(buzzer::buzzer_task(peripherals.LEDC, peripherals.GPIO16.into()));
    _ = spawner.spawn(thermocouple::thermocouple_task(thermo));

    let mut loop_cnt = 0;

    //buzzer::beep_continuous(Duration::from_millis(50), Duration::from_millis(950));

    loop {
        let cur_data = ADC_DATA.lock(|adc_data| adc_data.borrow().clone());
        //info!("ADC data: button: {:?}, channels: {:?}", cur_data.button_state, cur_data.channels);
        //info!("loop count: {}", loop_cnt);
        let board_temp = thermistor::adc_to_degrees_c(cur_data.channels[4], thermistor::ThermistorType::BoardNTC);
        let board_temp_f = thermistor::degrees_c_to_f(thermistor::adc_to_degrees_c(cur_data.channels[4], thermistor::ThermistorType::BoardNTC));
        let mp3_f = thermistor::degrees_c_to_f(thermistor::adc_to_degrees_c(cur_data.channels[3], thermistor::ThermistorType::MeatProbe));
        info!("NTC val: {}", board_temp_f);

        if let ButtonState::Enter = cur_data.button_state {
            encoder::configure_int(0, 1000, 0);
        }

        let cur_thrmo_value= thermocouple::get_degrees_c(board_temp);
        info!("Thermo: {:?}", cur_thrmo_value);

        display_state = lcd::DisplayState::new();
        let enc_val = encoder::get_value_time().unwrap();
        display_state.set_characters_number(cur_thrmo_value.unwrap_or(10000.0) as u16, true);
        display_state.set_meat_probe(loop_cnt as u8 % 4, true);
        display_state.set_smoke(door_switch.is_high());
        if (loop_cnt % 8) == 0 {
            display_state.set_heat(true, false);
        }
        if (loop_cnt % 8) == 1 {
            display_state.set_heat(false, true);
        }
        if (loop_cnt % 8) == 3 {
            display_state.set_bluetooth(true);
        }
        if (loop_cnt % 8) == 4 {
            display_state.set_reload(true);
        }
        if (loop_cnt % 8) == 5 {
            display_state.set_time(true);
        }
        if (loop_cnt % 8) == 6 {
            display_state.set_temp(true);
        }
        display_state.update_display(&mut disp_spi);

        loop_cnt += 1;

        Timer::after(Duration::from_millis(500)).await;
    }

    // for inspiration have a look at the examples at https://github.com/esp-rs/esp-hal/tree/esp-hal-v1.0.0/examples
}
