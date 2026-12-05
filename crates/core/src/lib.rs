//! bd2c-core: install the battery-reporting firmware on the 8BitDo Ultimate 2C Wireless controller and its 2.4 GHz
//! dongle, behind the safeguards in `flow`. No GUI and no OS specifics here except `transport`.

pub mod device;
pub mod error;
pub mod fetch;
pub mod flow;
pub mod layout;
pub mod patch;
pub mod proto;
pub mod store;
pub mod transport;

#[cfg(test)]
mod sim;

pub use error::{Error, Result};
