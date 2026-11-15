//! The SPI flash chip on the ESP32 module, including programming the ESP-IDF
//! partition table onto it.

use core::sync::atomic::{AtomicBool, Ordering};
use std::path::Path;

use md5::{Digest, Md5};

/// Where the bootloader and the firmware look for the partition table.
pub const PARTITION_TABLE_OFFSET: usize = 0x8000;

/// Handle onto the flash chip's contents, which live in the `esp-storage`
/// stand-in. There can only be one per process.
pub struct Flash {
    _private: (),
}

impl Flash {
    /// Initializes an erased chip of `size` bytes: every byte reads 0xFF.
    pub fn new(size: usize) -> Self {
        static CREATED: AtomicBool = AtomicBool::new(false);
        assert!(
            !CREATED.swap(true, Ordering::SeqCst),
            "only one Flash can exist per process"
        );
        esp_storage::sim::load_image(vec![0xFF; size]);
        Self { _private: () }
    }

    /// Size of the chip in bytes.
    pub fn size(&self) -> usize {
        esp_storage::sim::capacity()
    }

    /// Replaces the whole contents. `image` must be the size of the chip.
    pub fn load(&self, image: Vec<u8>) {
        assert_eq!(
            image.len(),
            self.size(),
            "flash image is not the chip's size"
        );
        esp_storage::sim::load_image(image);
    }

    /// A copy of the whole contents.
    pub fn image(&self) -> Vec<u8> {
        esp_storage::sim::with_image(|image| image.to_vec())
    }

    /// Writes `data` at `offset` into the flash model
    pub fn write(&self, offset: usize, data: &[u8]) {
        esp_storage::sim::with_image(|image| image[offset..][..data.len()].copy_from_slice(data));
    }

    /// Programs the partition table described by the ESP-IDF partition CSV
    /// at `path` at [`PARTITION_TABLE_OFFSET`], as `espflash` does when it
    /// flashes the firmware.
    pub fn write_partition_table(&self, path: impl AsRef<Path>) {
        let table = partition_table(&read_partitions(path.as_ref()));
        self.write(PARTITION_TABLE_OFFSET, &table);
    }
}

/// One row of the partition table.
struct Partition {
    name: String,
    kind: u8,
    subtype: u8,
    offset: usize,
    size: usize,
}

const KIND_APP: u8 = 0x00;
const KIND_DATA: u8 = 0x01;

/// Reads the partition layout from the ESP-IDF partition CSV at `path`.
fn read_partitions(path: &Path) -> Vec<Partition> {
    let csv = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read partition table {}: {error}", path.display()));
    let number = |s: &str| {
        usize::from_str_radix(s.trim_start_matches("0x"), 16)
            .unwrap_or_else(|_| panic!("bad number {s}"))
    };
    csv.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let fields: Vec<&str> = line.split(',').map(str::trim).collect();
            let [name, kind, subtype, offset, size, ..] = fields[..] else {
                panic!("malformed partition line: {line}");
            };
            let (kind, subtype) = match (kind, subtype) {
                ("app", "factory") => (KIND_APP, 0x00),
                ("app", "ota_0") => (KIND_APP, 0x10),
                ("app", "ota_1") => (KIND_APP, 0x11),
                ("data", "ota") => (KIND_DATA, 0x00),
                ("data", "phy") => (KIND_DATA, 0x01),
                ("data", "nvs") => (KIND_DATA, 0x02),
                other => panic!("unsupported partition type {other:?}"),
            };
            Partition {
                name: name.into(),
                kind,
                subtype,
                offset: number(offset),
                size: number(size),
            }
        })
        .collect()
}

/// Encodes a partition table in the ESP-IDF binary format: one 32-byte entry
/// per partition, followed by an MD5 of those entries.
fn partition_table(partitions: &[Partition]) -> Vec<u8> {
    let mut table = Vec::new();
    for partition in partitions {
        table.extend([0xAA, 0x50, partition.kind, partition.subtype]);
        table.extend((partition.offset as u32).to_le_bytes());
        table.extend((partition.size as u32).to_le_bytes());
        let mut label = [0u8; 16];
        label[..partition.name.len()].copy_from_slice(partition.name.as_bytes());
        table.extend(label);
        table.extend(0u32.to_le_bytes()); // flags
    }
    let digest = Md5::digest(&table);
    table.extend([0xEB, 0xEB]);
    table.extend([0xFF; 14]);
    table.extend(digest);
    table
}
