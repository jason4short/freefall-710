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

#[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
use crate::lid_switch;
#[cfg(model = "electric_710")]
use crate::heater;
use crate::{adc, buzzer, device_config, device_state, encoder, network, ota, shared_flash, ui};
#[cfg(not(model = "electric_710"))]
use crate::{fan, thermocouple};

// The 710 pin map comes from the stock firmware (Ghidra) and continuity checks;
// see doc/electric_710.md. The heater relay output stays disabled unless the build
// sets FREEFALL_HEATER_ENABLE=1 (heater::OUTPUT_ENABLED).

// Holds a reference to the fan controller so the panic handler can steal it.
#[cfg(not(model = "electric_710"))]
static FAN_CTRL: AtomicPtr<fan::FanController<'static>> = AtomicPtr::new(ptr::null_mut());
// Same for the 710's heater relay.
#[cfg(model = "electric_710")]
static HEATER_RELAY: AtomicPtr<heater::HeaterRelay<'static>> = AtomicPtr::new(ptr::null_mut());

// Firmware panic handler
// Called from real panic_handler function in main. Defined here so that the
// simulator environment can also call it on panic.
pub fn on_panic(info: &dyn core::fmt::Debug) {
    // Force fan off by stealing the stored reference
    #[cfg(not(model = "electric_710"))]
    if let Some(fan_ctrl) = unsafe { FAN_CTRL.swap(ptr::null_mut(), Ordering::AcqRel).as_mut() } {
        fan_ctrl.force_stop();
    }
    // Force the heater relay open the same way
    #[cfg(model = "electric_710")]
    if let Some(relay) = unsafe { HEATER_RELAY.swap(ptr::null_mut(), Ordering::AcqRel).as_mut() } {
        relay.force_off();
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

    // 710: claim the heater relay pin (GPIO14, JTAG MTMS) and drive it low before
    // anything else runs, and hand it to the panic handler.
    #[cfg(model = "electric_710")]
    let heater_relay = {
        static HEATER_RELAY_CELL: StaticCell<heater::HeaterRelay<'static>> = StaticCell::new();
        let relay = HEATER_RELAY_CELL.init(heater::HeaterRelay::new(peripherals.GPIO14.into()));
        HEATER_RELAY.store(relay, Ordering::Release);
        relay
    };

    esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: 98768);

    let timg0 = TimerGroup::new(peripherals.TIMG0);
    let sw_interrupt =
        esp_hal::interrupt::software::SoftwareInterruptControl::new(peripherals.SW_INTERRUPT);
    esp_rtos::start(timg0.timer0, sw_interrupt.software_interrupt0);

    info!("Embassy initialized!");
    #[cfg(not(freefall_sim))]
    network::diag::note(
        &network::diag::RESET_REASON,
        format_args!("{:?}", esp_hal::system::reset_reason()),
    );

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
    #[cfg(model = "electric_710")]
    {
        let c = crate::nvs::read_last_set_c(flash.lock().await.nvs(), device_state::DEFAULT_SET_TEMP_C);
        device_state::LAST_SET_TEMP_C.lock(|cell| cell.set(c));
        // Network event log: restore it, count this boot, note why we booted.
        let mut f = flash.lock().await;
        let boots = crate::nvs::bump_boot_count(f.nvs());
        network::diag::BOOT_COUNT.store(boots, Ordering::Relaxed);
        if let Some(text) = crate::nvs::read_netlog(f.nvs()) {
            network::diag::load_netlog(&text);
        }
        drop(f);
        network::diag::log_event(false, format_args!("boot {:?}", esp_hal::system::reset_reason()));
    }

    ota::OTA
        .lock()
        .await
        .replace(ota::OtaContext::new(flash, peripherals.SHA));

    // Configure network stack
    // 710: WiFi and BLE share a ~98 KB heap, so trim the WiFi driver's buffers
    // (defaults: 10 static RX at ~1.6 KB each, 32 dynamic RX/TX, AMPDU on) to what a
    // few hundred bytes a second of telemetry needs. Country US, not the driver's CN.
    #[cfg(model = "electric_710")]
    let wifi_config = esp_radio::wifi::ControllerConfig::default()
        .with_static_rx_buf_num(5)
        .with_dynamic_rx_buf_num(16)
        .with_dynamic_tx_buf_num(16)
        .with_ampdu_rx_enable(false)
        .with_ampdu_tx_enable(false)
        .with_country_info(esp_radio::wifi::CountryInfo::from(*b"US"));
    #[cfg(not(model = "electric_710"))]
    let wifi_config = Default::default();
    #[allow(unused_mut)]
    let (mut wifi_controller, interfaces) = esp_radio::wifi::new(peripherals.WIFI, wifi_config)
        .expect("Failed to initialize Wi-Fi controller");
    // With BLE sharing the radio, coexistence needs modem sleep: WiFi wakes for
    // each DTIM beacon and the arbiter fits BLE in between. esp-radio defaults to
    // no power saving.
    #[cfg(all(model = "electric_710", feature = "ble"))]
    if let Err(e) = wifi_controller.set_power_saving(esp_radio::wifi::PowerSaveMode::Minimum) {
        error!("[wifi] couldn't enable modem sleep: {:?}", e);
    }
    // 710: BLE for WiFi setup from the phone, alongside WiFi (coex).
    #[cfg(all(model = "electric_710", feature = "ble"))]
    let ble_connector = esp_radio::ble::controller::BleConnector::new(peripherals.BT, Default::default())
        .expect("Failed to initialize BLE controller");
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

    // 710 GS1621 LCD, bit-banged by stock on CS=4 / WR=16 / DATA=17, backlight 13.
    // Same protocol as the Gravity panel, so the SPI driver applies: WR is the clock.
    // The 710 glass (font, cells, icons) is decoded in electric_710.rs.
    #[cfg(model = "electric_710")]
    let lcd_display = ui::Display::new(
        peripherals.SPI3.into(),
        peripherals.GPIO16.into(),
        peripherals.GPIO17.into(),
        peripherals.GPIO4.into(),
        peripherals.GPIO13.into(),
    );

    // Configure door switch input
    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
    let lid_sw = lid_switch::LidSwitch::new(peripherals.GPIO25.into());

    // Configure fan controller, and publish it to the panic handler
    #[cfg(not(model = "electric_710"))]
    let fan_ctrl = {
        static FAN_CTRL_CELL: StaticCell<fan::FanController<'static>> = StaticCell::new();
        #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
        let fan_pin = peripherals.GPIO17;
        #[cfg(model = "gravity_xt")]
        let fan_pin = peripherals.GPIO13;
        let fan_ctrl = FAN_CTRL_CELL.init(fan::FanController::new(peripherals.MCPWM0, fan_pin.into()));
        FAN_CTRL.store(fan_ctrl, Ordering::Release);
        fan_ctrl
    };

    // Configure encoder knob
    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    let encoder = encoder::Encoder::new(
        peripherals.PCNT,
        peripherals.GPIO18.into(),
        peripherals.GPIO5.into(),
    );

    // 710: stock attaches falling-edge ISRs to 18 and 19 (push or button on 5, unused here).
    #[cfg(model = "electric_710")]
    let encoder = encoder::Encoder::new(
        peripherals.PCNT,
        peripherals.GPIO18.into(),
        peripherals.GPIO19.into(),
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
    // 710: the panel co-processor streams on GPIO33 (stock: UART1, RX only, 9600).
    #[cfg(model = "electric_710")]
    spawner.spawn(adc::adc_task(peripherals.UART1.into(), peripherals.GPIO33.into()).unwrap());
    #[cfg(model = "electric_710")]
    spawner.spawn(adc::bench_log_task().unwrap());
    // (710: the triple-press diagnostic mode is no longer spawned; diag_710.rs is kept for bench builds.)

    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150"))]
    spawner.spawn(buzzer::buzzer_task(peripherals.LEDC, peripherals.GPIO16.into()).unwrap());
    #[cfg(model = "gravity_xt")]
    spawner.spawn(buzzer::buzzer_task(peripherals.LEDC, peripherals.GPIO15.into()).unwrap());
    // 710: stock drives the buzzer from LEDC on 26 and 27 at 4 kHz; one pin for now.
    #[cfg(model = "electric_710")]
    spawner.spawn(buzzer::buzzer_task(peripherals.LEDC, peripherals.GPIO26.into()).unwrap());

    #[cfg(not(model = "electric_710"))]
    spawner.spawn(thermocouple::thermocouple_task(thermo).unwrap());

    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
    spawner.spawn(ui::display_task(lcd_display).unwrap());

    #[cfg(model = "gravity_xt")]
    spawner.spawn(ui::display_task(tft_display).unwrap());

    #[cfg(any(model = "gravity_560", model = "gravity_800", model = "gravity_1150", model = "electric_710"))]
    spawner.spawn(lid_switch::lid_switch_task(lid_sw).unwrap());

    #[cfg(not(model = "electric_710"))]
    spawner.spawn(fan::fan_control_task(fan_ctrl).unwrap());
    // Hardware watchdog for the heater: the heater task feeds it every second; if it
    // stalls for 5 s the chip resets and the relay drops out (GPIO14 pull-down).
    #[cfg(model = "electric_710")]
    {
        let mut rtc = esp_hal::rtc_cntl::Rtc::new(peripherals.LPWR);
        rtc.rwdt.set_timeout(esp_hal::rtc_cntl::RwdtStage::Stage0, esp_hal::time::Duration::from_secs(5));
        rtc.rwdt.enable();
        spawner.spawn(heater::heater_task(heater_relay, rtc.rwdt).unwrap());
    }
    spawner.spawn(ui::ui_task().unwrap());
    spawner.spawn(device_config::device_config_task(flash).unwrap());
    #[cfg(model = "electric_710")]
    spawner.spawn(device_config::netlog_task(flash).unwrap());
    spawner.spawn(device_state::device_state_task().unwrap());
    spawner.spawn(network::network_task(wifi_controller, interfaces, seed).unwrap());
    #[cfg(all(model = "electric_710", feature = "ble"))]
    spawner.spawn(crate::ble::ble_task(ble_connector).unwrap());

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
