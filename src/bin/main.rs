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
use esp_hal::gpio;

use log::info;

use freefall_800_fw::{
    adc,
    lcd,
    buzzer,
    encoder,
    thermocouple,
    device_state,
    ui_state,
};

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
    let lcd_display = lcd::LcdDisplay::new(
        peripherals.SPI3.into(),
        peripherals.GPIO22.into(),
        peripherals.GPIO23.into(),
        peripherals.GPIO21.into(),
        peripherals.GPIO13.into()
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
    let encoder = encoder::Encoder::new(
        peripherals.GPIO18.into(),
        peripherals.GPIO5.into(),
        encoder::EdgeMode::RisingEdge,
        encoder::DirectionMode::IncHighDecLow
    );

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
    _ = spawner.spawn(lcd::lcd_display_task(lcd_display));
    _ = spawner.spawn(ui_state::ui_task());
    _ = spawner.spawn(device_state::device_state_task());

    let mut loop_cnt = 0;

    loop {
        info!("loop count: {}", loop_cnt);

        loop_cnt += 1;

        Timer::after(Duration::from_millis(500)).await;
    }

    // for inspiration have a look at the examples at https://github.com/esp-rs/esp-hal/tree/esp-hal-v1.0.0/examples
}
