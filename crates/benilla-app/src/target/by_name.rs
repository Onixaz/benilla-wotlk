//! Selection by name: the reference's one resolver behind `/target`, `/assist` and `/follow`,
//! parameterised per binding.
//!
//! | binding | typemask | filter mode | exact-only |
//! |---|---|---|---|
//! | `TargetByName` | 8, creatures and players | 0 | Lua arg 2 |
//! | `AssistByName` | 0x10, players only | 0 | 0 |
//! | `FollowUnit` | 0x10, players only, then 8 | 3, assistable and alive, then 0 | Lua arg 2 |
//!
//! Filter mode 0 underflows the reference's jump table into accept-all: no range, facing, reaction,
//! liveness, visibility or self test. A name matches when it starts with the whole query, compared
//! in UTF-8 without case at the query's length (`0x52029d`, `0x52016d`); exact-only compares the
//! whole name (`0x520293`). A query holding `-` compares a player from another realm as
//! `name-realm` (`0x5202a8`, `0x52012d`). The strictly nearest match wins (`0x520151`), whole name
//! or not. Distances are squared (`0x4f61d0`); a dead unit adds 10000 to the square (`0x5200dd`).
//!
//! `/target` and `TargetUnit` also take the reference's group legs ([`target_named`]): a group
//! member by the whole name first, and a party or raid member the object manager does not hold
//! behind every visible match. The active player scans at the group's distance (`0x52006a`).

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_protocol::guid;
use benilla_ui::script::{cmp_utf8i, starts_with_utf8i};

use crate::units::names::NameCache;
use benilla_session::net::{Guid, GuidIndex, ObjectStore, SelfPlayer};

use super::{scan, Selection};

/// Which guid families a search accepts, the reference's typemask argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NameSearch {
    /// Typemask 8, creatures and players (a player carries the UNIT bit): `/target`.
    AnyUnit,
    /// Typemask 0x10, players only: `/assist <name>` and `FollowUnit`'s first pass.
    PlayerOnly,
}

impl NameSearch {
    fn accepts(self, guid_val: u64) -> bool {
        match self {
            Self::AnyUnit => guid::is_player(guid_val) || guid::is_creature_or_pet(guid_val),
            Self::PlayerOnly => guid::is_player(guid_val),
        }
    }
}

/// `/target <name>`: resolve and select (`TargetByName`).
#[derive(bevy::ecs::message::Message, Clone, Debug)]
pub(crate) struct TargetByNameRequest {
    pub(crate) name: String,
}

/// `/assist [name]`: select the basis unit's target (`AssistByName`, or bare
/// `AssistUnit("target")`, whose basis is the current selection).
#[derive(bevy::ecs::message::Message, Clone, Debug)]
pub(crate) struct AssistRequest {
    pub(crate) name: Option<String>,
}

/// Whether `dist` displaces the incumbent's: strictly nearer, against a best seeded at `FLT_MAX`
/// (`0x9ea8fc`), so a tie or a NaN keeps the incumbent, as the `fcomp`/`test ah,0x41` does
/// (`0x520151`).
fn nearer(dist: f32, best: Option<f32>) -> bool {
    dist < best.unwrap_or(f32::MAX)
}

/// A candidate's rank for the walk (`0x520050`): the squared 3D distance from the record unit,
/// plus 10000 for a unit dead, a ghost, feigning or lying dead (`0x5200a8`-`0x5200e3`).
pub(crate) fn match_distance(dist_sq: f32, store: Option<&ObjectStore>) -> f32 {
    if store.is_some_and(|s| s.0.is_dead_or_ghost() || s.0.unit_reads_dead()) {
        DEAD_EXTRA + dist_sq
    } else {
        dist_sq
    }
}

/// The follow start gate (the reference's mode-3 chain) as a pure function, its order pinned by
/// test:
///
/// | check | failure |
/// |---|---|
/// | followee is a player (typemask `0x10`) | `0x13b` `ERR_INVALID_FOLLOW_TARGET` |
/// | the followee passes the cooperation check | `0x13b`, the same line |
/// | we are alive | `0x87` `ERR_PLAYER_DEAD` |
/// | we are not stunned (`UNIT_FIELD_FLAGS & 0x40000`) | `0x1b2` `ERR_GENERIC_STUNNED` |
/// | we are not casting | `0x147` `ERR_TOOBUSYTOFOLLOW` |
/// | the followee is inside the row's 30 yd (`0x715c70`, 3D) | `0x139` `ERR_AUTOFOLLOW_TOO_FAR` |
///
/// There is no followee-alive check; the distance is the arm's, past its canceller, which ran.
fn follow_refusal_key(
    followee_is_player: bool,
    can_assist_followee: bool,
    we_are_dead: bool,
    we_are_stunned: bool,
    we_are_casting: bool,
    within_leash: bool,
) -> Option<&'static str> {
    if !followee_is_player || !can_assist_followee {
        return Some("ERR_INVALID_FOLLOW_TARGET");
    }
    if we_are_dead {
        return Some("ERR_PLAYER_DEAD");
    }
    if we_are_stunned {
        return Some("ERR_GENERIC_STUNNED");
    }
    if we_are_casting {
        return Some("ERR_TOOBUSYTOFOLLOW");
    }
    if !within_leash {
        return Some(FOLLOW_TOO_FAR);
    }
    None
}

/// The arm's refusal, the one past its canceller.
pub(crate) const FOLLOW_TOO_FAR: &str = "ERR_AUTOFOLLOW_TOO_FAR";

/// The compare length, the resolver's exact-only argument. The unit popup's Target and Follow pass
/// 1 (`UnitPopup.lua:557`, `UnitPopup.lua:623`), so a menu naming its unit never lands on a
/// bystander whose name extends it; the slash commands pass nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Match {
    /// The name starts with the whole query (`0x52029d`, the query's length in letters).
    PrefixOk,
    /// The whole name (`0x520293`, length `0x7fffffff`).
    ExactOnly,
}

/// Whether `name` answers `query` under `mode`, through the client's UTF-8 case-insensitive
/// compare (`0x52016d`, `0x5131ad`).
fn name_matches(query: &str, name: &str, mode: Match) -> bool {
    match mode {
        Match::PrefixOk => starts_with_utf8i(name, query),
        Match::ExactOnly => cmp_utf8i(name, query).is_eq(),
    }
}

/// Everything a by-name search reads.
#[derive(SystemParam)]
#[allow(clippy::type_complexity)] // one bundled param, the app's convention for big query sets
pub(crate) struct ByNameScan<'w, 's> {
    /// Every known unit, our own avatar included: the reference has no self-exclusion here.
    units: UnitQuery<'w, 's>,
    self_q: Query<
        'w,
        's,
        (
            Entity,
            &'static Guid,
            &'static Transform,
            Option<&'static ObjectStore>,
        ),
        With<SelfPlayer>,
    >,
    /// Read-only: a sweep fires no name query, so an uncached name does not match, as in the
    /// reference.
    names: Res<'w, NameCache>,
    /// The reaction inputs behind the assist check, for [`Filter::AssistableAlive`] and the follow
    /// gate.
    factions: Option<Res<'w, super::Factions>>,
    reputations: Res<'w, benilla_session::net::Reputations>,
    /// The group, for the reaction's party rung; none without the party plugin.
    group: Option<Res<'w, crate::frames::party::GroupState>>,
    /// The form table behind a unit's creature type, for `StartAttack`'s totem skip.
    spells: Option<Res<'w, crate::frames::action::Spells>>,
    /// The possessed unit, the search record's unit while we possess one (`0x5201c8`).
    pub(super) viewer: crate::player::far_sight::Viewer<'w, 's>,
}

/// The per-candidate filter, the mode argument the reference hands its filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Filter {
    /// Mode 0, which underflows the jump table's bound into accept-all: `/assist`.
    AcceptAll,
    /// Mode 0 with the totem skip, the resolver's last argument (`0x525a4e`): `/target`.
    NoHostileTotem,
    /// Mode 3, the assist check and `UNIT_FIELD_HEALTH > 0`: `FollowUnit`'s first pass.
    AssistableAlive,
    /// Mode 1, the attack check and alive: `StartAttack`'s name.
    AttackableAlive,
}

impl ByNameScan<'_, '_> {
    /// The active player's guid: the group legs' self and the follow's refusal.
    fn me(&self) -> Option<u64> {
        self.self_q.single().ok().map(|(_, g, _, _)| g.0)
    }

    /// The active player's position, the follow gate's leash origin.
    fn origin(&self) -> Option<Vec3> {
        self.self_q
            .single()
            .ok()
            .map(|(_, _, tf, _)| tf.translation)
    }

    /// The search record's unit (`[record+0x14]`): the possessed unit (`0x5201c8`), else the
    /// active player (`0x5201cd`-`0x5201d3`).
    fn record_unit(&self) -> Option<(Entity, u64)> {
        self.viewer
            .charm_in_view()
            .or_else(|| self.self_q.single().ok().map(|(e, g, _, _)| (e, g.0)))
    }

    /// The walk's distance origin, the record unit's position (`0x52004c`-`0x520050`); without one
    /// the reference resolves nothing.
    fn record_origin(&self) -> Option<Vec3> {
        let (entity, _) = self.record_unit()?;
        self.units
            .get(entity)
            .ok()
            .map(|(_, _, tf, _)| tf.translation)
    }

    /// The record unit's descriptor, the actor of the per-candidate filter (`0x52002d`-`0x520032`).
    fn record_store(&self) -> Option<&ObjectStore> {
        let (entity, _) = self.record_unit()?;
        self.units.get(entity).ok().and_then(|(_, _, _, s)| s)
    }

    /// The mode-3 arm: alive, and the assist check as a friendly reaction (4+), the record unit
    /// acting.
    fn assistable_alive(&self, store: Option<&ObjectStore>) -> bool {
        if store.is_some_and(|s| s.0.unit_is_dead()) {
            return false;
        }
        let self_store = self.record_store();
        super::ring_reaction(
            self.factions.as_deref(),
            &self.reputations,
            super::party_of(self.group.as_deref()),
            store,
            self_store,
        ) >= 4
    }

    /// The mode-1 arm: the reads-dead triple, then the attack check, the record unit acting.
    fn attackable_alive(&self, store: Option<&ObjectStore>) -> bool {
        if store.is_some_and(|s| s.0.unit_reads_dead()) {
            return false;
        }
        let self_store = self.record_store();
        super::can_attack(
            store,
            self.factions.as_deref(),
            &self.reputations,
            super::party_of(self.group.as_deref()),
            self_store,
        )
    }

    /// The totem skip of `TargetUnit` (`0x525a4e`), `StartAttack` (`0x5230f8`) and `PetAttack`
    /// (`0x5d55f3`), the last resolver argument, which `0x520084` tests: a totem (creature type
    /// 11) not friendly to us, reaction under 4 (`0x52008a`-`0x5200a2`, `0x514050`), asked of the
    /// active player itself whoever the record unit is (`0x52007f`).
    fn hostile_totem(&self, store: Option<&ObjectStore>) -> bool {
        let Some(store) = store else {
            return false;
        };
        let sources = crate::units::creature_type::CreatureTypeSources::of_resources(
            &self.names,
            self.spells.as_deref(),
        );
        let self_store = self.self_q.single().ok().and_then(|(_, _, _, s)| s);
        skips_as_hostile_totem(sources.of(store), || {
            super::ring_reaction(
                self.factions.as_deref(),
                &self.reputations,
                super::party_of(self.group.as_deref()),
                Some(store),
                self_store,
            )
        })
    }

    /// The closest attackable unit by name, `StartAttack`'s search (`0x523090`).
    pub(super) fn attackable(&self, name: &str, exact: bool) -> Option<(Entity, u64)> {
        let mode = if exact {
            Match::ExactOnly
        } else {
            Match::PrefixOk
        };
        self.resolve(name, NameSearch::AnyUnit, Filter::AttackableAlive, mode)
            .map(|(entity, guid, _)| (entity, guid))
    }

    /// The follow start gate ([`follow_refusal_key`]): the key of the first refusal, for the UI's
    /// error display.
    fn follow_refusal(
        &self,
        followee: u64,
        followee_store: Option<&ObjectStore>,
        casting: bool,
        at: Option<Vec3>,
    ) -> Option<&'static str> {
        let self_store = self.self_q.single().ok().and_then(|(_, _, _, s)| s);
        let within_leash = match (at, self.origin()) {
            (Some(at), Some(me)) => at.distance_squared(me) < crate::player::FOLLOW_LEASH_SQ,
            _ => true,
        };
        follow_refusal_key(
            guid::is_player(followee),
            super::ring_reaction(
                self.factions.as_deref(),
                &self.reputations,
                super::party_of(self.group.as_deref()),
                followee_store,
                self_store,
            ) >= 4,
            self_store.is_some_and(|s| s.0.unit_is_dead()),
            self_store.is_some_and(|s| s.0.unit_flags() & crate::player::UNIT_FLAG_STUNNED != 0),
            casting,
            within_leash,
        )
    }

    /// Resolve a name to a unit through [`scan_units`], the mode argument deciding the filter.
    fn resolve(
        &self,
        query: &str,
        search: NameSearch,
        filter: Filter,
        mode: Match,
    ) -> Option<(Entity, u64, String)> {
        scan_units(
            self.units
                .iter()
                .map(|(e, g, tf, store)| (e, g.0, tf.translation, store)),
            self.record_origin(),
            self.record_unit().map(|(_, g)| g),
            &self.names,
            query,
            search,
            mode,
            |store| match filter {
                Filter::AcceptAll => true,
                Filter::NoHostileTotem => !self.hostile_totem(store),
                Filter::AssistableAlive => self.assistable_alive(store),
                Filter::AttackableAlive => {
                    self.attackable_alive(store) && !self.hostile_totem(store)
                }
            },
        )
    }
}

/// The squared distance the reference gives a group member out of view and the active player, the
/// float at `0xa02a3c` (`0x520331`, `0x52006a`).
pub(crate) const GROUP_DIST: f32 = 2.5e9;

/// What a dead unit adds to its squared distance, the float at `0xac8a74` (`0x5200dd`).
const DEAD_EXTRA: f32 = 10_000.0;

/// `CreatureType.dbc`'s Totem.
const CREATURE_TYPE_TOTEM: u32 = 11;

/// The totem skip's test: a totem whose reaction to us is under friendly.
fn skips_as_hostile_totem(creature_type: u32, reaction: impl FnOnce() -> u8) -> bool {
    creature_type == CREATURE_TYPE_TOTEM && reaction() < 4
}

/// One unit query's candidates, shared by [`ByNameScan`] and [`PlayerLookup`].
type UnitQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Guid,
        &'static Transform,
        Option<&'static ObjectStore>,
    ),
>;

/// The resolver's walk: a name to a unit, logging one `by-name:` line per call, ungated since it
/// runs per command: the candidates counted, the winner and on what. `keep` is the per-candidate
/// filter mode; `origin` is the search record unit's position, without which the reference resolves
/// nothing. The record unit `me` ranks at the group's distance, behind every other living unit
/// (`0x520058`-`0x52006a`).
#[allow(clippy::too_many_arguments)] // the resolver's own argument list
fn scan_units<'a>(
    units: impl Iterator<Item = (Entity, u64, Vec3, Option<&'a ObjectStore>)>,
    origin: Option<Vec3>,
    me: Option<u64>,
    names: &NameCache,
    query: &str,
    search: NameSearch,
    mode: Match,
    keep: impl Fn(Option<&ObjectStore>) -> bool,
) -> Option<(Entity, u64, String)> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    let Some(origin) = origin else {
        info!("by-name: \"{query}\" — no active player object; nothing resolves");
        return None;
    };
    let realm_form = query.contains('-');
    let mut considered = 0usize;
    let mut nameless = 0usize;
    let mut best: Option<(Entity, u64, f32, String)> = None;
    for (entity, guid, pos, store) in units {
        if !search.accepts(guid) || !keep(store) {
            continue;
        }
        let Some(name) = names.peek(guid) else {
            nameless += 1;
            continue;
        };
        considered += 1;
        let dist = if Some(guid) == me {
            GROUP_DIST
        } else {
            match_distance(pos.distance_squared(origin), store)
        };
        let full;
        let name = match names.player_realm(guid).filter(|_| realm_form) {
            Some(realm) => {
                full = format!("{name}-{realm}");
                full.as_str()
            }
            None => name,
        };
        if nearer(dist, best.as_ref().map(|b| b.2)) && name_matches(query, name, mode) {
            best = Some((entity, guid, dist, name.to_string()));
        }
    }
    match &best {
        Some((_, guid, dist, name)) => info!(
            "by-name: \"{query}\" ({search:?}) -> \"{name}\" guid {guid:#x} (squared distance {dist:.1}) \
             over {considered} named candidates ({nameless} unnamed)"
        ),
        None => info!(
            "by-name: \"{query}\" ({search:?}) -> NO MATCH over {considered} named candidates \
             ({nameless} unnamed, {mode:?}); target left untouched"
        ),
    }
    best.map(|(e, g, _, name)| (e, g, name))
}

/// The player-only name search for a caller that holds the [`NameCache`] mutably and so cannot take
/// [`ByNameScan`]: `DoEmote`'s target.
#[derive(SystemParam)]
pub(crate) struct PlayerLookup<'w, 's> {
    /// World positions, [`GlobalTransform`]: the chat drain already reads it, where `Transform`
    /// would put it in an undeclared order against every system that moves a unit.
    units: Query<
        'w,
        's,
        (
            Entity,
            &'static Guid,
            &'static GlobalTransform,
            Option<&'static ObjectStore>,
        ),
    >,
    self_q: Query<'w, 's, &'static GlobalTransform, With<SelfPlayer>>,
}

impl PlayerLookup<'_, '_> {
    /// The resolver's object walk with typemask `0x10`, filter mode 0 and no exact-only flag, past
    /// the active player, who scans at the group's distance (`0x51ffe0`): any other visible match or
    /// group member comes first, and a hit on ourselves is untargeted anyway. Selects nothing.
    pub(crate) fn find_other(&self, names: &NameCache, name: &str, me: Option<u64>) -> Option<u64> {
        let origin = self.self_q.single().ok().map(|tf| tf.translation());
        scan_units(
            self.units
                .iter()
                .filter(|(_, g, _, _)| Some(g.0) != me)
                .map(|(e, g, tf, store)| (e, g.0, tf.translation(), store)),
            origin,
            None,
            names,
            name,
            NameSearch::PlayerOnly,
            Match::PrefixOk,
            |_| true,
        )
        .map(|(_, g, _)| g)
    }

    /// The same walk over every player, with the exact-only flag as `StartDuel`'s second argument
    /// sets it.
    pub(crate) fn find_as(
        &self,
        names: &NameCache,
        name: &str,
        mode: Match,
    ) -> Option<(Entity, u64)> {
        let origin = self.self_q.single().ok().map(|tf| tf.translation());
        scan_units(
            self.units
                .iter()
                .map(|(e, g, tf, store)| (e, g.0, tf.translation(), store)),
            origin,
            None,
            names,
            name,
            NameSearch::PlayerOnly,
            mode,
            |_| true,
        )
        .map(|(e, g, _)| (e, g))
    }
}

impl PlayerLookup<'_, '_> {
    /// The resolver's name scan with typemask `0x10` and filter mode 5 or 6, which keep only
    /// ourselves and the group (`0x518e40`): the party slots, then the raid rows, held by no
    /// object and named in the cache, at the group's distance (`0x5202e1`, `0x52035d`); then the
    /// held players, ourselves at that same distance (`0x51ffe0`), so another held member outbids
    /// the unheld ones and ourselves loses to them. Nothing without our object (`0x5201b9`).
    pub(crate) fn find_group_member(
        &self,
        names: &NameCache,
        roster: &crate::spell::group_relation::GroupRoster,
        me: u64,
        held: impl Fn(u64) -> bool,
        query: &str,
        mode: Match,
    ) -> Option<u64> {
        let origin = self.self_q.single().ok().map(|tf| tf.translation())?;
        let unheld = unheld_group_match(names, roster, held, query, mode);
        let visible = scan_units(
            self.units
                .iter()
                .filter(|(_, g, _, _)| roster.in_group(Some(me), g.0))
                .map(|(e, g, tf, store)| (e, g.0, tf.translation(), store)),
            Some(origin),
            Some(me),
            names,
            query,
            NameSearch::PlayerOnly,
            mode,
            |_| true,
        )
        .map(|(_, g, _)| g);
        match visible {
            Some(g) if g != me => Some(g),
            _ => unheld.or(visible),
        }
    }
}

impl PlayerLookup<'_, '_> {
    /// Whether the resolver's name scan with typemask 8 and no filter finds a held unit: any
    /// creature, pet or player whose name answers `query` (`0x51ffe0`).
    pub(crate) fn held_unit_named(&self, names: &NameCache, query: &str, mode: Match) -> bool {
        !query.is_empty()
            && self.units.iter().any(|(_, g, _, store)| {
                let Some(store) = store.filter(|s| s.0.is_unit()) else {
                    return false;
                };
                let Some(name) = names.peek_unit(g.0, Some(store)) else {
                    return false;
                };
                // A dash asks for the realm form (`0x5202a5`).
                match names.player_realm(g.0).filter(|_| query.contains('-')) {
                    Some(realm) => name_matches(query, &format!("{name}-{realm}"), mode),
                    None => name_matches(query, name, mode),
                }
            })
    }
}

/// `DoEmote`'s name search past the token words, which needs only a guid. The token resolver's name
/// half (`0x60a630`) takes the active player, then the raid or else the party, by the whole name;
/// the scan (`0x52027e`) walks the party slots, then the raid, each member with no object and a
/// cached name, then the visible objects, whose `streamed` hit is [`PlayerLookup::find_other`]'s and
/// outbids the group's distance (`0x520331`).
pub(crate) fn emote_name_match(
    names: &NameCache,
    roster: &crate::spell::group_relation::GroupRoster,
    me: Option<u64>,
    streamed: Option<u64>,
    held: impl Fn(u64) -> bool,
    query: &str,
) -> Option<u64> {
    whole_name_in_group(names, roster, me, query).or_else(|| {
        streamed
            .filter(|&g| {
                names
                    .peek(g)
                    .is_some_and(|n| name_matches(query, n, Match::PrefixOk))
            })
            .or_else(|| unheld_group_match(names, roster, held, query, Match::PrefixOk))
    })
}

/// The token resolver's name half (`0x60a630`): the active player, then the raid or else the
/// party, by the whole name, held or not.
fn whole_name_in_group(
    names: &NameCache,
    roster: &crate::spell::group_relation::GroupRoster,
    me: Option<u64>,
    query: &str,
) -> Option<u64> {
    let group = if roster.raid.is_empty() {
        &roster.party
    } else {
        &roster.raid
    };
    me.into_iter().chain(group.iter().copied()).find(|&g| {
        names
            .peek(g)
            .is_some_and(|n| name_matches(query, n, Match::ExactOnly))
    })
}

/// The group scans (`0x5202e1`, `0x52035d`): the party slots, then the raid rows, each member the
/// object manager does not hold with a cached name matching over the compare length; all share one
/// distance (`0x520331`), so the first wins.
pub(crate) fn unheld_group_match(
    names: &NameCache,
    roster: &crate::spell::group_relation::GroupRoster,
    held: impl Fn(u64) -> bool,
    query: &str,
    mode: Match,
) -> Option<u64> {
    let matches = |name: &str| name_matches(query, name, mode);
    roster
        .party
        .iter()
        .chain(&roster.raid)
        .copied()
        .find(|&g| g != 0 && !held(g) && names.peek(g).is_some_and(matches))
}

/// `/target <name>` and the Lua `TargetByName(name, exactMatch)` through [`scan::commit`], the
/// stop, select, re-swing path a click takes. `exact` is the Lua second argument, which the
/// reference reads with default 0 as the resolver's exact-only flag. A miss leaves the target
/// alone, as neither failure edge reaches the selection set, and prints nothing; the reference
/// prints message `0x127` `ERR_UNIT_NOT_FOUND` there, or `0xb8` `ERR_GENERIC_NO_TARGET` for an
/// empty name.
///
/// The group legs (`0x520190`, filter mode 0): a group member or ourselves by the whole name first
/// (`0x5201e5`), then the visible units, then a party or raid member out of view, which every
/// other visible match outbids. A group pick goes through the script select helper (`0x5259e0`).
/// True when an unheld guid was newly selected, which the caller sounds (`0x524eef`).
pub(super) fn target_named(
    scan_params: &ByNameScan,
    commit: &mut SelectCommit,
    name: &str,
    exact: bool,
    sink: &mut dyn crate::frames::action::signals::SignalSink,
) -> bool {
    let query = name.trim();
    if query.is_empty() {
        return false;
    }
    let Some(me) = scan_params.me() else {
        info!("by-name: \"{query}\" — no active player object; nothing resolves");
        return false;
    };
    let mode = if exact {
        Match::ExactOnly
    } else {
        Match::PrefixOk
    };
    let roster = scan_params
        .group
        .as_deref()
        .map(|g| crate::spell::group_relation::GroupRoster::of(g, Some(me)))
        .unwrap_or_default();
    if let Some(guid) = whole_name_in_group(&scan_params.names, &roster, Some(me), query) {
        info!("by-name: \"{query}\" -> the group's whole name, guid {guid:#x}");
        return commit.target_if_valid(guid, sink);
    }
    let visible = scan_params.resolve(query, NameSearch::AnyUnit, Filter::NoHostileTotem, mode);
    if let Some((entity, guid, _)) = visible.as_ref().filter(|(_, g, _)| *g != me) {
        commit.commit(*entity, *guid, sink);
        return false;
    }
    let held = |g: u64| commit.index.0.contains_key(&g);
    if let Some(guid) = unheld_group_match(&scan_params.names, &roster, held, query, mode) {
        info!("by-name: \"{query}\" -> group member guid {guid:#x}, not held");
        return commit.target_if_valid(guid, sink);
    }
    if let Some((entity, guid, _)) = visible {
        commit.commit(entity, guid, sink);
    }
    false
}

/// `/assist [name]` and the Lua `AssistByName`: the basis is a named player, or bare the current
/// selection (`AssistUnit("target")`, `ChatFrame.lua:744`), and [`SelectCommit::assist`] selects
/// its target. True when an unheld guid was newly selected.
pub(super) fn assist_named(
    scan_params: &ByNameScan,
    commit: &mut SelectCommit,
    name: Option<&str>,
    how: &str,
    sink: &mut dyn crate::frames::action::signals::SignalSink,
) -> bool {
    let basis = match name {
        Some(name) => scan_params
            .resolve(
                name,
                NameSearch::PlayerOnly,
                Filter::AcceptAll,
                Match::PrefixOk,
            )
            .map(|(e, _, _)| e),
        None => commit.selection.target,
    };
    let Some(basis) = basis else {
        info!("assist ({how}): no basis unit; nothing to assist");
        return false;
    };
    // From here on this is `AssistUnit`'s tail too, one function as in the reference.
    commit.assist(basis, how, sink)
}

/// `FollowUnit`'s subject (`0x5224c0`): the resolver's players-only pass with filter mode 3, the
/// assist check and alive, then its any-unit pass with mode 0, both with the exact flag. Each pass
/// takes a unit token first, the empty string naming the target, and a token naming nobody falls
/// to the name scan; the subject must be a held unit. A miss is the error key the binding shows.
fn follow_subject(
    scan_params: &ByNameScan,
    tokens: &crate::frames::unit::UnitTokens,
    selection: &Selection,
    vm: crate::frames::unit::VmUnits<'_>,
    name: &str,
    exact: bool,
) -> Result<u64, &'static str> {
    let token = if name.is_empty() { "target" } else { name };
    let found = match tokens.guid_of(token, selection, vm) {
        // A player the first pass filters out the second takes, so a token's subject is any held
        // unit; one the object manager does not hold is no subject.
        Some(guid) => tokens
            .held(guid)
            .map(|(_, guid)| guid)
            .filter(|&guid| NameSearch::AnyUnit.accepts(guid)),
        None if name.is_empty() => None,
        None => {
            let mode = if exact {
                Match::ExactOnly
            } else {
                Match::PrefixOk
            };
            scan_params
                .resolve(name, NameSearch::PlayerOnly, Filter::AssistableAlive, mode)
                .or_else(|| scan_params.resolve(name, NameSearch::AnyUnit, Filter::AcceptAll, mode))
                .map(|(_, guid, _)| guid)
        }
    };
    found.ok_or_else(|| super::script::unit_miss_key(name))
}

/// What `FollowUnit`'s gate answers (`0x5224c0` -> `0x72b4a0`), for its caller to show, cancel and
/// arm in 12340's order.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FollowGate {
    /// Ourselves: refused with nothing shown (`0x72b4b8`).
    Silent,
    /// Refused with a line, whatever runs left alone: nothing named (`0x5225ad`, `0x5225c2`), or
    /// the gate's (`0x729bd0`, `0x72b552`, `0x72b576`, `0x72b594`).
    Refused(&'static str),
    /// The leash, whose line follows the arm's cancel (`0x715cd0`).
    TooFar,
    /// The followee to arm past the cancel, and the name `AUTOFOLLOW_BEGIN` carries (`0x72b62a`).
    Pass { guid: u64, name: String },
}

/// `FollowUnit`'s resolve and gate, inside its call and ahead of the arm's cancel.
#[allow(clippy::too_many_arguments)] // one system, the gate's whole read set
pub(crate) fn follow_gate(
    In((name, exact)): In<(String, bool)>,
    scan_params: ByNameScan,
    tokens: crate::frames::unit::UnitTokens,
    // The focus and the names a token reads, which the VM owns.
    vm: crate::frames::unit::UnitVm,
    selection: Res<Selection>,
    index: Res<GuidIndex>,
    stores: Query<&ObjectStore>,
    places: Query<&Transform>,
    cast: Option<Res<crate::spell::PendingCast>>,
) -> FollowGate {
    let guid = match follow_subject(&scan_params, &tokens, &selection, vm.view(), &name, exact) {
        Ok(guid) => guid,
        Err(key) => {
            info!("follow: \"{name}\" names no unit — {key}");
            return FollowGate::Refused(key);
        }
    };
    // Ourselves: the arm refuses silently (`0x72b4a0`).
    if scan_params.me() == Some(guid) {
        info!("follow: refused — the subject is ourselves");
        return FollowGate::Silent;
    }
    let entity = index.0.get(&guid);
    let followee = entity.and_then(|e| stores.get(*e).ok());
    let at = entity.and_then(|e| places.get(*e).ok().map(|t| t.translation));
    if let Some(key) = scan_params.follow_refusal(
        guid,
        followee,
        cast.as_deref().is_some_and(|c| c.in_flight()),
        at,
    ) {
        info!("follow: refused — {key}");
        return if key == FOLLOW_TOO_FAR {
            FollowGate::TooFar
        } else {
            FollowGate::Refused(key)
        };
    }
    let name = scan_params.names.peek(guid).unwrap_or_default().to_string();
    FollowGate::Pass { guid, name }
}

/// `FollowUnit`'s arm past its cancel: the follow set, and us stood up (`0x7274a4`, `0x72759b`).
/// Follow sends nothing on the wire.
pub(crate) fn start_follow(
    In(guid): In<u64>,
    me: Query<&ObjectStore, With<SelfPlayer>>,
    mut follow: ResMut<crate::player::FollowState>,
    mut stand: MessageWriter<crate::player::StandStateRequest>,
    clock: crate::runtime::async_clock::AsyncClock,
) {
    info!("follow: now following guid {guid:#x}");
    follow.start(guid, clock.now());
    if me.single().is_ok_and(|s| s.0.unit_stand_state() != 0) {
        stand.write(crate::player::StandStateRequest { state: 0 });
    }
}

/// Everything [`scan::commit`], the one selection-set path, needs.
#[derive(SystemParam)]
#[allow(clippy::type_complexity)] // one bundled param, the app's convention for big query sets
pub(crate) struct SelectCommit<'w, 's> {
    pub(super) selection: ResMut<'w, Selection>,
    pub(crate) seam: crate::units::creature_anim::AttackSeam<'w, 's>,
    // Our own body: the guid, the store `can_attack` reads, and whether we are mid-swing.
    me: Query<
        'w,
        's,
        (
            &'static Guid,
            Option<&'static ObjectStore>,
            Has<crate::units::creature_anim::Engaged>,
        ),
        With<SelfPlayer>,
    >,
    pub(super) stores: Query<'w, 's, &'static ObjectStore>,
    /// The guid to entity map, the reference's lookup.
    index: Res<'w, GuidIndex>,
    factions: Option<Res<'w, super::Factions>>,
    reputations: Res<'w, benilla_session::net::Reputations>,
    /// The group, for the reaction's party rung; none without the party plugin.
    group: Option<Res<'w, crate::frames::party::GroupState>>,
    /// `assistAttack`, the assist tail's second leg.
    assist_attack: Res<'w, super::AssistAttack>,
    /// The setter's head.
    setter: scan::SetterInputs<'w, 's>,
}

impl SelectCommit<'_, '_> {
    /// The shared assist tail (byte-identical in `AssistByName`): the basis unit's
    /// `UNIT_FIELD_TARGET` goes to the script select helper (`0x525f25` calls `0x5259e0`), so a
    /// held unit, or a group member or pet the object manager does not hold, is selected. Every
    /// other miss is silent and deselects nothing: a basis targeting nothing, or a stranger out of
    /// view. With `assistAttack` set, the tail then opens the swing on an attackable unit. True when
    /// an unheld guid was newly selected, which the caller sounds (`0x524eef`).
    pub(super) fn assist(
        &mut self,
        basis: Entity,
        how: &str,
        sink: &mut dyn crate::frames::action::signals::SignalSink,
    ) -> bool {
        let Some(guid) = self
            .stores
            .get(basis)
            .ok()
            .and_then(|s| s.0.unit_target())
            .filter(|g| *g != 0)
        else {
            info!("assist ({how}): the basis unit is targeting nothing; silent no-op");
            return false;
        };
        let Some(entity) = self.index.0.get(&guid).copied() else {
            // An unheld guid: a group member or pet by guid alone, else a no-op; never attackable.
            info!("assist ({how}): the basis is targeting guid {guid:#x}, which is not held");
            return self.target_if_valid(guid, sink);
        };
        info!("assist ({how}) -> the basis unit's target, guid {guid:#x}");
        self.commit(entity, guid, sink);
        // The attack leg runs after the whole setter, its event and rest (`0x525f25`): held for the
        // step's tail, else now, `assistAttack` read then (`0x525f2a`).
        if let Some(hold) = self.seam.setter_rest.as_deref_mut().filter(|h| h.held) {
            hold.assist = Some(guid);
        } else if self.assist_attack.0 {
            info!("assist ({how}): assistAttack is on -> the combat enter");
            let me = self.me.single().ok();
            let engaged = me.is_some_and(|(_, _, engaged)| engaged);
            let attackable = super::relations::can_attack(
                self.stores.get(entity).ok(),
                self.factions.as_deref(),
                &self.reputations,
                super::party_of(self.group.as_deref()),
                me.and_then(|(_, store, _)| store),
            ) && me.is_none_or(|(g, ..)| g.0 != guid);
            self.seam.enter(guid, attackable, engaged, sink);
        }
        false
    }

    /// Whether we are mid-swing, which a deselect stops.
    pub(super) fn engaged(&self) -> bool {
        self.me.single().is_ok_and(|(_, _, engaged)| engaged)
    }

    /// Deselect, a no-op with nothing selected; see [`super::click::clear`].
    pub(super) fn clear(&mut self, sink: &mut dyn crate::frames::action::signals::SignalSink) {
        let engaged = self.engaged();
        super::click::deselect(self.selection.as_mut(), &mut self.seam, engaged, sink);
    }

    /// The reference's select on a looted object, which tests `TYPEMASK_UNIT` first.
    pub(crate) fn select_unit(
        &mut self,
        guid: u64,
        sink: &mut dyn crate::frames::action::signals::SignalSink,
    ) {
        let Some(&entity) = self.index.0.get(&guid) else {
            return;
        };
        if self.stores.get(entity).is_ok_and(ObjectStore::is_unit) {
            self.commit(entity, guid, sink);
        }
    }

    /// The script verbs' select (`0x5259e0`): a held unit, else a group member or pet by guid alone;
    /// anything else is a no-op. True when an unheld guid was newly selected, which the caller
    /// sounds (`0x524eef`).
    pub(super) fn target_if_valid(
        &mut self,
        guid: u64,
        sink: &mut dyn crate::frames::action::signals::SignalSink,
    ) -> bool {
        if let Some(&entity) = self.index.0.get(&guid) {
            self.commit(entity, guid, sink);
            return false;
        }
        let me = self.me.single().ok();
        let own = me.and_then(|(g, store, _)| Some((g.0, &store?.0)));
        let held = |member: u64| {
            let &entity = self.index.0.get(&member)?;
            self.stores.get(entity).ok().map(|s| &s.0)
        };
        if !self
            .group
            .as_deref()
            .is_some_and(|g| g.names_member_or_pet(guid, own, held))
        {
            return false;
        }
        scan::commit_at(
            self.selection.as_mut(),
            &mut self.seam,
            None,
            guid,
            None,
            me.is_some_and(|(_, _, engaged)| engaged),
            self.setter.head(me.map(|(g, _, _)| g.0), None),
            false,
            sink,
        )
        .changed
    }

    /// Select a resolved guid, the reference's arm 1, through [`scan::commit`].
    pub(super) fn commit(
        &mut self,
        entity: Entity,
        guid: u64,
        sink: &mut dyn crate::frames::action::signals::SignalSink,
    ) {
        let me = self.me.single().ok();
        // The re-swing's gate is `StartAttack`'s on the new target: alive, then the attack check,
        // so a body is switched to and never swung at.
        let target_store = self.stores.get(entity).ok();
        let attackable = scan::attack_target_valid(
            target_store,
            self.factions.as_deref(),
            &self.reputations,
            super::party_of(self.group.as_deref()),
            me.and_then(|(_, store, _)| store),
        );
        scan::commit(
            self.selection.as_mut(),
            &mut self.seam,
            entity,
            guid,
            target_store,
            me.is_some_and(|(_, _, engaged)| engaged),
            self.setter.head(me.map(|(g, _, _)| g.0), target_store),
            attackable,
            sink,
        );
    }

    /// The setter (`0x524bf0`) on any guid, as `TargetTotem` (`0x526340`) calls it: a held object
    /// through [`Self::commit`], an unheld guid selected by guid alone (the setter's no-object arm,
    /// with no group check). True when an unheld guid was newly selected, which the caller sounds.
    pub(super) fn commit_guid(
        &mut self,
        guid: u64,
        sink: &mut dyn crate::frames::action::signals::SignalSink,
    ) -> bool {
        if let Some(&entity) = self.index.0.get(&guid) {
            self.commit(entity, guid, sink);
            return false;
        }
        let me = self.me.single().ok();
        scan::commit_at(
            self.selection.as_mut(),
            &mut self.seam,
            None,
            guid,
            None,
            me.is_some_and(|(_, _, engaged)| engaged),
            self.setter.head(me.map(|(g, _, _)| g.0), None),
            false,
            sink,
        )
        .changed
    }
}

/// Resolution result for `InteractUnit(unitToken[, exactMatch])` (`0x527f00`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InteractResolve {
    /// Active player object is absent (`0x5277ce` returns 1 without interacting).
    NoActivePlayer,
    /// Active player is held; `Some(entity)` is the resolved held object, `None` a miss.
    Target(Option<Entity>),
}

/// `InteractUnit` (`0x527f00`) object lookup: `"mouseover"` reads `[0xbd07a0]`; any other string
/// runs the closest object match (`0x520190`, typemask `0x1`, filter 0, `exact`): the token first
/// (`0x5201e5`), then the out-of-view party and raid members, then every held object by name.
pub(crate) fn resolve_interact_unit(
    world: &mut World,
    vm: benilla_ui::script::UiScript,
    unit: String,
    exact: bool,
) -> InteractResolve {
    world
        .run_system_cached_with(resolve_interact_unit_step, (vm, unit, exact))
        .unwrap_or(InteractResolve::Target(None))
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn resolve_interact_unit_step(
    In((vm, unit, exact)): In<(benilla_ui::script::UiScript, String, bool)>,
    self_q: Query<(Entity, &Guid, Option<&Transform>), With<SelfPlayer>>,
    viewer: crate::player::far_sight::Viewer,
    objects: Query<(
        Entity,
        &Guid,
        Option<&Transform>,
        Option<&ObjectStore>,
        Option<&benilla_session::net::NetEntity>,
    )>,
    tokens: crate::frames::unit::UnitTokens,
    selection: Res<Selection>,
    mouseover: Option<Res<super::MouseoverGuid>>,
    index: Res<GuidIndex>,
    names: Res<NameCache>,
    go_templates: Option<Res<crate::game_world::go_templates::GameObjectTemplates>>,
    group: Option<Res<crate::frames::party::GroupState>>,
) -> InteractResolve {
    use benilla_protocol::messages::ObjectType;
    use benilla_protocol::EntityKind;

    let Ok((self_entity, self_guid, self_tf)) = self_q.single() else {
        return InteractResolve::NoActivePlayer;
    };
    // `0x527f44`: case-insensitive `"mouseover"` reads `[0xbd07a0]` directly.
    if unit.eq_ignore_ascii_case("mouseover") {
        let entity = mouseover
            .as_deref()
            .and_then(|m| m.0)
            .and_then(|g| index.0.get(&g).copied());
        return InteractResolve::Target(entity);
    }
    // The empty name is the target: the match asks the resolver to default to it (`0x5201d8`,
    // `0x60ac15`-`0x60ac20`); no target is guid 0, no match (`0x520209`).
    if unit.is_empty() {
        return InteractResolve::Target(selection.target);
    }
    // `0x5201e5`: a token naming a unit is the match, held or not (an unheld one finds no object at
    // `0x5277fa`). `"none"` reads guid all-ones, no object either. Any other token naming nobody
    // resolves to the sentinel (`0x60b00a`), which the match takes as a name (`0x5201f5`-`0x520203`).
    match tokens.token_guid_or_unknown(&unit, &selection, crate::frames::unit::VmUnits::of(&vm)) {
        Ok(Some(guid)) => {
            return InteractResolve::Target(index.0.get(&guid).copied());
        }
        Ok(None) if unit.eq_ignore_ascii_case("none") => return InteractResolve::Target(None),
        Ok(None) | Err(()) => {}
    }
    // `0x52027e`: the name as given, untrimmed (`0x52029d`).
    let query = unit.as_str();
    let mode = if exact {
        Match::ExactOnly
    } else {
        Match::PrefixOk
    };
    // The party and raid members the object manager does not hold, at the group distance, before
    // the visible walk; such a match has no object, so the right-click finds none (`0x5277fa`).
    let roster = group
        .as_deref()
        .map(|g| crate::spell::group_relation::GroupRoster::of(g, Some(self_guid.0)))
        .unwrap_or_default();
    let mut best: Option<(f32, Option<Entity>)> =
        unheld_group_match(&names, &roster, |g| index.0.contains_key(&g), query, mode)
            .map(|_| (GROUP_DIST, None));
    let realm_form = query.contains('-');
    let (record_entity, record_guid) = viewer.charm_in_view().unwrap_or((self_entity, self_guid.0));
    let origin = objects
        .get(record_entity)
        .ok()
        .and_then(|(_, _, tf, ..)| tf.map(|t| t.translation))
        .or_else(|| self_tf.map(|t| t.translation))
        .unwrap_or(Vec3::ZERO);

    for (entity, guid_c, tf, store, net) in &objects {
        let g = guid_c.0;
        let kind = net.map(|n| n.kind);
        let is_unit = matches!(kind, Some(EntityKind::Unit | EntityKind::Player))
            || guid::is_player(g)
            || guid::is_creature_or_pet(g)
            || store.is_some_and(ObjectStore::is_unit);
        let is_go = matches!(kind, Some(EntityKind::GameObject))
            || store.is_some_and(|s| matches!(s.0.object_type(), Some(ObjectType::GameObject)));
        // A corpse or dynamic object names nothing (the name getter's null), so never matches.
        let raw_name = if is_unit {
            names.peek_unit(g, store)
        } else if is_go {
            go_templates.as_deref().and_then(|t| t.peek_name(g, store))
        } else {
            None
        };
        let Some(base_name) = raw_name else {
            continue;
        };
        let full;
        let name = if is_unit && realm_form {
            match names.player_realm(g) {
                Some(realm) => {
                    full = format!("{base_name}-{realm}");
                    full.as_str()
                }
                None => base_name,
            }
        } else {
            base_name
        };
        if !name_matches(query, name, mode) {
            continue;
        }
        let raw_dist = tf.map_or(0.0, |t| origin.distance_squared(t.translation));
        let dist = if g == record_guid {
            GROUP_DIST
        } else if is_unit {
            match_distance(raw_dist, store)
        } else {
            raw_dist
        };
        if nearer(dist, best.map(|(d, _)| d)) {
            best = Some((dist, Some(entity)));
        }
    }
    InteractResolve::Target(best.and_then(|(_, e)| e))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One player candidate for [`scan_units`]: guid, name, distance along x, store.
    type Candidate = (u64, &'static str, f32, Option<ObjectStore>);

    /// Run the walk over `candidates` from the origin, players only, and return the winner's guid.
    fn pick(
        query: &str,
        mode: Match,
        candidates: &[Candidate],
        realms: &[(u64, &str)],
    ) -> Option<u64> {
        let mut names = NameCache::default();
        for &(guid, name, _, _) in candidates {
            names.insert_player(guid, name.to_string(), None);
        }
        for &(guid, realm) in realms {
            names.set_player_realm(guid, realm.to_string());
        }
        scan_units(
            candidates.iter().map(|(guid, _, x, store)| {
                (
                    Entity::PLACEHOLDER,
                    *guid,
                    Vec3::new(*x, 0.0, 0.0),
                    store.as_ref(),
                )
            }),
            Some(Vec3::ZERO),
            Some(ME),
            &names,
            query,
            NameSearch::PlayerOnly,
            mode,
            |_| true,
        )
        .map(|(_, g, _)| g)
    }

    /// The active player's guid in [`pick`].
    const ME: u64 = 0x99;

    /// A unit at 0 health of 100.
    fn dead() -> Option<ObjectStore> {
        use benilla_protocol::field::{FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH};
        Some(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (FIELD_UNIT_HEALTH, 0),
            (FIELD_UNIT_MAXHEALTH, 100),
        ])))
    }

    /// The scan's order: a member's whole name first, a visible player over an unstreamed member,
    /// an unstreamed member over nobody, party slots before the raid, and a member with an object or
    /// no cached name not at all.
    #[test]
    fn the_emote_search_finds_a_group_member_out_of_streaming_range() {
        use crate::spell::group_relation::GroupRoster;

        const ME: u64 = 1;
        const FAR: u64 = 2;
        const NEAR: u64 = 3;
        const NAMELESS: u64 = 4;
        const STRANGER: u64 = 5;
        const RAIDER: u64 = 6;

        let mut names = NameCache::default();
        for (guid, name) in [
            (ME, "Claude"),
            (FAR, "Farley"),
            (NEAR, "Nearby"),
            (STRANGER, "Farmer"),
            (RAIDER, "Raidley"),
        ] {
            names.insert_player(guid, name.to_string(), None);
        }
        let roster = GroupRoster {
            party: vec![NAMELESS, FAR, NEAR],
            raid: Vec::new(),
        };
        let held = |g| g == NEAR || g == ME || g == STRANGER;
        let find =
            |streamed, query| emote_name_match(&names, &roster, Some(ME), streamed, held, query);
        assert_eq!(
            find(None, "Farley"),
            Some(FAR),
            "the whole name, unstreamed"
        );
        assert_eq!(find(None, "farl"), Some(FAR), "a prefix, unstreamed");
        assert_eq!(
            find(Some(STRANGER), "Far"),
            Some(STRANGER),
            "visible outbids"
        );
        assert_eq!(find(None, "Claude"), Some(ME), "the whole own name");
        assert_eq!(
            find(None, "Near"),
            None,
            "a member with an object is the scan's"
        );
        assert_eq!(find(Some(NEAR), "Near"), Some(NEAR));
        assert_eq!(find(None, "Zed"), None);
        assert_eq!(
            find(Some(STRANGER), "Farz"),
            None,
            "a hit must start with the whole query"
        );
        let raid = GroupRoster {
            party: Vec::new(),
            raid: vec![ME, RAIDER],
        };
        assert_eq!(
            emote_name_match(&names, &raid, Some(ME), None, held, "Raid"),
            Some(RAIDER),
            "the raid roster, when the party slots miss"
        );
    }

    /// Filter modes 1 (`StartAttack`) and 2 (`/follow`) skip the group scans (`0x5202c3`), so a
    /// member out of view never resolves for them; the unheld scan alone takes them.
    #[test]
    fn the_attack_and_follow_modes_never_take_a_member_out_of_view() {
        use crate::spell::group_relation::GroupRoster;
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 1;
        const MEMBER: u64 = 0x1234;
        let mut world = World::new();
        world.init_resource::<NameCache>();
        world.init_resource::<benilla_session::net::Reputations>();
        world.init_resource::<crate::frames::party::GroupState>();
        world
            .resource_mut::<crate::frames::party::GroupState>()
            .apply_list(
                0,
                0,
                vec![benilla_protocol::messages::GroupMemberEntry {
                    name: "Brisca".into(),
                    guid: MEMBER,
                    status: benilla_protocol::messages::member_status::ONLINE,
                    flags: 0,
                    roles: 0,
                }],
                ME,
                None,
                Some(ME),
            );
        world
            .resource_mut::<NameCache>()
            .insert_player(MEMBER, "Brisca".into(), None);
        world.spawn((SelfPlayer, Guid(ME), Transform::default()));
        for filter in [Filter::AttackableAlive, Filter::AssistableAlive] {
            let hit = world
                .run_system_once(move |scan: ByNameScan| {
                    scan.resolve("Brisca", NameSearch::PlayerOnly, filter, Match::PrefixOk)
                })
                .expect("the resolve runs as a one-shot system");
            assert_eq!(hit, None, "{filter:?}");
        }
        let roster = GroupRoster {
            party: vec![MEMBER],
            raid: Vec::new(),
        };
        let names = world.resource::<NameCache>();
        assert_eq!(
            unheld_group_match(names, &roster, |_| false, "bris", Match::PrefixOk),
            Some(MEMBER)
        );
        assert_eq!(
            unheld_group_match(names, &roster, |_| false, "bris", Match::ExactOnly),
            None
        );
        assert_eq!(
            unheld_group_match(names, &roster, |_| true, "Brisca", Match::ExactOnly),
            None,
            "a held member is the visible scan's"
        );
    }

    /// While we possess a unit the search record's unit is that unit (`0x5201c8`): the walk measures
    /// from it (`0x52004c`), it ranks at the group's distance (`0x520058`-`0x52006a`) and our body
    /// at its real one. The bit clear (`0x6dd06a`) or another charmer keeps the player.
    #[test]
    fn a_charm_in_view_is_the_searchs_origin() {
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_PLAYER_FARSIGHT, FIELD_UNIT_CHARMEDBY, FIELD_UNIT_FLAGS,
        };
        use bevy::ecs::system::RunSystemOnce;

        const ME: u64 = 1;
        const MC: u64 = 2;
        let run = |engaged: bool, charmer: u64, query: &'static str| {
            let mut world = World::new();
            world.init_resource::<NameCache>();
            world.init_resource::<benilla_session::net::Reputations>();
            let fields = |pairs: &[(u16, u32)]| {
                Some(ObjectStore(benilla_protocol::ObjectFields::from_pairs(
                    pairs,
                )))
            };
            let at = |x: f32| Transform::from_xyz(x, 0.0, 0.0);
            let me = world
                .spawn((
                    SelfPlayer,
                    Guid(ME),
                    at(0.0),
                    fields(&[
                        (FIELD_OBJECT_TYPE, 0x19),
                        (FIELD_PLAYER_FARSIGHT, MC as u32),
                        (FIELD_PLAYER_FARSIGHT + 1, 0),
                    ])
                    .unwrap(),
                ))
                .id();
            let mc = world
                .spawn((
                    Guid(MC),
                    at(100.0),
                    fields(&[
                        (FIELD_OBJECT_TYPE, 0x9),
                        (FIELD_UNIT_FLAGS, super::super::UNIT_FLAG_POSSESSED),
                        (FIELD_UNIT_CHARMEDBY, charmer as u32),
                        (FIELD_UNIT_CHARMEDBY + 1, 0),
                    ])
                    .unwrap(),
                ))
                .id();
            let mut index = benilla_session::net::GuidIndex::default();
            index.0.insert(ME, me);
            index.0.insert(MC, mc);
            for (guid, name, x) in [
                (ME, "Mira", 0.0),
                (MC, "Mirage", 100.0),
                (3, "Bobby", 5.0),
                (4, "Bob", 90.0),
                (5, "Mirabel", 250.0),
            ] {
                if guid > MC {
                    let e = world.spawn((Guid(guid), at(x))).id();
                    index.0.insert(guid, e);
                }
                world
                    .resource_mut::<NameCache>()
                    .insert_player(guid, name.into(), None);
            }
            world.insert_resource(index);
            world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
            world.insert_resource(crate::spell::auto_combat::CombatModeFlags(
                u32::from(engaged) * crate::spell::auto_combat::MODE_FAR_SIGHT,
            ));
            world
                .run_system_once(move |scan: ByNameScan| {
                    scan.resolve(
                        query,
                        NameSearch::PlayerOnly,
                        Filter::AcceptAll,
                        Match::PrefixOk,
                    )
                    .map(|(_, g, _)| g)
                })
                .expect("the resolve runs as a one-shot system")
        };
        assert_eq!(run(false, ME, "bob"), Some(3), "from our body");
        assert_eq!(run(true, ME, "bob"), Some(4), "from the possessed unit");
        assert_eq!(run(true, 9, "bob"), Some(3), "another charmer");
        assert_eq!(
            run(false, ME, "mira"),
            Some(2),
            "our body at the group's distance"
        );
        assert_eq!(
            run(true, ME, "mira"),
            Some(1),
            "our body at its real distance, the possessed unit at the group's"
        );
    }

    /// The compare runs to the query's length: a shared first letter is no match, and a query
    /// longer than the name fails.
    #[test]
    fn a_prefix_match_must_cover_the_whole_query() {
        assert!(!name_matches("Bob", "Brian", Match::PrefixOk));
        assert!(name_matches("Bob", "Bobby", Match::PrefixOk));
        assert!(name_matches("bOB", "Bobby", Match::PrefixOk), "case folded");
        assert!(!name_matches("Bobby", "Bob", Match::PrefixOk));
        assert!(!name_matches("zzz", "Ragnaros", Match::PrefixOk));
    }

    /// The fold is the client's UTF-8 one, not ASCII's: a Latin-1 capital matches its small letter.
    #[test]
    fn the_compare_folds_accented_letters() {
        assert!(name_matches("élu", "Élune", Match::PrefixOk));
        assert!(name_matches("ÉLUNE", "élune", Match::ExactOnly));
    }

    /// `/target Bob` with Brian alone in view leaves the target alone.
    #[test]
    fn a_shared_first_letter_resolves_nobody() {
        assert_eq!(
            pick("Bob", Match::PrefixOk, &[(1, "Brian", 2.0, None)], &[]),
            None
        );
        assert_eq!(
            pick("Bob", Match::PrefixOk, &[(1, "Bobby", 2.0, None)], &[]),
            Some(1)
        );
    }

    /// One tier: the nearest match wins, a whole-name hit included (`0x520151`).
    #[test]
    fn the_nearest_match_wins_over_a_farther_whole_name() {
        let near_prefix = (1, "Bobby", 5.0, None);
        let far_exact = (2, "Bob", 20.0, None);
        assert_eq!(
            pick(
                "bob",
                Match::PrefixOk,
                &[far_exact.clone(), near_prefix.clone()],
                &[]
            ),
            Some(1)
        );
        assert_eq!(
            pick("bob", Match::ExactOnly, &[far_exact, near_prefix], &[]),
            Some(2),
            "exact-only skips the nearer prefix"
        );
    }

    /// A dead unit's squared distance counts 10000 more (`0x5200dd`): behind a living match within
    /// 100 yd, ahead of the active player at the group's distance.
    #[test]
    fn a_dead_match_ranks_behind_the_living() {
        let corpse = (1, "Bobby", 1.0, dead());
        let living = (2, "Bobbins", 90.0, None);
        assert_eq!(
            pick("bob", Match::PrefixOk, &[corpse.clone(), living], &[]),
            Some(2)
        );
        let me = (ME, "Bobo", 0.0, None);
        assert_eq!(pick("bob", Match::PrefixOk, &[me, corpse], &[]), Some(1));
    }

    /// 10000 is added to the squared distance (`0x5200dd`), so a corpse at 10 yd ranks as a living
    /// match at sqrt(10100), about 100.5 yd: dead, feigning (dynflag `0x20`) or lying dead (stand
    /// state 7).
    #[test]
    fn a_near_corpse_outranks_a_living_namesake_past_the_penalty() {
        use benilla_protocol::field::{
            FIELD_UNIT_BYTES_1, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH,
        };
        let alive_with = |field: u16, value: u32| {
            Some(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_UNIT_HEALTH, 100),
                (FIELD_UNIT_MAXHEALTH, 100),
                (field, value),
            ])))
        };
        for store in [
            dead(),
            alive_with(FIELD_UNIT_DYNAMIC_FLAGS, 0x20),
            alive_with(FIELD_UNIT_BYTES_1, 7),
        ] {
            let corpse = (1, "Bob", 10.0, store);
            for (living_at, winner) in [(100.4, 2), (100.6, 1)] {
                let living = (2, "Bob", living_at, None);
                for candidates in [[corpse.clone(), living.clone()], [living, corpse.clone()]] {
                    assert_eq!(
                        pick("bob", Match::PrefixOk, &candidates, &[]),
                        Some(winner),
                        "living at {living_at}"
                    );
                }
            }
        }
    }

    /// A tie keeps the incumbent, and a NaN never displaces.
    #[test]
    fn ties_keep_the_incumbent_and_nan_never_displaces() {
        assert_eq!(
            pick(
                "bob",
                Match::PrefixOk,
                &[(1, "Bob", 4.0, None), (2, "Bob", 4.0, None)],
                &[]
            ),
            Some(1)
        );
        assert!(!nearer(4.0, Some(4.0)));
        assert!(!nearer(f32::NAN, Some(4.0)));
        assert!(!nearer(f32::NAN, None));
        assert!(nearer(1.0e30, None));
    }

    /// A query holding `-` matches a player from another realm by `name-realm`, and only then.
    #[test]
    fn a_dashed_query_matches_the_realm_form() {
        let visitor = [(1, "Bob", 3.0, None)];
        let realms = [(1, "Outland")];
        assert_eq!(pick("bob-out", Match::PrefixOk, &visitor, &realms), Some(1));
        assert_eq!(
            pick("Bob-Outland", Match::ExactOnly, &visitor, &realms),
            Some(1)
        );
        assert_eq!(pick("Bob", Match::ExactOnly, &visitor, &realms), Some(1));
        assert_eq!(pick("Bob-Outland", Match::PrefixOk, &visitor, &[]), None);
    }

    /// `StartAttack` skips a totem not friendly to us, and only a totem.
    #[test]
    fn the_attack_search_skips_a_hostile_totem() {
        assert!(skips_as_hostile_totem(CREATURE_TYPE_TOTEM, || 1));
        assert!(skips_as_hostile_totem(CREATURE_TYPE_TOTEM, || 3));
        assert!(!skips_as_hostile_totem(CREATURE_TYPE_TOTEM, || 4));
        assert!(!skips_as_hostile_totem(7, || 1));
    }

    /// `/target` passes over a totem that is not friendly to us, by a shared prefix and by its own
    /// name (`0x525a4e`, `0x520084`-`0x5200a2`), and takes a friendly one; the accept-all searches
    /// take both.
    #[test]
    fn the_target_search_skips_a_hostile_totem_and_takes_a_friendly_one() {
        use crate::spell::targeting::corpse_fixture as fx;
        use benilla_protocol::field::{
            FIELD_OBJECT_ENTRY, FIELD_OBJECT_TYPE, FIELD_UNIT_FACTIONTEMPLATE,
        };
        use bevy::ecs::system::RunSystemOnce;

        const TOTEM: u64 = 0xF130_0000_6400_0001;
        const WOLF: u64 = 0xF130_0000_6500_0002;
        // The totem is nearer than the wolf.
        let world_with = |totem_faction: u32| {
            let (tx, _rx) = crossbeam_channel::unbounded();
            let mut world = World::new();
            world.insert_resource(benilla_session::net::NetCommands(tx));
            world.init_resource::<Selection>();
            world.init_resource::<crate::spell::QueuedMeleeSpell>();
            world.init_resource::<crate::spell::AutoRepeatActive>();
            world.init_resource::<crate::frames::loot::LootState>();
            world.init_resource::<crate::frames::loot::LootLatch>();
            world.init_resource::<Messages<crate::units::creature_anim::SheathRequest>>();
            world.init_resource::<super::super::AssistAttack>();
            world.init_resource::<GuidIndex>();
            world.init_resource::<benilla_session::net::Reputations>();
            world.insert_resource(fx::factions());
            let mut names = NameCache::default();
            for (entry, name, creature_type) in [
                (100, "Stoneclaw Totem", CREATURE_TYPE_TOTEM),
                (101, "Stone Wolf", 1),
            ] {
                names.insert_creature(
                    entry,
                    Some(crate::units::names::CreatureRecord {
                        name: name.into(),
                        creature_type,
                        ..Default::default()
                    }),
                );
            }
            world.insert_resource(names);
            world.spawn((SelfPlayer, Guid(ME), Transform::default(), fx::caster(1.5)));
            for (guid, entry, faction, x) in
                [(TOTEM, 100, totem_faction, 5.0), (WOLF, 101, 2, 20.0)]
            {
                world.spawn((
                    Guid(guid),
                    Transform::from_xyz(x, 0.0, 0.0),
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                        (FIELD_OBJECT_TYPE, 0x9),
                        (FIELD_OBJECT_ENTRY, entry),
                        (FIELD_UNIT_FACTIONTEMPLATE, faction),
                    ])),
                ));
            }
            world
        };
        let target = |totem_faction: u32, name: &'static str| {
            let mut world = world_with(totem_faction);
            world
                .run_system_once(move |scan: ByNameScan, mut commit: SelectCommit| {
                    target_named(&scan, &mut commit, name, false, &mut Vec::new());
                    commit.selection.guid
                })
                .expect("the search runs as a one-shot system")
        };
        // Template 2 is hostile to our template 1, template 1 friendly.
        assert_eq!(target(2, "Stone"), Some(WOLF), "the farther unit");
        assert_eq!(target(2, "Stoneclaw Totem"), None, "its own name");
        assert_eq!(target(1, "Stone"), Some(TOTEM), "a friendly totem");
        let any = world_with(2)
            .run_system_once(|scan: ByNameScan| {
                scan.resolve(
                    "Stone",
                    NameSearch::AnyUnit,
                    Filter::AcceptAll,
                    Match::PrefixOk,
                )
                .map(|(_, guid, _)| guid)
            })
            .expect("the search runs as a one-shot system");
        assert_eq!(any, Some(TOTEM), "the searches that pass 0");
    }

    /// A dead player following a creature sees `ERR_INVALID_FOLLOW_TARGET`, not `ERR_PLAYER_DEAD`:
    /// the two followee checks come first and share message `0x128`.
    #[test]
    fn the_follow_gate_refuses_in_the_references_own_order() {
        // The clean case.
        assert_eq!(
            follow_refusal_key(true, true, false, false, false, true),
            None
        );
        // A creature refuses, however it was found.
        assert_eq!(
            follow_refusal_key(false, true, false, false, false, true),
            Some("ERR_INVALID_FOLLOW_TARGET")
        );
        // An enemy player fails the assist check, and shares the creature's line.
        assert_eq!(
            follow_refusal_key(true, false, false, false, false, true),
            Some("ERR_INVALID_FOLLOW_TARGET")
        );
        // Our own three, each shadowed by the followee checks above it.
        assert_eq!(
            follow_refusal_key(true, true, true, false, false, true),
            Some("ERR_PLAYER_DEAD")
        );
        assert_eq!(
            follow_refusal_key(true, true, false, true, false, true),
            Some("ERR_GENERIC_STUNNED")
        );
        assert_eq!(
            follow_refusal_key(true, true, false, false, true, true),
            Some("ERR_TOOBUSYTOFOLLOW")
        );
        // Everything wrong at once: the followee's line wins.
        assert_eq!(
            follow_refusal_key(false, false, true, true, true, true),
            Some("ERR_INVALID_FOLLOW_TARGET")
        );
        // Dead and stunned: dead is checked first.
        assert_eq!(
            follow_refusal_key(true, true, true, true, true, true),
            Some("ERR_PLAYER_DEAD")
        );
        // The arm's distance comes last, past every gate above.
        assert_eq!(
            follow_refusal_key(true, true, false, false, false, false),
            Some("ERR_AUTOFOLLOW_TOO_FAR")
        );
        assert_eq!(
            follow_refusal_key(true, true, false, false, true, false),
            Some("ERR_TOOBUSYTOFOLLOW")
        );
    }

    #[test]
    fn exact_only_compares_the_whole_name_but_keeps_the_case_fold() {
        assert!(!name_matches("rag", "Ragnaros", Match::ExactOnly));
        assert!(name_matches("RAGNAROS", "Ragnaros", Match::ExactOnly));
    }
}
