use std::fmt;

/// Every refusal or failure. The message says what happened and whether anything was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Msg(String),
    /// The original controller firmware 1.09 is needed and no copy is at hand: the caller may download it. `unit` is the
    /// checked unit's identity (see `flow::Report::unit`): pass it back so the retry can only reach that unit.
    NeedStock {
        unit: [u8; 32],
    },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn msg(s: impl Into<String>) -> Self {
        Error::Msg(s.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Msg(s) => f.write_str(s),
            Error::NeedStock { .. } => f.write_str(
                "The original firmware 1.09 is needed and none is available locally. Download it from 8BitDo's update server first.",
            ),
        }
    }
}

impl std::error::Error for Error {}

macro_rules! bail {
    ($($t:tt)*) => { return Err($crate::error::Error::msg(format!($($t)*))) };
}
pub(crate) use bail;
