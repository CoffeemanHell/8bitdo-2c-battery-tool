//! Flash layouts. Everything outside the ranges named here is never written.

pub const SECTOR: u32 = 0x1000;

/// Ultimate 2C Wireless controller, firmware 1.09 (512 KB flash).
pub mod controller {
    pub const FLASH_SIZE: usize = 0x80000;
    /// Bootloader 0x0..0x6000: never written, it is what runs update mode.
    pub const BOOT_END: u32 = 0x6000;
    /// Bank A, the running app.
    pub const BASE: u32 = 0x6000;
    /// 8BitDo's 1.09 payload; the patched image uses up to APP_END.
    pub const BANK_A_SIZE: u32 = 0x12400;
    pub const BANK_A_END: u32 = BASE + BANK_A_SIZE;
    pub const APP_END: u32 = 0x19000;
    pub const APP_SIZE: usize = (APP_END - BASE) as usize;
    /// Second app copy, where updates are staged: never touched.
    pub const BANK_B: u32 = 0x40000;
    /// Update record: +0x0c is the firmware version times 100; +0x18 / +0x20 hold a staged update.
    pub const UPDATE_RECORD: u32 = 0x3F000;
    /// Sector with the controller's address; tells one unit from another.
    pub const MAC_SECTOR: u32 = 0x76000;
    pub const SUPPORTED_VERSION: u8 = 109;
    pub const STOCK_DAT_SHA256: &str = "87349e603bb92d6ae9ff6defb6f32b10de2f2d3252fe4e442fa7993f982f2a5a";
}

/// 2.4 GHz dongle, firmware 1.03 (128 KB flash).
pub mod dongle {
    pub const FLASH_SIZE: usize = 0x20000;
    pub const BOOT_END: u32 = 0x6000;
    /// Bank A: the whole application.
    pub const BASE: u32 = 0x6000;
    pub const SIZE: usize = 0xA000;
    pub const END: u32 = BASE + SIZE as u32;
    /// A few unit-specific calibration bytes.
    pub const CAL: u32 = 0x1E000;
    pub const CAL_LEN: usize = 0x40;
    pub const RECORD: u32 = 0x12000;
}
