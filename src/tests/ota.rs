//! Firmware updates over `/api/ota`, and the trial boot that follows: the
//! new image is committed once healthy, or rolled back.

use esp_bootloader_esp_idf::ota::{Ota, OtaImageState};
use esp_bootloader_esp_idf::partitions::{
    self, AppPartitionSubType, DataPartitionSubType, PARTITION_TABLE_MAX_LEN, PartitionType,
};
use esp_storage::FlashStorage;
use freefall_sim_kernel::{Config, Duration, Sim};
use freefall_tb::http::{HttpClient, Method, Response};
use sha2::{Digest, Sha256};

use super::{join_access_point, setup_sim, tb};

/// Offset and size of the first partition of `kind` on `flash`.
fn partition(flash: &tb::Flash, kind: PartitionType) -> (usize, usize) {
    let mut storage = esp_storage::sim::detached(flash.image());
    let mut table = [0; PARTITION_TABLE_MAX_LEN];
    let partitions = partitions::read_partition_table(&mut storage, &mut table)
        .expect("no partition table on the flash");
    let entry = partitions
        .iter()
        .find(|entry| entry.partition_type() == kind)
        .unwrap_or_else(|| panic!("no {kind:?} partition"));
    (entry.offset() as usize, entry.len() as usize)
}

const OTADATA: PartitionType = PartitionType::Data(DataPartitionSubType::Ota);

/// Runs `f` on the OTA data of `flash`, as the bootloader and firmware see
/// it, and writes back any change.
fn with_otadata<R>(
    flash: &tb::Flash,
    f: impl FnOnce(&mut Ota<'_, FlashStorage<'static>>) -> R,
) -> R {
    let mut storage = esp_storage::sim::detached(flash.image());
    let mut table = [0; PARTITION_TABLE_MAX_LEN];
    let partitions = partitions::read_partition_table(&mut storage, &mut table).unwrap();
    let otadata = partitions
        .iter()
        .find(|e| e.partition_type() == OTADATA)
        .unwrap();
    let (offset, size) = (otadata.offset() as usize, otadata.len() as usize);
    let result = {
        let mut ota = Ota::new(otadata.as_embedded_storage(&mut storage), 2).unwrap();
        f(&mut ota)
    };
    let image = esp_storage::sim::into_image(storage);
    flash.write(offset, &image[offset..][..size]);
    result
}

/// The app slot booted next, and its state.
fn boot_slot(flash: &tb::Flash) -> String {
    with_otadata(flash, |ota| {
        format!(
            "{:?} {:?}",
            ota.current_app_partition(),
            ota.current_ota_state()
        )
    })
}

/// Sets up a trial boot of a freshly installed image in ota_0, as the
/// device is left after a successful update.
fn arm_trial_boot(flash: &tb::Flash) {
    with_otadata(flash, |ota| {
        ota.set_current_app_partition(AppPartitionSubType::Ota0)
            .unwrap();
        ota.set_current_ota_state(OtaImageState::New).unwrap();
    });
}

/// A firmware image of `len` bytes: the application image magic, some
/// content, and the SHA-256 of all that appended.
fn image(len: usize) -> Vec<u8> {
    let mut image: Vec<u8> = (0..len - 32).map(|i| (i * 7 % 251) as u8).collect();
    image[0] = 0xE9;
    let digest = Sha256::digest(&image);
    image.extend_from_slice(&digest);
    image
}

fn upload(sim: &mut Sim, http: &HttpClient, image: &[u8]) -> Response {
    http.request(
        sim,
        Method::POST,
        "/api/ota",
        &[("Content-Type", "application/octet-stream")],
        Some(image),
    )
    .expect("no response to the upload")
}

#[freefall_test::test]
fn invalid_images_are_refused_without_a_reset() {
    let (mut sim, tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    let before = boot_slot(&tb.flash);

    let mut not_an_app = image(8192);
    not_an_app[0] = 0x00;
    let digest = Sha256::digest(&not_an_app[..8192 - 32]);
    not_an_app[8192 - 32..].copy_from_slice(&digest);
    let mut corrupted = image(8192);
    corrupted[5000] ^= 0xFF;

    for (what, image, message) in [
        ("too small", image(100), "too small"),
        (
            "bad magic",
            not_an_app,
            "not a valid esp32 application image",
        ),
        ("corrupted", corrupted, "SHA-256 mismatch"),
    ] {
        let response = upload(&mut sim, &http, &image);
        assert_eq!(response.status, 400, "{what}: {}", response.text());
        assert!(
            response.text().contains(message),
            "{what}: {}",
            response.text()
        );
        sim.run_for(Duration::from_secs(2));
        assert_eq!(boot_slot(&tb.flash), before, "{what} changed the boot slot");
    }
    // Still up and serving.
    assert_eq!(http.get(&mut sim, "/api/status").status, 200);
}

#[freefall_test::test]
fn a_valid_image_is_installed_and_booted_next_on_trial() {
    // Application images are padded to 16 bytes, but not to a sector.
    install_image(3 * 4096 + 128);
}

/// The device's flash driver reads and writes whole words only, so a final
/// partial word is padded both when written and when read back to verify.
#[freefall_test::test]
fn an_image_not_a_whole_number_of_words_is_installed() {
    install_image(3 * 4096 + 123);
}

/// Uploads a valid image of `len` bytes, and checks it is installed in the
/// other slot and booted next, on trial.
fn install_image(len: usize) {
    let (mut sim, tb) = setup_sim(Config::default(), None);
    let (_client, http) = join_access_point(&mut sim);
    let image = image(len);

    let response = upload(&mut sim, &http, &image);
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(
        sim.run_for_or_reset(Duration::from_secs(2)).unwrap(),
        true,
        "no reset"
    );

    assert_eq!(boot_slot(&tb.flash), "Ok(Ota0) Ok(New)");
    let (offset, _) = partition(&tb.flash, PartitionType::App(AppPartitionSubType::Ota0));
    let flash = tb.flash.image();
    assert!(
        flash[offset..][..image.len()] == image[..],
        "the slot doesn't hold the image"
    );
    assert!(
        flash[offset + image.len()..][..64]
            .iter()
            .all(|&b| b == 0xFF),
        "bytes written past the end of the image"
    );
}

#[freefall_test::test]
fn a_healthy_trial_boot_is_committed() {
    let (mut sim, tb) = setup_sim(Config::default(), None);
    arm_trial_boot(&tb.flash);
    // Healthy: a thermocouple reading, and the network up. Well within the
    // 30 s allowed, and no rollback after it.
    sim.run_for(Duration::from_secs(40));
    assert_eq!(boot_slot(&tb.flash), "Ok(Ota0) Ok(Valid)");
    let log = esp_println::sim::lines().join("\n");
    assert!(log.contains("committing update"), "{log}");
}

#[freefall_test::test]
fn an_unhealthy_trial_boot_is_rolled_back() {
    let (mut sim, mut tb) = setup_sim(Config::default(), None);
    arm_trial_boot(&tb.flash);
    // No thermocouple reading: never healthy.
    tb.set_thermocouple_c(None);
    sim.run_for(Duration::from_secs(25));
    assert!(
        boot_slot(&tb.flash).ends_with("Ok(New)"),
        "{}",
        boot_slot(&tb.flash)
    );

    assert_eq!(
        sim.run_for_or_reset(Duration::from_secs(10)).unwrap(),
        true,
        "no reset"
    );
    assert!(
        boot_slot(&tb.flash).ends_with("Ok(Invalid)"),
        "{}",
        boot_slot(&tb.flash)
    );
}

/// The other slot holds the last good firmware until this one is
/// committed; overwriting it would leave nothing to roll back to.
#[freefall_test::test]
fn an_update_during_a_trial_boot_is_refused() {
    let (mut sim, mut tb) = setup_sim(Config::default(), None);
    arm_trial_boot(&tb.flash);
    tb.set_thermocouple_c(None);
    let (_client, http) = join_access_point(&mut sim);

    let response = upload(&mut sim, &http, &image(8192));
    assert_eq!(response.status, 409, "{}", response.text());
    assert!(
        boot_slot(&tb.flash).ends_with("Ok(New)"),
        "{}",
        boot_slot(&tb.flash)
    );
}
