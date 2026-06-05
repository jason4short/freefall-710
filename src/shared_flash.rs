use esp_bootloader_esp_idf::partitions::{self, AppPartitionSubType, DataPartitionSubType, PartitionType};
use esp_nvs::Nvs;
use esp_storage::FlashStorage;

pub type FlashNvs<'a> = Nvs<FlashStorage<'a>>;

#[derive(Clone, Copy)]
pub struct PartInfo {
    pub offset: usize,
    pub size: usize,
}

enum SharedFlashInner<'a> {
    Nvs(FlashNvs<'a>),
    Flash(FlashStorage<'a>),
    Empty
}

pub struct SharedFlash<'a> {
    inner: SharedFlashInner<'a>,
    nvs_info: PartInfo,
    pub ota_data_info: PartInfo,
    pub ota_info: [PartInfo; 2],
}

impl<'a> SharedFlash<'a> {
    pub fn new(mut flash: FlashStorage<'a>) -> Self {
        let mut raw_part_tabl = [0u8; partitions::PARTITION_TABLE_MAX_LEN];
        let part_table = partitions::read_partition_table(&mut flash, &mut raw_part_tabl)
            .expect("Could not read partition table");

        let mut nvs_part_info_opt: Option<PartInfo> = None;
        let mut ota_data_part_info_opt: Option<PartInfo> = None;
        let mut ota_part_info_opt: [Option<PartInfo>; 2] = [None, None];
        for entry in part_table.iter() {
            match entry.partition_type() {
                PartitionType::Data(DataPartitionSubType::Nvs) => {
                    nvs_part_info_opt = Some(PartInfo {offset: entry.offset() as usize, size: entry.len() as usize });
                },
                PartitionType::Data(DataPartitionSubType::Ota) => {
                    ota_data_part_info_opt = Some(PartInfo {offset: entry.offset() as usize, size: entry.len() as usize });
                },
                PartitionType::App(AppPartitionSubType::Ota0) => {
                    ota_part_info_opt[0] = Some(PartInfo {offset: entry.offset() as usize, size: entry.len() as usize });
                },
                PartitionType::App(AppPartitionSubType::Ota1) => {
                    ota_part_info_opt[1] = Some(PartInfo {offset: entry.offset() as usize, size: entry.len() as usize });
                },
                _ => {} // Only need info for first Nvs and first two OTA partitions
            }
        }

        let nvs_part_info = nvs_part_info_opt.expect("NVS partition not found");

        Self {
            inner: SharedFlashInner::Flash(flash),
            nvs_info: nvs_part_info,
            ota_data_info: ota_data_part_info_opt.expect("OTA_DATA partition not found"),
            ota_info: [
                ota_part_info_opt[0].expect("OTA_0 partition not found"),
                ota_part_info_opt[1].expect("OTA_1 partition not found"),
            ]
        }
    }

    pub fn nvs(&mut self) -> &mut FlashNvs<'a> {
        if matches!(self.inner, SharedFlashInner::Flash(_)) {
            let SharedFlashInner::Flash(flash) = core::mem::replace(&mut self.inner, SharedFlashInner::Empty) else { unreachable!() };
            let nvs = Nvs::new(self.nvs_info.offset, self.nvs_info.size, flash)
                .expect("Failed to open NVS partition");
            self.inner = SharedFlashInner::Nvs(nvs);
        }

        match &mut self.inner {
            SharedFlashInner::Nvs(nvs) => nvs,
            _ => unreachable!()
        }
    }

    pub fn flash(&mut self) -> &mut FlashStorage<'a> {
        if matches!(self.inner, SharedFlashInner::Nvs(_)) {
            let SharedFlashInner::Nvs(nvs) = core::mem::replace(&mut self.inner, SharedFlashInner::Empty) else { unreachable!() };
            let flash = nvs.into_inner();
            self.inner = SharedFlashInner::Flash(flash);
        }
        match &mut self.inner {
            SharedFlashInner::Flash(flash) => flash,
            _ => unreachable!()
        }
    }
}
