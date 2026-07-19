use embassy_net::Runner;
use esp_radio::wifi::Interface;

// Allow unused log::info import we don't need to add every time for debugging
#[allow(unused_imports)]
use log::info;

/// Drives the embassy-net stack's packet processing. Never returns.
pub async fn run(mut runner: Runner<'_, Interface<'_>>) {
    runner.run().await
}
