use std::sync::Mutex;

/// Factory MAC address unless the testbench sets another.
pub const DEFAULT_MAC: [u8; 6] = [0x24, 0x0A, 0xC4, 0x12, 0x34, 0x56];

pub(crate) static MAC: Mutex<[u8; 6]> = Mutex::new(DEFAULT_MAC);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MacAddress([u8; 6]);

impl MacAddress {
    pub fn from_bytes(bytes: [u8; 6]) -> Self {
        Self(bytes)
    }
    pub fn as_bytes(&self) -> [u8; 6] {
        self.0
    }
}

pub fn base_mac_address() -> MacAddress {
    MacAddress(*MAC.lock().unwrap())
}
