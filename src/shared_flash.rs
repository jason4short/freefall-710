use embedded_storage::nor_flash::NorFlash;
use esp_bootloader_esp_idf::partitions::{
    self, AppPartitionSubType, DataPartitionSubType, PartitionEntry, PartitionType,
};
use esp_nvs::Nvs;
use esp_storage::FlashStorage;
use log::error;

pub type FlashNvs<'a> = Nvs<FlashStorage<'a>>;

#[derive(Clone, Copy)]
pub struct PartInfo {
    pub offset: usize,
    pub size: usize,
}

enum SharedFlashInner<'a> {
    Nvs(FlashNvs<'a>),
    Flash(FlashStorage<'a>),
    Empty,
}

pub struct SharedFlash<'a> {
    inner: SharedFlashInner<'a>,
    nvs_part: PartitionEntry<'a>,
    pub ota_data_part: PartitionEntry<'a>,
    pub ota_part: [PartitionEntry<'a>; 2],
}

impl<'a> SharedFlash<'a> {
    pub fn new(
        mut flash: FlashStorage<'a>,
        part_table_mem: &'a mut [u8; partitions::PARTITION_TABLE_MAX_LEN],
    ) -> Self {
        let part_table = partitions::read_partition_table(&mut flash, part_table_mem)
            .expect("Could not read partition table");

        let mut nvs_part_opt: Option<PartitionEntry> = None;
        let mut ota_data_part_opt: Option<PartitionEntry> = None;
        let mut ota_part_opt: [Option<PartitionEntry>; 2] = [None, None];
        for entry in part_table.iter() {
            match entry.partition_type() {
                PartitionType::Data(DataPartitionSubType::Nvs) => {
                    nvs_part_opt = Some(entry);
                }
                PartitionType::Data(DataPartitionSubType::Ota) => {
                    ota_data_part_opt = Some(entry);
                }
                PartitionType::App(AppPartitionSubType::Ota0) => {
                    ota_part_opt[0] = Some(entry);
                }
                PartitionType::App(AppPartitionSubType::Ota1) => {
                    ota_part_opt[1] = Some(entry);
                }
                _ => {} // Only need info for first Nvs and first two OTA partitions
            }
        }

        Self {
            inner: SharedFlashInner::Flash(flash),
            nvs_part: nvs_part_opt.expect("NVS partition not found"),
            ota_data_part: ota_data_part_opt.expect("OTA_DATA partition not found"),
            ota_part: [
                ota_part_opt[0].expect("OTA_0 partition not found"),
                ota_part_opt[1].expect("OTA_1 partition not found"),
            ],
        }
    }

    pub fn nvs(&mut self) -> &mut FlashNvs<'a> {
        if matches!(self.inner, SharedFlashInner::Flash(_)) {
            let SharedFlashInner::Flash(mut flash) =
                core::mem::replace(&mut self.inner, SharedFlashInner::Empty)
            else {
                unreachable!()
            };
            let offset = self.nvs_part.offset() as usize;
            let len = self.nvs_part.len() as usize;
            // Probe with a mutable borrow first so we keep ownership of `flash` if
            // a power-loss mid-write left NVS unreadable: wipe the NVS partition and
            // boot with defaults instead of panicking into an unrecoverable boot loop.
            if let Err(e) = Nvs::new(offset, len, &mut flash) {
                error!("NVS partition unreadable ({e:?}); erasing and reinitializing");
                let mut region = self.nvs_part.as_embedded_storage(&mut flash);
                let mut pos = 0u32;
                let total = self.nvs_part.len();
                while pos < total {
                    let end = (pos + 4096).min(total);
                    if let Err(erase_err) = region.erase(pos, end) {
                        error!("Failed to erase NVS sector {pos}..{end}: {erase_err:?}");
                        break;
                    }
                    pos = end;
                }
            }
            let nvs = Nvs::new(offset, len, flash).expect("Failed to open NVS partition");
            self.inner = SharedFlashInner::Nvs(nvs);
        }

        match &mut self.inner {
            SharedFlashInner::Nvs(nvs) => nvs,
            _ => unreachable!(),
        }
    }

    pub fn flash(&mut self) -> &mut FlashStorage<'a> {
        if matches!(self.inner, SharedFlashInner::Nvs(_)) {
            let SharedFlashInner::Nvs(nvs) =
                core::mem::replace(&mut self.inner, SharedFlashInner::Empty)
            else {
                unreachable!()
            };
            let flash = nvs.into_inner();
            self.inner = SharedFlashInner::Flash(flash);
        }
        match &mut self.inner {
            SharedFlashInner::Flash(flash) => flash,
            _ => unreachable!(),
        }
    }
}
