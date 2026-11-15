//! Attribute macros of the Espressif crates, as the host build needs them.

use proc_macro::TokenStream;

/// `#[esp_hal::ram]`: places an item in RAM on the target. No effect on the host.
#[proc_macro_attribute]
pub fn ram(_args: TokenStream, item: TokenStream) -> TokenStream {
    item
}

/// `#[esp_hal::handler]`: marks an interrupt handler. On the host the function
/// is left as it is and the peripheral model calls it directly.
#[proc_macro_attribute]
pub fn handler(_args: TokenStream, item: TokenStream) -> TokenStream {
    item
}
