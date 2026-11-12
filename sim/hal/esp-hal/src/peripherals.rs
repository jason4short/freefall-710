//! Peripheral singletons, as handed out by [`crate::init`].

use core::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};

macro_rules! peripherals {
    (gpio: [$($gpio:ident = $num:literal),* $(,)?], other: [$($name:ident),* $(,)?]) => {
        $(
            #[allow(non_camel_case_types)]
            #[derive(Debug)]
            pub struct $gpio<'d>(PhantomData<&'d mut ()>);

            impl $gpio<'_> {
                /// # Safety
                /// The caller must make sure nothing else is using the pin.
                pub unsafe fn steal() -> Self {
                    Self(PhantomData)
                }
            }

            impl<'d> From<$gpio<'d>> for crate::gpio::AnyPin<'d> {
                fn from(_: $gpio<'d>) -> Self {
                    crate::gpio::AnyPin::new($num)
                }
            }
        )*
        $(
            #[allow(non_camel_case_types)]
            #[derive(Debug)]
            pub struct $name<'d>(PhantomData<&'d mut ()>);
        )*

        #[allow(non_snake_case)]
        pub struct Peripherals {
            $(pub $gpio: $gpio<'static>,)*
            $(pub $name: $name<'static>,)*
        }

        impl Peripherals {
            pub(crate) fn take() -> Self {
                static TAKEN: AtomicBool = AtomicBool::new(false);
                assert!(!TAKEN.swap(true, Ordering::SeqCst), "esp_hal::init called more than once");
                Self {
                    $($gpio: $gpio(PhantomData),)*
                    $($name: $name(PhantomData),)*
                }
            }
        }
    };
}

peripherals! {
    gpio: [
        GPIO0 = 0, GPIO1 = 1, GPIO2 = 2, GPIO3 = 3, GPIO4 = 4, GPIO5 = 5,
        GPIO12 = 12, GPIO13 = 13, GPIO14 = 14, GPIO15 = 15, GPIO16 = 16, GPIO17 = 17,
        GPIO18 = 18, GPIO19 = 19, GPIO21 = 21, GPIO22 = 22, GPIO23 = 23, GPIO25 = 25,
        GPIO26 = 26, GPIO27 = 27, GPIO32 = 32, GPIO33 = 33, GPIO34 = 34, GPIO35 = 35,
        GPIO36 = 36, GPIO39 = 39,
    ],
    other: [
        DMA_I2S1, FLASH, I2S1, LEDC, MCPWM0, MCPWM1, PCNT, PSRAM, SHA, SPI2, SPI3,
        SW_INTERRUPT, TIMG0, TIMG1, UART0, UART1, UART2, WIFI,
    ]
}
