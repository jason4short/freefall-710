//! Host stand-in for `esp-storage`: the SPI flash is a byte array the
//! testbench can load before boot and inspect afterwards.
//!
//! Alignment, bounds and erase-before-write behave like the real driver, so
//! code that would fail on the device fails here too.

use core::marker::PhantomData;

use embedded_storage::nor_flash::{
    ErrorType, MultiwriteNorFlash, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};
use embedded_storage::{ReadStorage, Storage};
use esp_hal::peripherals::FLASH;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FlashStorageError {
    IoError,
    IoTimeout,
    CantUnlock,
    NotAligned,
    OutOfBounds,
    Other(i32),
}

impl NorFlashError for FlashStorageError {
    fn kind(&self) -> NorFlashErrorKind {
        match self {
            Self::NotAligned => NorFlashErrorKind::NotAligned,
            Self::OutOfBounds => NorFlashErrorKind::OutOfBounds,
            _ => NorFlashErrorKind::Other,
        }
    }
}

pub struct FlashStorage<'d> {
    /// `None` is the board's flash chip. `Some` is a free-standing image the
    /// testbench is preparing or inspecting; see [`sim::detached`].
    image: Option<Vec<u8>>,
    _flash: PhantomData<FLASH<'d>>,
}

impl<'d> FlashStorage<'d> {
    pub const WORD_SIZE: u32 = 4;
    pub const SECTOR_SIZE: u32 = 4096;

    pub fn new(_flash: FLASH<'d>) -> Self {
        Self { image: None, _flash: PhantomData }
    }

    fn with_image<R>(&mut self, f: impl FnOnce(&mut [u8]) -> R) -> R {
        match &mut self.image {
            Some(image) => f(image),
            None => sim::with_image(f),
        }
    }

    fn size(&self) -> usize {
        self.image.as_ref().map_or_else(sim::capacity, Vec::len)
    }

    fn check_alignment(
        &self,
        align: u32,
        offset: u32,
        length: usize,
    ) -> Result<(), FlashStorageError> {
        if !offset.is_multiple_of(align) || !(length as u32).is_multiple_of(align) {
            return Err(FlashStorageError::NotAligned);
        }
        Ok(())
    }

    fn check_bounds(&self, offset: u32, length: usize) -> Result<(), FlashStorageError> {
        if offset as usize + length > self.size() {
            return Err(FlashStorageError::OutOfBounds);
        }
        Ok(())
    }
}

impl ReadStorage for FlashStorage<'_> {
    type Error = FlashStorageError;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        self.check_bounds(offset, bytes.len())?;
        self.with_image(|image| {
            bytes.copy_from_slice(&image[offset as usize..][..bytes.len()]);
        });
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.size()
    }
}

impl Storage for FlashStorage<'_> {
    // The real driver rewrites whole sectors (read, erase, write), so any
    // bytes can be stored regardless of what was there before.
    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        self.check_bounds(offset, bytes.len())?;
        self.with_image(|image| {
            image[offset as usize..][..bytes.len()].copy_from_slice(bytes);
        });
        Ok(())
    }
}

impl ErrorType for FlashStorage<'_> {
    type Error = FlashStorageError;
}

impl ReadNorFlash for FlashStorage<'_> {
    const READ_SIZE: usize = Self::WORD_SIZE as _;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        self.check_alignment(Self::WORD_SIZE, offset, bytes.len())?;
        ReadStorage::read(self, offset, bytes)
    }

    fn capacity(&self) -> usize {
        self.size()
    }
}

impl NorFlash for FlashStorage<'_> {
    const WRITE_SIZE: usize = Self::WORD_SIZE as _;
    const ERASE_SIZE: usize = Self::SECTOR_SIZE as _;

    // NOR flash can only clear bits; a write over unerased data ANDs with it.
    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        self.check_alignment(Self::WORD_SIZE, offset, bytes.len())?;
        self.check_bounds(offset, bytes.len())?;
        self.with_image(|image| {
            for (cell, byte) in image[offset as usize..].iter_mut().zip(bytes) {
                *cell &= byte;
            }
        });
        Ok(())
    }

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        let len = (to - from) as usize;
        self.check_alignment(Self::SECTOR_SIZE, from, len)?;
        self.check_bounds(from, len)?;
        self.with_image(|image| image[from as usize..to as usize].fill(0xFF));
        Ok(())
    }
}

impl MultiwriteNorFlash for FlashStorage<'_> {}

impl esp_nvs::platform::Crc for FlashStorage<'_> {
    fn crc32(init: u32, data: &[u8]) -> u32 {
        esp_nvs::platform::software_crc32(init, data)
    }
}

/// Testbench access to the flash contents.
pub mod sim {
    use std::sync::Mutex;

    static IMAGE: Mutex<Vec<u8>> = Mutex::new(Vec::new());

    /// Replaces the whole flash image. Its length is the flash capacity.
    pub fn load_image(image: Vec<u8>) {
        *IMAGE.lock().unwrap() = image;
    }

    pub fn capacity() -> usize {
        IMAGE.lock().unwrap().len()
    }

    pub fn with_image<R>(f: impl FnOnce(&mut [u8]) -> R) -> R {
        f(&mut IMAGE.lock().unwrap())
    }

    /// A flash driver over a free-standing image instead of the board's chip,
    /// for building flash contents before boot or examining a copy afterwards
    /// with the same code the firmware uses.
    pub fn detached(image: Vec<u8>) -> super::FlashStorage<'static> {
        super::FlashStorage { image: Some(image), _flash: core::marker::PhantomData }
    }

    /// Takes the image back out of a [`detached`] driver.
    pub fn into_image(storage: super::FlashStorage<'static>) -> Vec<u8> {
        storage.image.expect("not a detached flash driver")
    }
}
