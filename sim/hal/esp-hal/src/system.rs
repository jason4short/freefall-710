/// Payload of the panic that stands in for a chip reset. The testbench kernel
/// catches it and reports the reset to the test.
#[derive(Debug)]
pub struct SoftwareReset;

/// Resets the chip on the target. On the host this unwinds out of the
/// firmware; nothing runs after it.
pub fn software_reset() -> ! {
    std::panic::panic_any(SoftwareReset)
}
