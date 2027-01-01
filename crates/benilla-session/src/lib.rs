//! The client's session: the wire threads and the commands they are sent, the state and messages
//! their packets leave for the game, the login, realm and character-select state, and the query
//! caches with their `.wdb` files.
//!
//! It adds no system: `benilla-app` applies the packets, draws the screens and schedules what runs.

pub mod account_data;
pub mod char_select;
pub mod login;
pub mod move_flags;
pub mod net;
pub mod query_cache;
pub mod realm_select;
pub mod realmlist;
pub mod warden;
pub mod wdb;
