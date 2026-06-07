#![no_std]
#![no_main]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is generally not safe to do with esp_hal types, especially those \
    holding buffers for the duration of a data transfer."
)]
#![deny(clippy::large_stack_frames)]

use embassy_executor::Spawner;
use embassy_net::{Stack, StackResources};
use embassy_time::{Duration, Timer};
use esp_bootloader_esp_idf::partitions;
use esp_hal::clock::CpuClock;
use esp_hal::rng::Rng;
use esp_hal::timer::timg::TimerGroup;
use esp_storage::FlashStorage;
use static_cell::StaticCell;

use log::error;
use log::info;

use freefall_800_fw::{
    adc, buzzer, device_config, device_state, encoder, fan, lcd, lid_switch, server, thermocouple,
    ui_state,
};

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    error!("Panic: {:?}", info);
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
    let sw_interrupt =
        esp_hal::interrupt::software::SoftwareInterruptControl::new(peripherals.SW_INTERRUPT);
    esp_rtos::start(timg0.timer0, sw_interrupt.software_interrupt0);

    info!("Embassy initialized!");

    // Load device configuration from flash using static storage
    static FLASH: StaticCell<FlashStorage> = StaticCell::new();
    static PT_MEM: StaticCell<[u8; partitions::PARTITION_TABLE_MAX_LEN]> = StaticCell::new();

    let flash = FLASH.init(FlashStorage::new(peripherals.FLASH));
    let pt_mem = PT_MEM.init([0u8; partitions::PARTITION_TABLE_MAX_LEN]);

    // Locate the NVS partition from the on-chip partition table. esp-nvs does
    // its own partition-relative addressing, so we only need the absolute
    // offset/size here and hand it the whole flash below.
    let (nvs_offset, nvs_size) = {
        let pt = partitions::read_partition_table(flash, pt_mem)
            .expect("Could not read partition table");

        let nvs_partition_entry = pt
            .find_partition(partitions::PartitionType::Data(
                partitions::DataPartitionSubType::Nvs,
            ))
            .expect("Partition table read error")
            .expect("NVS partition not found");

        (
            nvs_partition_entry.offset() as usize,
            nvs_partition_entry.len() as usize,
        )
    };

    let mut nvs =
        esp_nvs::Nvs::new(nvs_offset, nvs_size, flash).expect("Failed to open NVS partition");
    device_config::DeviceConfig::initialize(&mut nvs);

    // Configure network stack
    let (wifi_controller, interfaces) = esp_radio::wifi::new(peripherals.WIFI, Default::default())
        .expect("Failed to initialize Wi-Fi controller");
    let wifi_device = interfaces.station;
    let rng = Rng::new();
    let seed = (rng.random() as u64) << 32 | rng.random() as u64;

    let (net_stack, runner) = embassy_net::new(
        wifi_device,
        embassy_net::Config::dhcpv4(Default::default()),
        server::RESOURCES.init(StackResources::<{ server::MAX_CONNECTIONS }>::new()),
        seed,
    );
    let net_stack: &'static Stack = server::STACK.init(net_stack);

    // Configure display peripherals
    let lcd_display = lcd::LcdDisplay::new(
        peripherals.SPI3.into(),
        peripherals.GPIO22.into(),
        peripherals.GPIO23.into(),
        peripherals.GPIO21.into(),
        peripherals.GPIO13.into(),
    );

    // Configure door switch input
    let lid_sw = lid_switch::LidSwitch::new(peripherals.GPIO25.into());

    // Configure fan controller
    let fan_ctrl = fan::FanController::new(peripherals.MCPWM0, peripherals.GPIO17.into());

    // Configure encoder knob
    let encoder = encoder::Encoder::new(
        peripherals.PCNT,
        peripherals.GPIO18.into(),
        peripherals.GPIO5.into(),
    );

    // Configure thermocouple peripheral
    let thermo = thermocouple::Thermocouple::new(
        peripherals.SPI2.into(),
        peripherals.GPIO27.into(),
        peripherals.GPIO4.into(),
    );

    // Spawn tasks and enable interrupts
    encoder.enable_interrupt();
    _ = spawner.spawn(adc::adc_task(peripherals.UART1.into(), peripherals.GPIO32.into()).unwrap());
    _ = spawner.spawn(buzzer::buzzer_task(peripherals.LEDC, peripherals.GPIO16.into()).unwrap());
    _ = spawner.spawn(thermocouple::thermocouple_task(thermo).unwrap());
    _ = spawner.spawn(lcd::lcd_display_task(lcd_display).unwrap());
    _ = spawner.spawn(lid_switch::lid_switch_task(lid_sw).unwrap());
    _ = spawner.spawn(fan::fan_control_task(fan_ctrl).unwrap());
    _ = spawner.spawn(ui_state::ui_task().unwrap());
    _ = spawner.spawn(device_config::device_config_task(nvs).unwrap());
    _ = spawner.spawn(device_state::device_state_task().unwrap());

    // Spawn network stack processes
    _ = spawner.spawn(server::l2_network_task(wifi_controller).unwrap());
    _ = spawner.spawn(server::l3_network_task(net_stack).unwrap());
    _ = spawner.spawn(server::l4_network_task(runner).unwrap());
    for _ in 0..server::MAX_CONNECTIONS - 1 {
        _ = spawner.spawn(server::l7_network_task(net_stack).unwrap());
    }

    info!("FreFall 800 firmware initialized!");

    loop {
        info!("Heap usage: {}", esp_alloc::HEAP.stats());
        Timer::after(Duration::from_secs(60)).await;
    }
}
