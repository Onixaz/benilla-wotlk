//! What the account data sends to the server.

/// What goes to the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wire {
    /// `CMSG_REQUEST_ACCOUNT_DATA`.
    Request { slot: u32 },
    /// `CMSG_UPDATE_ACCOUNT_DATA`, the file's exact bytes.
    Upload {
        slot: u32,
        time: u32,
        bytes: Vec<u8>,
    },
}
