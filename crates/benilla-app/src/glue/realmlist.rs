//! The realmlist: the `host[:port]` benilla dials for the logon handshake.
//!
//! The reference registers the CVar `realmList` (`0x6b0d6b`) and runs
//! `Data\<locale>\realmlist.wtf`, then the root's `realmlist.wtf`, as `SET` lines after
//! `Config.wtf` (`0x6b0bf0`); a value they move is saved into `Config.wtf`, as
//! [`crate::runtime::cvars`] does.
//!
//! `$WOW_HOST` wins for the session, is never written to the file, and is taken verbatim, not
//! through [`normalize`].

use benilla_session::realmlist::{normalize, Realmlist, CVAR_REALMLIST};
use bevy::prelude::*;

/// Installs [`Realmlist`], which must exist before `cvars::load_config` applies the saved value.
pub(crate) struct RealmlistPlugin;

/// `realmList`'s change callback: a value that is not an address is ignored with a warning.
pub(crate) fn on_cvar(
    ev: On<crate::runtime::cvars::CvarChanged>,
    mut realmlist: ResMut<Realmlist>,
) {
    if !ev.is(CVAR_REALMLIST) {
        return;
    }
    match normalize(&ev.new) {
        Some(address) => realmlist.set(&address),
        None => warn!("cvar realmList: unusable realmlist '{}' ignored", ev.new),
    }
}

impl Plugin for RealmlistPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(on_cvar);
        app.init_resource::<Realmlist>();
    }
}
