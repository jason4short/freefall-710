use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Timer};
use esp_hal::gpio::AnyPin;
use esp_hal::ledc::channel::ChannelIFace;
use esp_hal::ledc::timer::TimerIFace;
use esp_hal::{gpio, ledc, time};

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

enum BuzzerCommand {
    Idle,
    On,
    BeepOnce(Duration),
    BeepContinuous(Duration, Duration),
}

pub fn set_state(on: bool) {
    BUZZ_CMD.signal(if on {
        BuzzerCommand::On
    } else {
        BuzzerCommand::Idle
    });
}

pub fn beep_once(duration: Duration) {
    BUZZ_CMD.signal(BuzzerCommand::BeepOnce(duration));
}

pub fn beep_continuous(period_on: Duration, period_off: Duration) {
    BUZZ_CMD.signal(BuzzerCommand::BeepContinuous(period_on, period_off));
}

static BUZZ_CMD: Signal<CriticalSectionRawMutex, BuzzerCommand> = Signal::new();

#[embassy_executor::task]
pub async fn buzzer_task(
    ledc_peripheral: esp_hal::peripherals::LEDC<'static>,
    pin: AnyPin<'static>,
) {
    let mut buzz_ctrl = ledc::Ledc::new(ledc_peripheral);
    buzz_ctrl.set_global_slow_clock(ledc::LSGlobalClkSource::APBClk);
    let mut buzz_timer = buzz_ctrl.timer::<ledc::LowSpeed>(ledc::timer::Number::Timer0);
    buzz_timer
        .configure(ledc::timer::config::Config {
            duty: ledc::timer::config::Duty::Duty5Bit,
            clock_source: ledc::timer::LSClockSource::APBClk,
            frequency: time::Rate::from_khz(4),
        })
        .unwrap();

    let mut channel = buzz_ctrl.channel::<ledc::LowSpeed>(ledc::channel::Number::Channel0, pin);
    channel
        .configure(ledc::channel::config::Config {
            timer: &buzz_timer,
            duty_pct: 0,
            drive_mode: gpio::DriveMode::PushPull,
        })
        .unwrap();

    loop {
        match BUZZ_CMD.wait().await {
            BuzzerCommand::Idle => {
                let _ = channel.set_duty(0);
            }
            BuzzerCommand::On => {
                let _ = channel.set_duty(50);
            }
            BuzzerCommand::BeepOnce(duration) => {
                let _ = channel.set_duty(50);
                Timer::after(duration).await;
                let _ = channel.set_duty(0);
            }
            BuzzerCommand::BeepContinuous(period_on, period_off) => {
                while !BUZZ_CMD.signaled() {
                    let _ = channel.set_duty(50);
                    Timer::after(period_on).await;
                    let _ = channel.set_duty(0);
                    Timer::after(period_off).await;
                }
            }
        }
    }
}
