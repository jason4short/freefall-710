use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, pubsub::PubSubChannel};
use esp_hal::gpio::{AnyPin, Input, InputConfig, Pull};

#[derive(Clone)]
pub enum EncoderEventType {
    Up,
    Down
}

#[derive(Clone)]
pub struct EncoderEvent {
    pub event_type: EncoderEventType
}

pub static ENCODER_CHANNEL : PubSubChannel<CriticalSectionRawMutex, EncoderEvent, 4, 1, 1> = PubSubChannel::new();

pub enum EdgeMode {
    RisingEdge,
    FallingEdge,
    Both
}

#[derive(PartialEq)]
pub enum DirectionMode {
    IncHighDecLow,
    IncLowDecHigh,
}

pub struct Encoder<'a> {
    dir: Input<'a>,
    edge: Input<'a>,
    edge_mode: EdgeMode,
    dir_mode: DirectionMode
}

impl <'a> Encoder<'a> {
    pub fn new(dir_pin: AnyPin<'a>, edge_pin: AnyPin<'a>, edge_mode: EdgeMode, dir_mode: DirectionMode) -> Self {
        Encoder {
            dir: Input::new(dir_pin, InputConfig::default().with_pull(Pull::Up)),
            edge: Input::new(edge_pin, InputConfig::default().with_pull(Pull::Up)),
            edge_mode,
            dir_mode
        }
    }
}

#[embassy_executor::task]
pub async fn encoder_task (mut enc: Encoder<'static>) {
    let pub_channel = ENCODER_CHANNEL.publisher().unwrap();
    loop {
        enc.edge.wait_for(match enc.edge_mode {
            EdgeMode::RisingEdge => esp_hal::gpio::Event::RisingEdge,
            EdgeMode::FallingEdge => esp_hal::gpio::Event::FallingEdge,
            EdgeMode::Both => esp_hal::gpio::Event::AnyEdge
        }).await;

        pub_channel.publish(EncoderEvent {
            event_type: if enc.dir.is_high() ^ (enc.dir_mode == DirectionMode::IncHighDecLow) {
                EncoderEventType::Up
            } else {
                EncoderEventType::Down
            }
        }).await;
    }
}
