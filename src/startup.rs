use core::ptr;
use core::sync::atomic::{AtomicPtr, Ordering};

use embassy_executor::Spawner;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::{Duration, Timer};
use esp_bootloader_esp_idf::partitions::PARTITION_TABLE_MAX_LEN;
use esp_hal::clock::CpuClock;
use esp_hal::rng::Rng;
use esp_hal::timer::timg::TimerGroup;
use esp_storage::FlashStorage;
use static_cell::StaticCell;

use log::{error, info};

#[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
use crate::lid_switch;
use crate::{
    adc, buzzer, device_config, device_state, encoder, fan, network, ota, shared_flash,
    thermocouple, ui,
};

// The 710 port is being brought up: its pin map comes from the stock firmware
// dump and continuity checks, not from the Gravity boards. See doc/electric_710.md.
#[cfg(model = "electric_710")]
compile_error!(
    "electric_710: pin map not verified yet. Dump the stock firmware and fill in doc/electric_710.md first."
);

// Holds a reference to the fan controller so the panic handler can steal it.
static FAN_CTRL: AtomicPtr<fan::FanController<'static>> = AtomicPtr::new(ptr::null_mut());

// Firmware panic handler
// Called from real panic_handler function in main. Defined here so that the
// simulator environment can also call it on panic.
pub fn on_panic(info: &dyn core::fmt::Debug) {
    // Force fan off by stealing the stored reference
    if let Some(fan_ctrl) = unsafe { FAN_CTRL.swap(ptr::null_mut(), Ordering::AcqRel).as_mut() } {
        fan_ctrl.force_stop();
    }

    error!("Panic: {:?}", info);

    esp_hal::system::software_reset()
}

#[allow(
    clippy::large_stack_frames,
    reason = "it's not unusual to allocate larger buffers etc. in main"
)]
pub async fn run(spawner: Spawner) -> ! {
    // generator version: 1.2.0

    esp_println::logger::init_logger_from_env();

    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(config);

    esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: 98768);

    let timg0 = TimerGroup::new(peripherals.TIMG0);
    let sw_interrupt =
        esp_hal::interrupt::software::SoftwareInterruptControl::new(peripherals.SW_INTERRUPT);
    esp_rtos::start(timg0.timer0, sw_interrupt.software_interrupt0);

    info!("Embassy initialized!");

    // Set up the display first, enabling PSRAM changes the flash cache configuration.
    #[cfg(model = "gravity_xt")]
    let tft_display = ui::Display::new(
        peripherals.I2S1,
        peripherals.DMA_I2S1,
        peripherals.PSRAM,
        ui::DisplayPins {
            bus: ui::BusPins {
                data: [
                    peripherals.GPIO19.into(),
                    peripherals.GPIO21.into(),
                    peripherals.GPIO26.into(),
                    peripherals.GPIO22.into(),
                    peripherals.GPIO12.into(),
                    peripherals.GPIO33.into(),
                    peripherals.GPIO25.into(),
                    peripherals.GPIO27.into(),
                ],
                wr: peripherals.GPIO18.into(),
                dc: peripherals.GPIO5.into(),
                cs: peripherals.GPIO2.into(),
                rd: peripherals.GPIO0.into(),
            },
            reset: peripherals.GPIO4.into(),
            backlight: peripherals.GPIO32.into(),
        },
    );

    static PT_MEM: StaticCell<[u8; PARTITION_TABLE_MAX_LEN]> = StaticCell::new();
    static FLASH: StaticCell<Mutex<CriticalSectionRawMutex, shared_flash::SharedFlash>> =
        StaticCell::new();

    let flash = FLASH.init(Mutex::new(shared_flash::SharedFlash::new(
        FlashStorage::new(peripherals.FLASH),
        PT_MEM.init([0; PARTITION_TABLE_MAX_LEN]),
    )));
    device_config::DeviceConfig::initialize(flash.lock().await.nvs());

    ota::OTA
        .lock()
        .await
        .replace(ota::OtaContext::new(flash, peripherals.SHA));

    // Configure network stack
    let (wifi_controller, interfaces) = esp_radio::wifi::new(peripherals.WIFI, Default::default())
        .expect("Failed to initialize Wi-Fi controller");
    let rng = Rng::new();
    let seed = (rng.random() as u64) << 32 | rng.random() as u64;

    // Configure display peripherals
    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    let lcd_display = ui::Display::new(
        peripherals.SPI3.into(),
        peripherals.GPIO22.into(),
        peripherals.GPIO23.into(),
        peripherals.GPIO21.into(),
        peripherals.GPIO13.into(),
    );

    // Configure door switch input
    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    let lid_sw = lid_switch::LidSwitch::new(peripherals.GPIO25.into());

    // Configure fan controller, and publish it to the panic handler
    static FAN_CTRL_CELL: StaticCell<fan::FanController<'static>> = StaticCell::new();
    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    let fan_pin = peripherals.GPIO17;
    #[cfg(model = "gravity_xt")]
    let fan_pin = peripherals.GPIO13;
    let fan_ctrl = FAN_CTRL_CELL.init(fan::FanController::new(peripherals.MCPWM0, fan_pin.into()));
    FAN_CTRL.store(fan_ctrl, Ordering::Release);

    // Configure encoder knob
    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    let encoder = encoder::Encoder::new(
        peripherals.PCNT,
        peripherals.GPIO18.into(),
        peripherals.GPIO5.into(),
    );

    #[cfg(model = "gravity_xt")]
    let encoder = encoder::Encoder::new(
        peripherals.PCNT,
        peripherals.GPIO34.into(),
        peripherals.GPIO39.into(),
    );

    // Configure thermocouple peripheral
    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    let thermo = thermocouple::Thermocouple::new(
        peripherals.SPI2.into(),
        peripherals.GPIO27.into(),
        peripherals.GPIO4.into(),
    );

    #[cfg(model = "gravity_xt")]
    let thermo = thermocouple::Thermocouple::new(
        peripherals.SPI2.into(),
        peripherals.GPIO23.into(),
        peripherals.GPIO14.into(),
    );

    // Spawn tasks and enable interrupts
    encoder.enable_interrupt();

    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    spawner.spawn(adc::adc_task(peripherals.UART1.into(), peripherals.GPIO32.into()).unwrap());
    #[cfg(model = "gravity_xt")]
    spawner.spawn(adc::adc_task(peripherals.UART1.into(), peripherals.GPIO35.into()).unwrap());

    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    spawner.spawn(buzzer::buzzer_task(peripherals.LEDC, peripherals.GPIO16.into()).unwrap());
    #[cfg(model = "gravity_xt")]
    spawner.spawn(buzzer::buzzer_task(peripherals.LEDC, peripherals.GPIO15.into()).unwrap());

    spawner.spawn(thermocouple::thermocouple_task(thermo).unwrap());

    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    spawner.spawn(ui::display_task(lcd_display).unwrap());

    #[cfg(model = "gravity_xt")]
    spawner.spawn(ui::display_task(tft_display).unwrap());

    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    spawner.spawn(lid_switch::lid_switch_task(lid_sw).unwrap());

    spawner.spawn(fan::fan_control_task(fan_ctrl).unwrap());
    spawner.spawn(ui::ui_task().unwrap());
    spawner.spawn(device_config::device_config_task(flash).unwrap());
    spawner.spawn(device_state::device_state_task().unwrap());
    spawner.spawn(network::network_task(wifi_controller, interfaces, seed).unwrap());

    // After an OTA, confirm the new firmware once healthy or roll back on timeout.
    spawner.spawn(ota::boot_check_task().unwrap());

    info!("{} firmware initialized!", env!("HW_MODEL_NAME"));
    info!("HW Model: {}", env!("MODEL"));
    info!("Version: {}", env!("CARGO_PKG_VERSION"));
    info!("Build SHA: {}", env!("GIT_SHA"));
    info!("Build Branch: {}", env!("GIT_BRANCH"));
    info!("Build Time: {}", env!("BUILD_TIME"));

    loop {
        info!("Heap usage: {}", esp_alloc::HEAP.stats());
        Timer::after(Duration::from_secs(60)).await;
    }
}
