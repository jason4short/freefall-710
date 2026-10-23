pub mod software {
    use core::marker::PhantomData;

    use crate::peripherals::SW_INTERRUPT;

    pub struct SoftwareInterrupt<'d, const NUM: u8>(PhantomData<&'d mut ()>);

    pub struct SoftwareInterruptControl<'d> {
        pub software_interrupt0: SoftwareInterrupt<'d, 0>,
        pub software_interrupt1: SoftwareInterrupt<'d, 1>,
    }

    impl<'d> SoftwareInterruptControl<'d> {
        pub fn new(_peripheral: SW_INTERRUPT<'d>) -> Self {
            Self {
                software_interrupt0: SoftwareInterrupt(PhantomData),
                software_interrupt1: SoftwareInterrupt(PhantomData),
            }
        }
    }
}
