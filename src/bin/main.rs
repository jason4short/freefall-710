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
use esp_hal::timer::timg::TimerGroup;
use esp_hal::{Async, uart, gpio};

use log::info;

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

    // Figure out which button is pressed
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

    let uart1 = uart::UartRx::new(peripherals.UART1, uart::Config::default()
        .with_baudrate(9600)
        .with_baudrate_tolerance(uart::BaudrateTolerance::Closest)
        .with_data_bits(uart::DataBits::_8)
        .with_parity(uart::Parity::None)
        .with_stop_bits(uart::StopBits::_1)
        .with_hw_flow_ctrl(uart::HwFlowControl { cts: uart::CtsConfig::Disabled, rts: uart::RtsConfig::Disabled })
        .with_clock_source(uart::ClockSource::Apb)
    ).unwrap().with_rx(peripherals.GPIO32).into_async();

    let door_switch = gpio::Input::new(peripherals.GPIO25, gpio::InputConfig::default().with_pull(gpio::Pull::None));
    let buzzer = gpio::Output::new(peripherals.GPIO16, gpio::Level::Low, gpio::OutputConfig::default()
        .with_drive_mode(gpio::DriveMode::PushPull)
        .with_drive_strength(gpio::DriveStrength::_10mA)
    );
    let fan = gpio::Output::new(peripherals.GPIO17, gpio::Level::Low, gpio::OutputConfig::default()
        .with_drive_mode(gpio::DriveMode::PushPull)
        .with_drive_strength(gpio::DriveStrength::_10mA)
    );

    let backlight = gpio::Output::new(peripherals.GPIO13, gpio::Level::High, gpio::OutputConfig::default()
        .with_drive_mode(gpio::DriveMode::PushPull)
        .with_drive_strength(gpio::DriveStrength::_10mA)
    );

    // TODO: Spawn some tasks
    _ = spawner.spawn(adc_rx_task(uart1));

    loop {
        let cur_data = ADC_DATA.lock(|adc_data| adc_data.borrow().clone());
        info!("ADC data: button: {:?}, channels: {:?}", cur_data.button_state, cur_data.channels);
        Timer::after(Duration::from_millis(250)).await;
    }

    // for inspiration have a look at the examples at https://github.com/esp-rs/esp-hal/tree/esp-hal-v1.0.0/examples
}
