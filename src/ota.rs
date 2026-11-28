extern crate alloc;

use alloc::vec;
use embassy_futures::join::join;
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::{Duration, Timer};
use embedded_io_async::Read;
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
use esp_bootloader_esp_idf::ota::{Ota, OtaImageState};
use esp_bootloader_esp_idf::partitions::{AppPartitionSubType, PartitionEntry};
use esp_hal::peripherals::SHA;
use esp_hal::sha::{Sha, Sha256};
use esp_storage::FlashStorage;
use log::{error, info};

#[cfg_attr(model = "electric_710", allow(unused_imports))]
use crate::device_state;
use crate::network;
use crate::shared_flash;

/// Flash sector / erase granularity.
const SECTOR: usize = 4096;
/// Flash write granularity (word size). Write lengths must be a multiple of
/// this; the final (partial) sector is padded up to it. Power of two.
const WRITE_ALIGN: usize = 4;
/// esp-idf application image magic byte (first byte of the image header).
const IMAGE_MAGIC: u8 = 0xE9;
/// Length of the SHA-256 digest appended to the image.
const SHA_LEN: usize = 32;
/// Number of OTA app slots (ota_0, ota_1).
const OTA_SLOTS: usize = 2;
/// Smallest plausible image (header + a segment + checksum + appended SHA-256).
/// Also guards `len - SHA_LEN` against underflow.
const MIN_IMAGE_LEN: usize = 1024;

/// The OTA subsystem, initialized once at boot and reachable by the HTTP
/// endpoint and the boot-confirmation watchdog. `try_lock` enforces single-flight.
pub static OTA: Mutex<CriticalSectionRawMutex, Option<OtaContext>> = Mutex::new(None);

#[derive(Debug)]
pub enum OtaError {
    /// `Content-Length` was too small to be a valid image.
    TooSmall,
    /// Image is larger than the target OTA partition.
    TooLarge,
    /// The body ended before `Content-Length` bytes were received.
    ShortBody,
    /// First image byte was not the esp-idf image magic (0xE9).
    BadMagic,
    /// The read-back SHA-256 did not match the image's appended digest.
    ShaMismatch,
    /// A flash read/write/erase failed.
    Flash,
    /// An esp-idf bootloader / otadata operation failed.
    Bootloader,
    /// The running image is still on trial (not yet confirmed). Starting an
    /// update now would erase the rollback slot before this image is committed.
    NotConfirmed,
    /// Reading the request body failed.
    Read,
}

pub struct OtaContext {
    flash: &'static Mutex<CriticalSectionRawMutex, shared_flash::SharedFlash<'static>>,
    sha: Sha<'static>,
}

impl OtaContext {
    pub fn new(
        flash: &'static Mutex<CriticalSectionRawMutex, shared_flash::SharedFlash<'static>>,
        sha: SHA<'static>,
    ) -> Self {
        Self { flash, sha: Sha::new(sha) }
    }

    /// Stream a firmware image into the inactive slot, verify it, and switch the
    /// boot partition (armed as `New`; the bootloader promotes it to
    /// `PendingVerify` for the trial boot). On success the caller should flush
    /// its response and reboot.
    pub async fn run_update<R: Read>(&mut self, mut reader: R, len: usize) -> Result<(), OtaError> {
        if len < MIN_IMAGE_LEN {
            return Err(OtaError::TooSmall);
        }

        let mut shared = self.flash.lock().await;
        let otadata = shared.ota_data_part;
        let ota_parts = shared.ota_part;
        let flash = shared.flash();

        // Pick the inactive slot: anything other than ota_0 -> ota_0, else ota_1.
        let current = {
            let ota_data_region = otadata.as_embedded_storage(flash);
            let mut ota_data =
                Ota::new(ota_data_region, OTA_SLOTS).map_err(|_| OtaError::Bootloader)?;
            // Refuse to update while the running image is still on trial. The
            // inactive slot holds the last known-good firmware; overwriting it
            // before this image is confirmed (or rolled back) would leave no
            // valid fallback if the new upload turns out bad.
            if matches!(
                ota_data.current_ota_state(),
                Ok(OtaImageState::New) | Ok(OtaImageState::PendingVerify)
            ) {
                return Err(OtaError::NotConfirmed);
            }
            ota_data
                .current_app_partition()
                .map_err(|_| OtaError::Bootloader)?
        };
        let (target_sub, target_part) = match current {
            AppPartitionSubType::Ota0 => (AppPartitionSubType::Ota1, ota_parts[1]),
            _ => (AppPartitionSubType::Ota0, ota_parts[0]),
        };
        if len > target_part.len() as usize {
            return Err(OtaError::TooLarge);
        }

        // Stream the body into the target slot, one erased sector at a time.
        {
            let mut region = target_part.as_embedded_storage(flash);
            let mut sector = vec![0u8; SECTOR];
            let mut pos = 0usize;
            while pos < len {
                let want = core::cmp::min(SECTOR, len - pos);
                let mut filled = 0usize;
                while filled < want {
                    let n = reader
                        .read(&mut sector[filled..want])
                        .await
                        .map_err(|_| OtaError::Read)?;
                    if n == 0 {
                        return Err(OtaError::ShortBody);
                    }
                    filled += n;
                }
                region
                    .erase(pos as u32, (pos + SECTOR) as u32)
                    .map_err(|_| OtaError::Flash)?;
                // Flash write lengths must be a multiple of WRITE_ALIGN. The
                // final sector can be partial (image length need not be
                // word-aligned), so round the write up and pad the tail with
                // 0xFF: that matches the just-erased flash, so it's a no-op
                // write and the bytes past the image stay erased.
                let write_len = (filled + WRITE_ALIGN - 1) & !(WRITE_ALIGN - 1);
                sector[filled..write_len].fill(0xFF);
                region
                    .write(pos as u32, &sector[..write_len])
                    .map_err(|_| OtaError::Flash)?;
                pos += filled;
                // Let Wi-Fi / TCP run between sectors.
                embassy_futures::yield_now().await;
            }
        }

        // Read back from flash and verify against the image's appended SHA-256.
        self.verify(flash, target_part, len).await?;

        // Switch the boot partition and arm rollback.
        let region = otadata.as_embedded_storage(flash);
        let mut ota = Ota::new(region, OTA_SLOTS).map_err(|_| OtaError::Bootloader)?;
        ota.set_current_app_partition(target_sub)
            .map_err(|_| OtaError::Bootloader)?;
        ota.set_current_ota_state(OtaImageState::New)
            .map_err(|_| OtaError::Bootloader)?;

        Ok(())
    }

    /// Read the freshly written slot back from flash and check that its content
    /// matches the SHA-256 appended to the image (the last [`SHA_LEN`] bytes).
    async fn verify(
        &mut self,
        flash: &mut FlashStorage<'static>,
        target: PartitionEntry<'static>,
        len: usize,
    ) -> Result<(), OtaError> {
        let mut region = target.as_embedded_storage(flash);

        let hash_len = len - SHA_LEN;
        let mut appended = [0u8; SHA_LEN];
        let mut digest = [0u8; SHA_LEN];
        let mut buf = vec![0u8; SECTOR];

        let mut hasher = self.sha.start::<Sha256>();
        let mut pos = 0usize;
        while pos < len {
            let want = core::cmp::min(SECTOR, len - pos);
            // The flash reads whole words only. Past the image's end the
            // read stays within the sector-sized partition; those bytes are
            // left out below.
            region
                .read(pos as u32, &mut buf[..want.next_multiple_of(4)])
                .map_err(|_| OtaError::Flash)?;
            if pos == 0 && buf[0] != IMAGE_MAGIC {
                return Err(OtaError::BadMagic);
            }
            let chunk_end = pos + want;
            // Feed the part of this chunk that lies within [0, hash_len) to SHA.
            if pos < hash_len {
                let upto = core::cmp::min(chunk_end, hash_len);
                let mut data: &[u8] = &buf[..(upto - pos)];
                while !data.is_empty() {
                    // SHA update is infallible on esp32.
                    data = nb::block!(hasher.update(data)).unwrap_or(&[]);
                }
            }
            // Capture the part that lies within the appended digest.
            if chunk_end > hash_len {
                let start = core::cmp::max(pos, hash_len);
                appended[(start - hash_len)..(chunk_end - hash_len)]
                    .copy_from_slice(&buf[(start - pos)..(chunk_end - pos)]);
            }
            pos = chunk_end;
            // Let Wi-Fi / TCP run between read-back chunks.
            embassy_futures::yield_now().await;
        }
        let _ = nb::block!(hasher.finish(digest.as_mut_slice()));

        if digest == appended {
            Ok(())
        } else {
            Err(OtaError::ShaMismatch)
        }
    }

    /// Mark the currently running (trial) image as valid, committing the update.
    pub async fn confirm_valid(&mut self) -> Result<(), OtaError> {
        let mut shared = self.flash.lock().await;
        let otadata = shared.ota_data_part;
        let flash = shared.flash();
        let region = otadata.as_embedded_storage(flash);
        let mut ota = Ota::new(region, OTA_SLOTS).map_err(|_| OtaError::Bootloader)?;
        ota.set_current_ota_state(OtaImageState::Valid)
            .map_err(|_| OtaError::Bootloader)
    }

    /// True if we booted into an unconfirmed OTA image that is still on trial
    /// (`New` or, after the bootloader promotes it, `PendingVerify`).
    pub async fn is_trial_boot(&mut self) -> bool {
        let mut shared = self.flash.lock().await;
        let otadata = shared.ota_data_part;
        let flash = shared.flash();
        let region = otadata.as_embedded_storage(flash);
        let Ok(mut ota) = Ota::new(region, OTA_SLOTS) else {
            return false;
        };
        let state = ota.current_ota_state();
        // Diagnostic: after an OTA the bootloader promotes New -> PendingVerify
        // only when app rollback is enabled. So `PendingVerify` here proves the
        // bootloader's rollback is active; `New` means it is not.
        info!("[ota] boot OtaImageState = {:?}", state);
        matches!(
            state,
            Ok(OtaImageState::New) | Ok(OtaImageState::PendingVerify)
        )
    }

    /// Mark the currently running image invalid and reset so the bootloader
    /// reverts to the previous firmware.
    pub async fn roll_back(&mut self) -> ! {
        {
            let mut shared = self.flash.lock().await;
            let otadata = shared.ota_data_part;
            let flash = shared.flash();
            let region = otadata.as_embedded_storage(flash);
            if let Ok(mut ota) = Ota::new(region, OTA_SLOTS) {
                let _ = ota.set_current_ota_state(OtaImageState::Invalid);
            }
        }
        esp_hal::system::software_reset()
    }
}

/// How long the new firmware has to prove itself before we roll back.
const TRIAL_TIMEOUT: Duration = Duration::from_secs(30);

/// After an OTA reboot, confirm the new firmware once it proves healthy, or roll
/// back if it doesn't within [`TRIAL_TIMEOUT`]. A no-op on a normal boot.
#[embassy_executor::task]
pub async fn boot_check_task() {
    let trial = match OTA.lock().await.as_mut() {
        Some(ctx) => ctx.is_trial_boot().await,
        None => false,
    };
    if !trial {
        return;
    }

    info!(
        "[ota] trial boot: awaiting health checkpoint ({}s)",
        TRIAL_TIMEOUT.as_secs()
    );
    match select(await_healthy(), Timer::after(TRIAL_TIMEOUT)).await {
        Either::First(()) => {
            info!("[ota] firmware healthy, committing update");
            if let Some(ctx) = OTA.lock().await.as_mut()
                && let Err(e) = ctx.confirm_valid().await
            {
                error!("[ota] failed to mark firmware valid: {:?}", e);
            }
        }
        Either::Second(_) => {
            error!("[ota] health checkpoint missed, rolling back firmware");
            if let Some(ctx) = OTA.lock().await.as_mut() {
                ctx.roll_back().await; // resets the chip; never returns
            }
        }
    }
}

/// Resolve once the new firmware looks healthy: a thermocouple reading has been
/// produced, and the network stack has come up (station connected, or the
/// access point has assigned itself its static IP).
async fn await_healthy() {
    join(await_thermocouple(), network::NETWORK_READY.wait()).await;
}

/// Resolve once the device state has reported a thermocouple temperature.
///
/// 710: once frames arrive from the front-panel processor instead. That proves
/// the board, its UART link and the ADC task work without needing a good chamber
/// sensor: an update must still go through with the sensor unplugged (bench) or
/// failed (the heater's own sensor checks keep it off).
async fn await_thermocouple() {
    #[cfg(model = "electric_710")]
    loop {
        if crate::adc::RAW_CHANNELS.lock(|r| r.borrow().is_some()) {
            return;
        }
        Timer::after(Duration::from_millis(250)).await;
    }
    #[cfg(not(model = "electric_710"))]
    loop {
        if let Some(state) = device_state::DEVICE_STATE_CHANGE.anon_receiver().try_get()
            && state.thermocouple_temp.is_some()
        {
            return;
        }
        Timer::after(Duration::from_millis(250)).await;
    }
}
