#![no_std]
#![no_main]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is generally not safe to do with esp_hal types, especially those \
    holding buffers for the duration of a data transfer."
)]
#![deny(clippy::large_stack_frames)]

use embassy_executor::Spawner;
use embassy_time::{Duration, Timer};
use esp_hal::clock::CpuClock;
use esp_hal::mcpwm::operator::PwmPinConfig;
use esp_hal::mcpwm::timer::PwmWorkingMode;
use esp_hal::mcpwm::{McPwm, PeripheralClockConfig};
use esp_hal::time::Rate;
use esp_hal::timer::timg::TimerGroup;
use esp_hal::{gpio, spi, time};

use log::info;
use freefall_800_fw::{adc, ui_state};
use freefall_800_fw::lcd;
use freefall_800_fw::buzzer;
use freefall_800_fw::encoder::{self, Encoder, DirectionMode, EdgeMode};
use freefall_800_fw::thermocouple;


#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

extern crate alloc;

// This creates a default app-descriptor required by the esp-idf bootloader.
// For more information see: <https://docs.espressif.com/projects/esp-idf/en/stable/esp32/api-reference/system/app_image_format.html#application-description>
esp_bootloader_esp_idf::esp_app_desc!();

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
    let encoder = Encoder::new(
        peripherals.GPIO18.into(),
        peripherals.GPIO5.into(),
        EdgeMode::RisingEdge,
        DirectionMode::IncHighDecLow
    );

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
    _ = spawner.spawn(adc::adc_task(peripherals.UART1.into(), peripherals.GPIO32.into()));
    _ = spawner.spawn(encoder::encoder_task(encoder));
    _ = spawner.spawn(buzzer::buzzer_task(peripherals.LEDC, peripherals.GPIO16.into()));
    _ = spawner.spawn(thermocouple::thermocouple_task(thermo));
    _ = spawner.spawn(ui_state::ui_task());

    let mut loop_cnt = 0;

    loop {
        info!("loop count: {}", loop_cnt);

        display_state = lcd::DisplayState::new();
        display_state.set_characters_number(0, false);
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
