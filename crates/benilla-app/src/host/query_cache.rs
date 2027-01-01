//! Where a cache owner joins the schedule; the cache is [`benilla_session::query_cache`]'s.

use benilla_session::query_cache::{release_on_enter, AskOnce};

use bevy::prelude::*;

/// Registers a cache owner to clear its in-flight asks on world entry, so a key asked before the
/// writer existed, or across a disconnect, is asked again.
pub(crate) fn register<T: AskOnce>(app: &mut App) {
    app.add_systems(
        Update,
        release_on_enter::<T>
            .in_set(benilla_world::schedule::WorldStage::Net)
            .after(crate::net::apply_net_updates),
    );
}
