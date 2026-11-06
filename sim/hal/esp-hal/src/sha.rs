//! The SHA accelerator, computed in software.

use core::convert::Infallible;
use core::marker::PhantomData;

use sha2::Digest;

use crate::peripherals::SHA;

pub struct Sha<'d> {
    _sha: SHA<'d>,
}

impl<'d> Sha<'d> {
    pub fn new(sha: SHA<'d>) -> Self {
        Self { _sha: sha }
    }

    pub fn start<'a, A: ShaAlgorithm>(&'a mut self) -> ShaDigest<'a, A> {
        ShaDigest { hasher: A::Hasher::default(), _sha: PhantomData }
    }
}

pub trait ShaAlgorithm {
    type Hasher: Digest + Default;
}

pub struct Sha256;
impl ShaAlgorithm for Sha256 {
    type Hasher = sha2::Sha256;
}

pub struct ShaDigest<'d, A: ShaAlgorithm> {
    hasher: A::Hasher,
    _sha: PhantomData<&'d mut ()>,
}

impl<'d, A: ShaAlgorithm> ShaDigest<'d, A> {
    /// Consumes all of `data`; the hardware may take it in pieces, hence the
    /// remainder in the return value.
    pub fn update<'a>(&mut self, data: &'a [u8]) -> nb::Result<&'a [u8], Infallible> {
        self.hasher.update(data);
        Ok(&[])
    }

    pub fn finish(&mut self, output: &mut [u8]) -> nb::Result<(), Infallible> {
        let digest = core::mem::take(&mut self.hasher).finalize();
        let len = output.len().min(digest.len());
        output[..len].copy_from_slice(&digest[..len]);
        Ok(())
    }
}
