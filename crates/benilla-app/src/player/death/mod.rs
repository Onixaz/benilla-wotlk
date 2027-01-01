//! Death and resurrection: the wire-fed stores, the events into the Lua UI and the intents back
//! to the wire. Dead is health 0 and ghost is `PLAYER_FLAGS` bit 0x10, read off the self
//! descriptor each frame; `PLAYER_ALIVE` fires on release and on a pre-release res,
//! `PLAYER_UNGHOST` on ghost to alive.

use crate::units::creature_anim::move_flags::MoveFlags;
use bevy::prelude::*;

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_ui::script::{DeathAction, ScriptValue, UiScript};

use crate::net::Objects;
use crate::ui_host::script::live::UiEvents;
use crate::windows::action::Spells;
use benilla_session::net::{ClientCommand, NetCommands, ObjectStore, SelfPlayer};

pub(crate) mod net;
pub(crate) use net::resurrect_name_callback;

/// Where our corpse is, the `MSG_CORPSE_QUERY` answer, in raw WoW coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CorpsePoint {
    /// The map to route toward; for a corpse inside an instance, the entrance's.
    pub(crate) display_map: i32,
    /// The corpse, or the dungeon entrance standing in for it, in the world: the answer's point,
    /// carried by its transport when it has one ([`resolve_corpse_position`]).
    pub(crate) position: [f32; 3],
    /// The answer's point as sent, transport-local when `transport` is set.
    pub(crate) local: [f32; 3],
    /// The corpse's real map id, never adjusted.
    pub(crate) corpse_map: u32,
    /// The low guid of the transport the corpse lies on, 0 for none.
    pub(crate) transport: u32,
}

/// The graveyard a release goes to (`SMSG_DEATH_RELEASE_LOC`), in raw WoW coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ReleasePoint {
    pub(crate) map: u32,
    pub(crate) position: [f32; 3],
}

/// A pending resurrection offer (`SMSG_RESURRECT_REQUEST`), the RESURRECT popup's data.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResurrectOffer {
    /// Answered in `CMSG_RESURRECT_RESPONSE`.
    pub(crate) caster: u64,
    /// Empty on the wire for a player caster, resolved through the name cache.
    pub(crate) name: String,
    /// Accepting applies resurrection sickness; picks the popup variant.
    pub(crate) sickness: bool,
    /// The reclaim-delay gate still holds: RESURRECT, not RESURRECT_NO_TIMER.
    pub(crate) has_timer: bool,
    /// An unnamed caster whose name query is still out (`0x6dbc60` answers it).
    pub(crate) awaiting_name: bool,
    /// The caster's name in the player name cache, which `ResurrectGetOfferer` answers
    /// (`0x515950`, by guid, whatever the packet's name); `None` until the cache answers.
    pub(crate) offerer: Option<String>,
}

/// The death state the descriptor does not carry, filled from the wire and cleared at session
/// teardown; the verbs read [`DeathGlobals`] instead.
#[derive(Resource, Default)]
pub(crate) struct DeathNet {
    /// The last `MSG_CORPSE_QUERY` answer; a not-found drops it.
    pub(crate) corpse: Option<CorpsePoint>,
    /// The corpse-range latch (`0xbd0820`): set while in range, so the events fire on its edges.
    pub(crate) in_range: bool,
    /// Our streamed corpse object's guid, which `CMSG_RECLAIM_CORPSE` carries like the 1.12 client.
    pub(crate) corpse_guid: Option<u64>,
    /// Water-walking is granted on our mover; mirrored, not applied: walking on the water surface
    /// is not built.
    #[allow(dead_code)]
    pub(crate) water_walk: bool,
    /// The release graveyard, kept while not a ghost at arrival (`0x6e2e90`): the world map's
    /// `GetDeathReleasePosition` and the minimap's spirit-healer POI (`0x51f690`).
    pub(crate) release: Option<ReleasePoint>,
    /// The corpse's transport in the world, `SMSG_CORPSE_MAP_POSITION_QUERY_RESPONSE`'s position
    /// and facing (`0x512bd0`), read while the transport is not streamed.
    pub(crate) corpse_transport_frame: Option<([f32; 3], f32)>,
    /// When `CMSG_CORPSE_MAP_POSITION_QUERY` may go again, on the real clock: 30 s after a send,
    /// cleared while the transport resolves (`0x51f430`).
    pub(crate) corpse_map_query_at: Option<f64>,
}

/// The UI globals the death handlers write and the death verbs read at call time, written only by
/// handlers and the client actions that run as exclusive commands.
#[derive(Resource, Default)]
pub(crate) struct DeathGlobals {
    /// The release deadline on the real clock (`0xbd0848`).
    release_at: Option<f64>,
    /// The no-timer flag (`0xbd084c`): `GetReleaseTimeRemaining` answers -1.
    no_release_timer: bool,
    /// When the corpse becomes reclaimable, on the real clock (`0xbd0850`).
    pub(crate) reclaim_at: Option<f64>,
    /// The last resurrect offer (`0xc9eab8`-`0xc9eac4`); an answer zeroes its caster alone.
    pub(crate) resurrect: Option<ResurrectOffer>,
    /// The spirit healer asked about (`0xc9eb10`), which `AcceptXPLoss` answers.
    pub(crate) spirit_healer: Option<u64>,
}

impl DeathGlobals {
    /// A UI load zeroes the release deadline, its flag and the reclaim deadline (`0x52a9f6`,
    /// `0x52a9fc`, `0x52aa02`); the resurrect offer and the healer asked about stay.
    pub(crate) fn reset_at_ui_load(&mut self) {
        self.release_at = None;
        self.no_release_timer = false;
        self.reclaim_at = None;
    }

    /// The release timer's derivation (`0x6dc070`): no release window reads 0 at once, the timer
    /// bit arms 360 s unless out of bounds, anything else sets the no-timer flag (`0x513a60`).
    fn update_repop_timer(&mut self, fields: &benilla_protocol::ObjectFields, now: f64) {
        let (at, no_timer) = if fields.player_no_release_window() {
            (Some(now), false)
        } else if fields.player_release_timer_running()
            && fields.player_flags() & PLAYER_FLAGS_OUT_OF_BOUNDS == 0
        {
            (Some(now + RELEASE_WINDOW_SECS), false)
        } else {
            (None, true)
        };
        self.release_at = at;
        self.no_release_timer = no_timer;
    }

    /// `GetReleaseTimeRemaining`'s milliseconds (`0x516210`): `None` under the no-timer flag.
    fn release_left_ms(&self, now: f64) -> Option<u32> {
        (!self.no_release_timer).then(|| left_ms(self.release_at, now))
    }
}

/// Milliseconds from `now` to `at`, 0 when unset or passed.
fn left_ms(at: Option<f64>, now: f64) -> u32 {
    // Whole milliseconds, as 12340 keeps the deadline and subtracts the clock (`0x513a8b`, `0x516298`): the float error never shaves one off.
    at.map_or(0.0, |at| {
        ((at - now) * 1000.0)
            .round()
            .clamp(0.0, f64::from(u32::MAX))
    }) as u32
}

/// Set by our own fresh create, taken at the next `PLAYER_ENTERING_WORLD`: the active player's
/// init enters the world and then refreshes the dead or alive signal (`0x6e818b`), which a UI
/// load's own entry does not (`0x52ae84`).
#[derive(Resource, Default)]
pub(crate) struct ActivePlayerInit(pub(crate) bool);

/// The forced-release window, 360000 ms (`0x6dc0b6`); never on the wire.
const RELEASE_WINDOW_SECS: f64 = 360.0;

/// `ChrRaces.dbc` column 9 (`+0x24`, `ResSicknessSpellID`), read by `GetResSicknessDuration`
/// (`0x611926`).
#[derive(Resource, Default)]
pub(crate) struct RaceResSickness(pub(crate) std::collections::HashMap<u8, u32>);

/// The default resurrection-sickness spell when no player or `ChrRaces.dbc` row exists (`0x6118ea`).
const DEFAULT_RES_SICKNESS_SPELL: u32 = 15007;

/// What the death verbs read at call time, part of the VM's live view: only state no system
/// holding the VM writes, so every holder can lend it.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct DeathView<'w, 's> {
    globals: Option<Res<'w, DeathGlobals>>,
    time: Option<Res<'w, Time<Real>>>,
    me: Query<
        'w,
        's,
        (
            &'static ObjectStore,
            Option<&'static crate::units::unit_auras::UnitAuras>,
        ),
        With<SelfPlayer>,
    >,
    /// Where we stand, which the spirit-healer reach measures from.
    me_at: Query<'w, 's, &'static Transform, (With<SelfPlayer>, With<ObjectStore>)>,
    /// Where each held object stands, which the spirit-healer reach measures to.
    places: Query<'w, 's, (&'static ObjectStore, &'static Transform)>,
    index: Option<Res<'w, benilla_session::net::GuidIndex>>,
    /// Our mover, whose flags `IsFalling` tests.
    player: Option<Res<'w, crate::player::Player>>,
    objects: Option<Objects<'w, 's>>,
    items: Option<Res<'w, crate::items::Items>>,
    spells: Option<Res<'w, Spells>>,
    spell_mods: Option<Res<'w, crate::spell::SpellModifiers>>,
    race_res_sickness: Option<Res<'w, RaceResSickness>>,
    net: Option<Res<'w, NetCommands>>,
    arena: crate::windows::arena::ArenaInstance<'w>,
}

impl DeathView<'_, '_> {
    fn now(&self) -> f64 {
        self.time.as_ref().map_or(0.0, |t| t.elapsed_secs_f64())
    }

    pub(crate) fn release_time_left_ms(&self) -> Option<u32> {
        self.globals
            .as_ref()
            .map_or(Some(0), |g| g.release_left_ms(self.now()))
    }

    pub(crate) fn corpse_recovery_delay_ms(&self) -> u32 {
        left_ms(self.globals.as_ref().and_then(|g| g.reclaim_at), self.now())
    }

    pub(crate) fn resurrect_sickness(&self) -> bool {
        self.offer().is_some_and(|o| o.sickness)
    }

    /// Outside an arena alone (`0x515a00`, the battlefield word `[0xbea570] == 4`).
    pub(crate) fn resurrect_has_timer(&self) -> bool {
        !self.arena.active() && self.offer().is_some_and(|o| o.has_timer)
    }

    /// `ResurrectGetOfferer` (`0x515950`): the offer's caster as the name cache holds it.
    pub(crate) fn resurrect_offerer(&self) -> Option<String> {
        self.offer()?.offerer.clone()
    }

    fn offer(&self) -> Option<&ResurrectOffer> {
        self.globals.as_ref()?.resurrect.as_ref()
    }

    /// `CheckSpiritHealerDist` (`0x6d1fc0`): the healer asked about, held, within its reach of us.
    pub(crate) fn spirit_healer_in_range(&self) -> bool {
        let reach = self
            .globals
            .as_ref()
            .and_then(|g| g.spirit_healer)
            .zip(self.index.as_deref())
            .and_then(|(guid, index)| healer_reach(guid, index, &self.places));
        self.me_at
            .single()
            .is_ok_and(|at| within_spirit_healer_reach(at.translation, reach))
    }

    /// The resurrection-sickness duration in ms (`GetResSicknessDuration`, `0x6118c0`), reading
    /// our race's `ChrRaces.dbc` `+0x24` spell (else 15007), its `SpellDuration.dbc` row at our
    /// level, and `SPELLMOD_DURATION` (op 1); `None` at 999 ms or less.
    pub(crate) fn res_sickness_duration_ms(&self) -> Option<u32> {
        let spells = self.spells.as_deref()?;
        let me = self.me.single().ok().map(|(store, _)| &store.0);
        res_sickness_ms(
            me.and_then(|f| f.unit_race()),
            me.and_then(|f| f.unit_level()).unwrap_or(0),
            self.race_res_sickness.as_deref().map(|r| &r.0),
            spells,
            self.spell_mods.as_deref(),
        )
    }

    /// `HasSoulstone` (`0x51acd0`); the dead gate is first, so the inventory walk runs only while
    /// dead.
    pub(crate) fn self_res_label(&self) -> Option<String> {
        let (store, _) = self.me.single().ok()?;
        resolve_self_res(
            &store.0,
            self.objects.as_ref()?,
            self.items.as_deref()?,
            self.spells.as_deref(),
            self.net.as_deref()?,
        )
        .map(|r| r.label().to_owned())
    }

    /// `IsFalling` (`0x612430`): our mover's flags word.
    pub(crate) fn falling(&self) -> bool {
        self.player
            .as_ref()
            .is_some_and(|p| is_falling(p.move_flags()))
    }

    pub(crate) fn out_of_bounds(&self) -> bool {
        self.me
            .single()
            .is_ok_and(|(s, _)| s.0.player_flags() & PLAYER_FLAGS_OUT_OF_BOUNDS != 0)
    }

    /// `CannotBeResurrected` (`0x802270`): a live aura effect of ours.
    pub(crate) fn cannot_be_resurrected(&self) -> bool {
        let Ok((_, Some(auras))) = self.me.single() else {
            return false;
        };
        prevents_resurrection(auras, |id| {
            self.spells
                .as_deref()
                .and_then(|s| s.catalog.get(id))
                .map(|d| d.effect_apply_aura)
        })
    }
}

/// The active-player refresh (`0x520f70`): `PLAYER_DEAD` at or below 0 health, with a cursor clear
/// (`0x520fab`), else `PLAYER_ALIVE`.
fn active_player_refresh(health: u32) -> (&'static str, bool) {
    if health == 0 {
        ("PLAYER_DEAD", true)
    } else {
        ("PLAYER_ALIVE", false)
    }
}

/// The corpse-range dialog radius, 40 yd inclusive: 12340 compares d² ≤ 1600.0 against the
/// corpse-query position (`0x51f663`). The server's reclaim gate, `CORPSE_RECLAIM_RADIUS` 39
/// (`Corpse.h:40`), sits 1 yd inside it.
const CORPSE_RANGE_SQ: f32 = 40.0 * 40.0;

/// The spirit-healer reach past the healer's combat reach (`0x6d1fc0`, `0x6db010`).
const SPIRIT_HEALER_REACH: f32 = 4.0;

/// `PLAYER_FLAGS_IS_OUT_OF_BOUNDS`, the bit `IsOutOfBounds` tests (`0x6123eb`).
const PLAYER_FLAGS_OUT_OF_BOUNDS: u32 = 0x4000;

/// `SPELL_AURA_PREVENT_RESURRECTION`, the aura-effect bit `CannotBeResurrected` tests
/// (`0x802292`: byte `+0xf47` bit 2 is effect 314).
const AURA_PREVENT_RESURRECTION: u32 = 314;

/// `IsFalling`'s test (`0x61245b`): falling and not rooted.
fn is_falling(move_flags: MoveFlags) -> bool {
    use crate::units::creature_anim::move_flags::{FALLING, ROOT};
    move_flags.intersects(FALLING) && !move_flags.intersects(ROOT)
}

/// Whether a live effect of the unit's auras is [`AURA_PREVENT_RESURRECTION`]: each aura's effect
/// bits name which of its spell's three effects are applied.
fn prevents_resurrection(
    auras: &crate::units::unit_auras::UnitAuras,
    effects: impl Fn(u32) -> Option<[u32; 3]>,
) -> bool {
    auras.iter().any(|a| {
        effects(a.spell_id).is_some_and(|types| {
            (0..3).any(|i| a.flags & (1 << i) != 0 && types[i] == AURA_PREVENT_RESURRECTION)
        })
    })
}

/// The self-resurrect check (`0x727860`) before `CMSG_SELF_RES`: with a live
/// [`AURA_PREVENT_RESURRECTION`] effect, a self-res spell without `AttributesEx7 & 0x8000000` is
/// refused with the custom line named by the first such aura's effect misc value; its walk reads
/// all three effects, not the live bits.
fn self_res_refusal(
    auras: &crate::units::unit_auras::UnitAuras,
    self_res_spell: u32,
    spell: impl Fn(u32) -> Option<(u32, [u32; 3], [i32; 3])>,
) -> Option<i32> {
    if !prevents_resurrection(auras, |id| spell(id).map(|(_, types, _)| types)) {
        return None;
    }
    if spell(self_res_spell).is_some_and(|(ex7, ..)| ex7 & 0x800_0000 != 0) {
        return None;
    }
    auras.iter().find_map(|a| {
        let (_, types, misc) = spell(a.spell_id)?;
        (0..3)
            .find(|&i| types[i] == AURA_PREVENT_RESURRECTION)
            .map(|i| misc[i])
    })
}

/// The state the death handlers write, lent from each handler's parameters.
pub(crate) struct DeathCx<'a> {
    pub(crate) globals: &'a mut DeathGlobals,
    pub(crate) death_net: &'a mut DeathNet,
    pub(crate) ui: &'a mut UiEvents,
    pub(crate) net: &'a NetCommands,
    /// Real-clock seconds.
    pub(crate) now: f64,
    /// The active battlefield is an arena (`[0xbea570] == 4`).
    pub(crate) arena: bool,
    /// Our passenger record is seated (`[unit+0xf60]`, state 3), the death anim's gate.
    pub(crate) seated: bool,
}

/// The death anim's gate (`0x729277`-`0x729299`): a unit seated in a vehicle runs it, and with it
/// the `UNIT_DIED` log and our dead-or-alive refresh, only under `UNIT_FIELD_FLAGS_2 & 0x20000`.
pub(crate) fn runs_death_anim(seated: bool, flags2: u32) -> bool {
    !seated || flags2 & 0x2_0000 != 0
}

/// Our own descriptor's death fields, as their mirror handlers take them once the whole update has
/// applied (`0x4d5550`), in field order: health (`0x73f330`), the dynamic dead bit (`0x740570`)
/// and the player flags' ghost (`0x6df710`), resting (`0x6e1100`) and taxi benchmark (`0x6e11e0`) arms. `edges` are `(index, old, new)`.
pub(crate) fn own_fields_changed(
    guid: u64,
    edges: &[(u16, u32, u32)],
    fields: &benilla_protocol::ObjectFields,
    cx: &mut DeathCx,
) {
    use benilla_protocol::field::{
        FIELD_PLAYER_FLAGS, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_HEALTH,
    };
    for &(index, old, new) in edges {
        match index {
            // Health crossing zero: the death or, from zero, the life (`0x73f330`), each after the
            // mover sync on the active mover (`0x73f3f3`, `0x73f42b`).
            FIELD_UNIT_HEALTH => {
                if (old as i32) > 0 && (new as i32) < 1 {
                    let dead_flag = fields.unit_dynamic_flags() & UNIT_DYNFLAG_DEAD != 0;
                    cx.ui
                        .world(|world| crate::player::mover_sync::sync_at_site(world, true));
                    on_death(guid, fields, dead_flag, cx);
                } else if (old as i32) < 1 && (new as i32) > 0 {
                    cx.ui
                        .world(|world| crate::player::mover_sync::sync_at_site(world, true));
                    // The questgivers' sweep first (`0x73d5ab`).
                    cx.ui.world(crate::units::quest_markers::sweep);
                    // `0x73d5bc`, for our own unit alone.
                    cx.ui.fire("PLAYER_ALIVE", Vec::new());
                }
            }
            // The dead bit set is a death; cleared, a life that fires nothing (`0x740570`).
            FIELD_UNIT_DYNAMIC_FLAGS if (old ^ new) & UNIT_DYNFLAG_DEAD != 0 => {
                if new & UNIT_DYNFLAG_DEAD != 0 {
                    on_death(guid, fields, true, cx);
                }
            }
            // The player-flags watcher's own arms (`0x6e0fd0`, past `0x6e10dc`): the ghost bit's
            // (`0x6e10fb`), the resting bit's tutorials then `PLAYER_UPDATE_RESTING` (`0x6e1100`,
            // `0x6e112d`), the PvP preference's error and chat line (`0x6e1135`), `PLAYTIME_CHANGED`
            // (`0x6e11d8`), then the taxi benchmark bit's event on either edge (`0x6e11e0`-`0x6e1207`),
            // `ENABLE_` when it is now set.
            FIELD_PLAYER_FLAGS => {
                let moved = old ^ new;
                if moved & PLAYER_FLAGS_GHOST != 0 {
                    update_ghost_status(fields.player_is_ghost(), cx);
                }
                crate::windows::tutorial::player_flags_watch(old, new, cx.ui);
                if moved & PLAYER_FLAGS_RESTING != 0 {
                    cx.ui.fire("PLAYER_UPDATE_RESTING", Vec::new());
                }
                if moved & PLAYER_FLAGS_PVP_DESIRED != 0 {
                    let (error, verbose) = if new & PLAYER_FLAGS_PVP_DESIRED != 0 {
                        ("ERR_PVP_TOGGLE_ON", "PVP_TOGGLE_ON_VERBOSE")
                    } else {
                        ("ERR_PVP_TOGGLE_OFF", "PVP_TOGGLE_OFF_VERBOSE")
                    };
                    crate::windows::action::signals::SignalSink::line(
                        cx.ui,
                        benilla_ui::frames::action::errors::UiError::key(error),
                    );
                    cx.ui.system_line(verbose, Vec::new());
                }
                if moved & PLAYER_FLAGS_PLAY_TIME != 0 {
                    cx.ui.fire("PLAYTIME_CHANGED", Vec::new());
                }
                if moved & PLAYER_FLAGS_TAXI_BENCHMARK != 0 {
                    let event = if new & PLAYER_FLAGS_TAXI_BENCHMARK != 0 {
                        "ENABLE_TAXI_BENCHMARK"
                    } else {
                        "DISABLE_TAXI_BENCHMARK"
                    };
                    cx.ui.fire(event, Vec::new());
                }
                // The XP-gain bit's events (`0x6e121c`), then the low-level raid bit's (`0x6e124a`).
                if moved & PLAYER_FLAGS_NO_XP_GAIN != 0 {
                    let event = if new & PLAYER_FLAGS_NO_XP_GAIN != 0 {
                        "DISABLE_XP_GAIN"
                    } else {
                        "ENABLE_XP_GAIN"
                    };
                    cx.ui.fire(event, Vec::new());
                }
                if moved & PLAYER_FLAGS_LOW_LEVEL_RAID != 0 {
                    let event = if new & PLAYER_FLAGS_LOW_LEVEL_RAID != 0 {
                        "ENABLE_LOW_LEVEL_RAID"
                    } else {
                        "DISABLE_LOW_LEVEL_RAID"
                    };
                    cx.ui.fire(event, Vec::new());
                }
            }
            _ => {}
        }
    }
}

/// `UNIT_DYNFLAG_DEAD`.
const UNIT_DYNFLAG_DEAD: u32 = 0x20;
/// `PLAYER_FLAGS_GHOST`.
const PLAYER_FLAGS_GHOST: u32 = 0x10;
/// `PLAYER_FLAGS_RESTING`, in a rest area.
const PLAYER_FLAGS_RESTING: u32 = 0x20;
/// The PvP preference bit the toggle sets.
const PLAYER_FLAGS_PVP_DESIRED: u32 = 0x200;
/// The partial and no play-time bits, one arm (`0x6e11c9`).
const PLAYER_FLAGS_PLAY_TIME: u32 = 0x3000;
/// The low-level raid bit.
const PLAYER_FLAGS_LOW_LEVEL_RAID: u32 = 0x1_0000;
/// The XP-gain-off bit `IsXPUserDisabled` reads.
const PLAYER_FLAGS_NO_XP_GAIN: u32 = 0x0200_0000;
/// `PLAYER_FLAGS` 0x20000, the taxi benchmark mode `CMSG_SET_TAXI_BENCHMARK_MODE` asks for.
const PLAYER_FLAGS_TAXI_BENCHMARK: u32 = 0x2_0000;

/// `UNIT_FLAG_TAXI_FLIGHT` (`0x6dc198`-`0x6dc1a3`): death while on a flight path requests release.
const UNIT_FLAG_TAXI_FLIGHT: u32 = 0x0010_0000;

/// Our death (`0x729220`): the player's half (`0x6dc0f0`) derives the release timer, clears the
/// target (`0x6dc16e`), interact target (`0x6dc17a`), loot (`0x6dc185`), and player spells
/// (`0x6dc18d`), and requests release when on a taxi (`0x6dc198`-`0x6dc1a9`) unless the dead bit
/// is set; then the death anim refreshes the dead or alive signal (`0x7561e0`).
fn on_death(guid: u64, fields: &benilla_protocol::ObjectFields, dead_flag: bool, cx: &mut DeathCx) {
    // The player half first (`0x72923a` -> `0x6dc0f0`).
    if !dead_flag {
        cx.globals.update_repop_timer(fields, cx.now);
        let on_taxi = fields.unit_flags() & UNIT_FLAG_TAXI_FLIGHT != 0;
        cx.ui.world(move |world| {
            // Clear target (`0x6dc16e` -> `0x524bf0(0, 0)`).
            crate::target::clear_target_in_world(world);
            // The interact target's clear (`0x6dc17a` -> `0x518d50`): the window holding it closes.
            crate::windows::session::clear_held_interact_target(world);
            // Close open loot (`0x6dc185` -> `0x523640(1, 0, 0)`).
            crate::windows::loot::leave_world(world);
            // Cancel player spells (`0x6dc18d` -> `0x809ac0`).
            if world.contains_resource::<crate::spell::PendingCast>()
                && world.contains_resource::<crate::spell::ActiveChannel>()
            {
                crate::net::handlers::step(
                    world,
                    crate::windows::transfer::cancel_player_spells,
                    (),
                );
            }
            // Death while on a flight path (`0x6dc198`-`0x6dc1a9`): automatic=false release (`0x6d2950(0)`).
            if on_taxi {
                repop_request(world, false);
            }
        });
    }
    // Then the swing-sent target and our swing-sent and stop flags clear (`0x729241`-`0x729253`).
    cx.ui.world(|world| {
        if let Some(mut swing) = world.get_resource_mut::<crate::units::creature_anim::SwingFlags>()
        {
            *swing = crate::units::creature_anim::SwingFlags::default();
        }
        let mine = world
            .query_filtered::<Entity, With<benilla_session::net::SelfPlayer>>()
            .iter(world)
            .next();
        if let Some(e) = mine {
            // The one guid holds both writers: the server's attack start and our swing sent.
            world.entity_mut(e).remove::<(
                crate::units::creature_anim::Engaged,
                crate::units::creature_anim::AttackSent,
            )>();
        }
    });
    // The death anim (`0x72929d`), skipped seated without its flag (`0x729299` -> `0x7292a2`).
    if !runs_death_anim(cx.seated, fields.unit_flags2()) {
        return;
    }
    // The death anim first (`0x7561ed`), then its refresh (`0x756238`).
    cx.ui.world(move |world| death_anim(world, guid));
    refresh_active_player(fields.unit_health().unwrap_or(0), cx.ui);
}

/// The death anim's run on `guid` (`0x7561e0`), which its seat holds back whole (`0x729299`): the log
/// (`0x7561ed`), then the cry (`0x756220`) and the body loop's stop (`0x756227`). A player with
/// `PLAYER_FLAGS & 0x4000` does not cry (`0x756218`).
pub(crate) fn death_anim(world: &mut World, guid: u64) {
    crate::spell::combat_log::unit_dead(world, guid);
    death_cry(world, guid);
}

/// The death anim's sounds: the cry (`0x756220`) and the body loop's stop (`0x756227`).
fn death_cry(world: &mut World, guid: u64) {
    let unit = world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied());
    let Some((entity, store)) = unit.and_then(|e| Some((e, world.get::<ObjectStore>(e)?))) else {
        return;
    };
    let player = store.0.object_type() == Some(benilla_protocol::messages::ObjectType::Player);
    let cries = !(player && store.0.player_flags() & 0x4000 != 0);
    if let Some(mut sounds) = world.get_resource_mut::<Messages<crate::sound::DeathSound>>() {
        sounds.write(crate::sound::DeathSound { entity, cries });
    }
}

/// A unit destroyed by its death (`0x4d7682`) ran the death anim: its fading model plays this
/// death, picked from its movement at the destroy (`0x73af80`), ahead of the disable that drops it.
#[derive(Component, Debug, PartialEq, Eq)]
pub(crate) struct DestroyedDying(pub(crate) u16);

/// The death of a unit its destroy kills (`0x4d7682` -> `0x729220`), ahead of its disable
/// (`0x4d76be`): the party line (`0x72923a`), its attack target cleared (`0x729241`), `anim` its
/// death anim (`0x72929d`), then what no seat holds back: its effect list cleared as a death's
/// (`0x729362`), and its greeting and emote voices stopped (`0x72937c`, `0x729399`). The interact
/// target's clear (`0x7293bf`) is the bank handler's.
pub(crate) fn destroyed_dying(world: &mut World, guid: u64, anim: bool) {
    party_member_died(world, guid);
    let unit = world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied());
    let Some(entity) = unit.filter(|&e| world.get_entity(e).is_ok()) else {
        return;
    };
    world
        .entity_mut(entity)
        .remove::<crate::units::creature_anim::Engaged>();
    if anim {
        crate::spell::combat_log::unit_dead(world, guid);
        // The play sits between the log and the cry (`0x7561f9`).
        let play = crate::units::creature_anim::death_play_of(world, entity);
        world.entity_mut(entity).insert(DestroyedDying(play));
        death_cry(world, guid);
    }
    if world.contains_resource::<Messages<crate::units::creature_anim::UnitEffectClear>>() {
        world.write_message(crate::units::creature_anim::UnitEffectClear {
            entity,
            mode: crate::units::creature_anim::EffectListClear::Death,
        });
    }
    crate::sound::stop_voices(world, entity, true);
}

/// A dead passenger's seat state goes to 5 or 0 (`0x748cf2`): the death anim runs for a unit at no
/// health, its log, cry and loop stop first (`0x7561ed`), then our own refresh (`0x756238`).
pub(crate) fn seat_left_dead(world: &mut World, guid: u64) {
    let dead = world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|i| i.0.get(&guid))
        .and_then(|&e| world.get::<ObjectStore>(e))
        .is_some_and(|s| s.0.unit_is_dead());
    if !dead {
        return;
    }
    death_anim(world, guid);
    let own = world
        .get_resource::<benilla_session::net::SelfGuid>()
        .is_some_and(|me| me.0 == Some(guid));
    if let Some(mut ui) = world.get_resource_mut::<UiEvents>().filter(|_| own) {
        refresh_active_player(0, &mut ui);
    }
}

/// Another player's death, the player half (`0x6dc0f0`): one in our party slots (`0x6dc13a`, not
/// the raid's) whose dead bit is clear, as the whole update left it (`0x6dc0f9`-`0x6dc10b`), shows
/// `ERR_PLAYER_DIED_S` with its name (`0x6dc146`-`0x6dc154`).
pub(crate) fn party_member_died(world: &mut World, guid: u64) {
    let in_party = world
        .get_resource::<crate::windows::party::GroupState>()
        .is_some_and(|g| g.party_slots().any(|m| m.guid == guid));
    let dead_flag = world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|i| i.0.get(&guid))
        .and_then(|&e| world.get::<ObjectStore>(e))
        .is_none_or(|s| s.0.unit_dynamic_flags() & UNIT_DYNFLAG_DEAD != 0);
    if !in_party || dead_flag {
        return;
    }
    let name = crate::windows::loot::live_unit_name(world, guid);
    crate::windows::action::show_line_in_world(
        world,
        "death",
        benilla_ui::frames::action::errors::UiError::s("ERR_PLAYER_DIED_S", name),
    );
}

/// The active-player refresh (`0x520f70`): `PLAYER_DEAD` with a cursor clear at or below 0
/// health (`0x520fa2`), else `PLAYER_ALIVE` (`0x520fb9`).
pub(crate) fn refresh_active_player(health: u32, ui: &mut UiEvents) {
    let (event, clear_cursor) = active_player_refresh(health);
    ui.fire(event, Vec::new());
    if clear_cursor {
        ui.clear_cursor();
    }
}

/// The ghost bit's watcher (`0x6df710`): entering it triggers the Death tutorial (`0x6df72a`);
/// leaving it drops the release point and fires `PLAYER_UNGHOST` (`0x6df75c`); either way the
/// corpse location updates, then the questgivers are swept twice, by the watcher itself
/// (`0x6df76e`) and by its reaction update (`0x71f94b`).
fn update_ghost_status(ghost: bool, cx: &mut DeathCx) {
    if ghost {
        crate::windows::tutorial::queue_trigger(cx.ui, crate::windows::tutorial::id::DEATH);
    } else {
        cx.death_net.release = None;
        cx.ui.fire("PLAYER_UNGHOST", Vec::new());
    }
    update_corpse_location(ghost, cx);
    cx.ui.world(crate::units::quest_markers::sweep);
    cx.ui.world(crate::units::quest_markers::sweep);
}

/// `0x524a30`: drop the corpse point and the range latch, firing `CORPSE_OUT_OF_RANGE` on the
/// latch outside an arena (`0x524a72`), and ask where the corpse is while a ghost outside one.
pub(crate) fn update_corpse_location(ghost: bool, cx: &mut DeathCx) {
    cx.death_net.corpse = None;
    if std::mem::take(&mut cx.death_net.in_range) && !cx.arena {
        cx.ui.fire("CORPSE_OUT_OF_RANGE", Vec::new());
    }
    if ghost && !cx.arena {
        // The ask goes out at its step (`0x524ae1`), behind the event's listeners (`0x524a72`).
        let net = NetCommands(cx.net.0.clone());
        cx.ui.world(move |_| {
            let _ = net.0.send(ClientCommand::CorpseQuery);
        });
    }
}

/// The world-enter cascade's death part, after `PLAYER_ENTERING_WORLD` (`0x528010`): the corpse
/// location, the release point, the entry's tutorials, the threat warning's signals and, dead, the
/// automatic release request (`0x6d2950` with 1);
/// then our own create's init refreshes the dead or alive signal (`0x6e818b`).
pub(crate) fn enter_world_cascade(
    mut init: ResMut<ActivePlayerInit>,
    self_q: Query<&ObjectStore, With<SelfPlayer>>,
    mut globals: ResMut<DeathGlobals>,
    mut death_net: ResMut<DeathNet>,
    mut ui: ResMut<UiEvents>,
    net: Res<NetCommands>,
    arena: crate::windows::arena::ArenaInstance,
    time: Res<Time<Real>>,
    instance: crate::windows::instance::InstanceLive,
) {
    let created = std::mem::take(&mut init.0);
    let Ok(store) = self_q.single() else {
        return;
    };
    let mut cx = DeathCx {
        globals: &mut globals,
        death_net: &mut death_net,
        ui: &mut ui,
        net: &net,
        now: time.elapsed_secs_f64(),
        arena: arena.active(),
        seated: false,
    };
    update_corpse_location(store.0.player_is_ghost(), &mut cx);
    cx.death_net.release = None;
    // The entry's four tutorials (`0x52837d`-`0x528393`), ahead of the battleground event and the release request.
    crate::windows::tutorial::queue_world_enter(cx.ui);
    // The threat warning's signals (`0x5283a2` -> `0x519df0`), behind the tutorials and ahead of the battleground event.
    crate::windows::threat::fire_warning_events(cx.ui);
    // The UI's map a battleground or an arena (`InstanceType` 3 or 4): `PLAYER_ENTERING_BATTLEGROUND` (`0x5283cf`-`0x528408`), queued behind the corpse step's events (`0x528362`).
    if instance
        .current_map_record()
        .is_some_and(|r| matches!(r.instance_type, 3 | 4))
    {
        cx.ui.fire("PLAYER_ENTERING_BATTLEGROUND", Vec::new());
    }
    // The health read (`0x528410`) and the release request (`0x52841f` -> `0x6d2950`) at their step, behind the events' listeners and anything they send.
    cx.ui.world(release_at_entry);
    let health = store.0.unit_health().unwrap_or(0);
    if created {
        refresh_active_player(health, cx.ui);
    }
}

/// The world entry's release step (`0x528410`-`0x52841f`): dead (health 0), our player goes
/// through the release request with the automatic flag (`0x6d2950` with 1).
fn release_at_entry(world: &mut World) {
    let mut q = world.query_filtered::<&ObjectStore, With<SelfPlayer>>();
    let dead_health = q
        .single(world)
        .ok()
        .is_some_and(|s| s.0.unit_health().unwrap_or(0) == 0);
    if !dead_health {
        return;
    }
    repop_request(world, true);
}

/// `0x6d2950(automatic)`: if dead or a ghost (`0x6d2961`), check self-res refusal (`0x727860`) and
/// either show its custom line (`0x72797e`) or send `CMSG_REPOP_REQUEST` (`0x6d299b`).
fn repop_request(world: &mut World, automatic: bool) {
    let mut q = world
        .query_filtered::<(&ObjectStore, Option<&crate::units::unit_auras::UnitAuras>), With<SelfPlayer>>(
        );
    let refused = {
        let world: &World = world;
        let Ok((store, auras)) = q.single(world) else {
            return;
        };
        if !store.0.is_dead_or_ghost() {
            return;
        }
        let spells = world.get_resource::<Spells>();
        auras.and_then(|a| {
            self_res_refusal(a, store.0.player_self_res_spell().unwrap_or(0), |id| {
                let d = spells?.catalog.get(id)?;
                Some((d.attributes_ex7, d.effect_apply_aura, d.effect_misc_value))
            })
        })
    };
    match refused {
        Some(id) => crate::windows::action::show_custom_fail_in_world(world, "release", id),
        None => {
            if let Some(net) = world.get_resource::<NetCommands>() {
                let _ = net.0.send(ClientCommand::RepopRequest { automatic });
            }
        }
    }
}

/// The world entry's death part, its events fired with the `World` lent.
pub(crate) fn world_entry_part(world: &mut World) {
    if let Err(e) = world.run_system_cached(enter_world_cascade) {
        warn!("death: the world-enter cascade did not run: {e}");
    }
    crate::ui_host::script::live::fire_handler_events(world);
}

/// Talking to a spirit healer (`0x6db010`), a ghost alone: a healer within its combat reach
/// plus 4 yd is stored and asked about with `CONFIRM_XP_LOSS` (`0x6db103`); `npc` 0 answers the
/// stored one with `CMSG_SPIRIT_HEALER_ACTIVATE` instead.
pub(crate) fn talk_to_spirit_healer(
    npc: u64,
    me: Option<(&ObjectStore, &Transform)>,
    healer_of: impl Fn(u64) -> Option<(f32, Vec3)>,
    globals: &mut DeathGlobals,
    ui: &mut UiEvents,
    net: &NetCommands,
) {
    let Some((store, at)) = me.filter(|(s, _)| s.0.player_is_ghost()) else {
        return;
    };
    let guid = if npc == 0 {
        globals.spirit_healer.unwrap_or(0)
    } else {
        npc
    };
    if !within_spirit_healer_reach(at.translation, healer_of(guid)) {
        return;
    }
    if npc == 0 {
        let _ = net
            .0
            .send(ClientCommand::SpiritHealerActivate { npc: guid });
        return;
    }
    globals.spirit_healer = Some(npc);
    // The XP the res costs: `PLAYER_NEXT_LEVEL_XP` x 0.05, truncated; no stock FrameXML reads it.
    let xp_cost = store
        .0
        .player_next_level_xp()
        .map_or(0, |next| (f64::from(next) * 0.05) as i64);
    ui.fire("CONFIRM_XP_LOSS", vec![ScriptValue::Int(xp_cost)]);
}

/// `0x6d1fc0`'s test: the held healer's combat reach (`0x6d2023`) plus 4 yd, squared, inclusive.
pub(crate) fn within_spirit_healer_reach(me: Vec3, healer: Option<(f32, Vec3)>) -> bool {
    healer.is_some_and(|(radius, at)| {
        let reach = radius + SPIRIT_HEALER_REACH;
        at.distance_squared(me) <= reach * reach
    })
}

/// `0x6d1d30`: answer the held offer's caster with `CMSG_RESURRECT_RESPONSE`, then zero the caster
/// (`0x6d1da6`), so a second answer sends nothing (`0x6d1d41`); the sickness and timer bytes stay.
pub(crate) fn answer_resurrect(world: &mut World, accept: bool) {
    let Some(caster) = world
        .get_resource_mut::<DeathGlobals>()
        .and_then(|mut g| g.resurrect.as_mut().map(|o| std::mem::take(&mut o.caster)))
        .filter(|&caster| caster != 0)
    else {
        return;
    };
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net
            .0
            .send(ClientCommand::ResurrectResponse { caster, accept });
    }
}

/// The spirit-healer talk as a command, for a click: run with the `World` and its event fired.
pub(crate) fn queue_spirit_healer_talk(commands: &mut Commands, npc: u64) {
    commands.queue(move |world: &mut World| {
        if let Err(e) = world.run_system_cached_with(spirit_healer_talk_system, npc) {
            warn!("death: the spirit healer talk did not run: {e}");
        }
        crate::ui_host::script::live::fire_handler_events(world);
    });
}

/// [`talk_to_spirit_healer`] over the `World`.
pub(crate) fn spirit_healer_talk_system(
    In(npc): In<u64>,
    self_q: Query<(&ObjectStore, &Transform), With<SelfPlayer>>,
    index: Res<benilla_session::net::GuidIndex>,
    units: Query<(&ObjectStore, &Transform)>,
    mut globals: ResMut<DeathGlobals>,
    mut ui: ResMut<UiEvents>,
    net: Res<NetCommands>,
) {
    talk_to_spirit_healer(
        npc,
        self_q.single().ok(),
        |guid| healer_reach(guid, &index, &units),
        &mut globals,
        &mut ui,
        &net,
    );
}

/// A held unit's `UNIT_FIELD_COMBATREACH` and place.
pub(crate) fn healer_reach(
    guid: u64,
    index: &benilla_session::net::GuidIndex,
    units: &Query<(&ObjectStore, &Transform)>,
) -> Option<(f32, Vec3)> {
    let (store, t) = units.get(*index.0.get(&guid)?).ok()?;
    store
        .0
        .is_unit()
        .then(|| (store.0.unit_combat_reach(), t.translation))
}

/// The corpse distance each world-frame update (`0x4fa040` -> `0x51f5c0`): the POIs' names read
/// from the VM when a point moved, then the test, whose latch's event (`0x512c40`) fires at it
/// with the `World` lent.
fn update_corpse_distance(world: &mut World) {
    let stale = world.run_system_cached(poi_stale).unwrap_or(false);
    let names = if stale {
        crate::ui_host::script::safe_world::lend(world, |script| PoiNames {
            release: global_text(script, "SPIRIT_HEALER_RELEASE_RED"),
            corpse: global_text(script, "CORPSE_RED"),
        })
    } else {
        None
    };
    if let Ok(Some(event)) = world.run_system_cached_with(corpse_distance_step, names) {
        crate::ui_host::script::safe_world::raise(world, event, Vec::new());
    }
}

/// The two static POIs' names, `GlobalStrings.lua`'s.
struct PoiNames {
    release: String,
    corpse: String,
}

/// The corpse point the release or corpse POI was built from moved.
fn poi_stale(
    death_net: Res<DeathNet>,
    corpse_poi: Res<CorpsePoi>,
    release_poi: Res<ReleasePoi>,
) -> bool {
    release_poi.from != death_net.release
        || corpse_poi.from != death_net.corpse.filter(|cp| cp.display_map >= 0)
}

/// [`update_corpse_distance`]'s test: the corpse POI, the 40 yd range test against the corpse
/// point (`0x51f663`, inclusive), and the release POI as its point changes (`0x51f690`); the
/// range latch's event when it flips outside an arena.
fn corpse_distance_step(
    In(names): In<Option<PoiNames>>,
    mut death_net: ResMut<DeathNet>,
    self_q: Query<&Transform, With<SelfPlayer>>,
    arena: crate::windows::arena::ArenaInstance,
    mut corpse_poi: ResMut<CorpsePoi>,
    mut release_poi: ResMut<ReleasePoi>,
) -> Option<&'static str> {
    let corpse = death_net.corpse.filter(|cp| cp.display_map >= 0);
    if let Some(names) = names {
        if release_poi.from != death_net.release {
            release_poi.from = death_net.release;
            release_poi.poi = death_net
                .release
                .map(|r| static_poi(names.release, r.map, r.position));
        }
        if corpse_poi.from != corpse {
            corpse_poi.from = corpse;
            corpse_poi.poi =
                corpse.map(|cp| static_poi(names.corpse, cp.display_map as u32, cp.position));
        }
    }
    let in_range = corpse.is_some_and(|cp| {
        self_q.single().is_ok_and(|t| {
            wow_to_bevy(cp.position).distance_squared(t.translation) <= CORPSE_RANGE_SQ
        })
    });
    if in_range == death_net.in_range {
        return None;
    }
    death_net.in_range = in_range;
    (!arena.active()).then(|| match corpse {
        Some(cp) if in_range => corpse_range_event(cp),
        _ => "CORPSE_OUT_OF_RANGE",
    })
}

/// The in-range event: `CORPSE_IN_INSTANCE` when the display map is not the corpse's
/// (`0x512c40`), at a dungeon's entrance.
pub(crate) fn corpse_range_event(cp: CorpsePoint) -> &'static str {
    if u32::try_from(cp.display_map) == Ok(cp.corpse_map) {
        "CORPSE_IN_RANGE"
    } else {
        "CORPSE_IN_INSTANCE"
    }
}
/// A corpse answer's transport guid: the low word under the MO_TRANSPORT high word, its sign bit
/// spread as `0x523db0` spreads it.
pub(crate) fn corpse_transport_guid(transport: u32) -> u64 {
    let high = ((transport as i32) >> 31) as u32 | 0x1FC0_0000;
    (u64::from(high) << 32) | u64::from(transport)
}

/// `0x51f430`: a corpse on a transport rides it. A streamed transport carries the local point by
/// its own pose; else `CMSG_CORPSE_MAP_POSITION_QUERY` asks for the transport's place, at most
/// every 30 s, and the last answer's position and facing carry the point.
fn resolve_corpse_position(
    mut death_net: ResMut<DeathNet>,
    index: Res<benilla_session::net::GuidIndex>,
    transforms: Query<&Transform>,
    net: Res<NetCommands>,
    time: Res<Time<Real>>,
) {
    let Some(cp) = death_net.corpse.filter(|cp| cp.transport != 0) else {
        return;
    };
    let pose = index
        .0
        .get(&corpse_transport_guid(cp.transport))
        .and_then(|&e| transforms.get(e).ok());
    let world = if let Some(t) = pose {
        if death_net.corpse_map_query_at.is_some() {
            death_net.corpse_map_query_at = None;
        }
        bevy_to_wow(t.translation + t.rotation * wow_to_bevy(cp.local))
    } else {
        let now = time.elapsed_secs_f64();
        if death_net.corpse_map_query_at.is_none_or(|at| now >= at) {
            let _ = net.0.send(ClientCommand::CorpseMapPositionQuery {
                transport: cp.transport,
            });
            death_net.corpse_map_query_at = Some(now + 30.0);
        }
        transport_frame_point(cp.local, death_net.corpse_transport_frame)
    };
    if cp.position != world {
        if let Some(cp) = death_net.corpse.as_mut() {
            cp.position = world;
        }
    }
}

/// A transport-local point through the transport's world position and facing, `0x512bd0`'s
/// matrix: a turn about Z, then the move. No answer yet is the identity.
fn transport_frame_point(local: [f32; 3], frame: Option<([f32; 3], f32)>) -> [f32; 3] {
    let ([ox, oy, oz], facing) = frame.unwrap_or(([0.0; 3], 0.0));
    let (s, c) = facing.sin_cos();
    let [x, y, z] = local;
    [x * c - y * s + ox, x * s + y * c + oy, z + oz]
}

/// The release graveyard's minimap POI (`0x7f4a00`): `POIIcons` cell 8 at importance -1 with the
/// in-range icon bit, named by `SPIRIT_HEALER_RELEASE_RED`. `0x51f690` places it only for the
/// current map; here it is kept for the release map and drawn on it.
#[derive(Resource, Default)]
pub(crate) struct ReleasePoi {
    from: Option<ReleasePoint>,
    poi: Option<benilla_formats::AreaPoi>,
}

impl ReleasePoi {
    /// The POI if it lies on `map_id`.
    pub(crate) fn on_map(&self, map_id: u32) -> Option<&benilla_formats::AreaPoi> {
        self.poi.as_ref().filter(|p| p.continent_id == map_id)
    }
}

/// The corpse's minimap POI (`0x7f4990`): `POIIcons` cell 8 at importance -1 with the in-range
/// icon bit, named by `CORPSE_RED`; the one slot exempt from the 694.444-yd cut (`0x7f46b1`).
#[derive(Resource, Default)]
pub(crate) struct CorpsePoi {
    from: Option<CorpsePoint>,
    poi: Option<benilla_formats::AreaPoi>,
}

impl CorpsePoi {
    /// The POI if it lies on `map_id`.
    pub(crate) fn on_map(&self, map_id: u32) -> Option<&benilla_formats::AreaPoi> {
        self.poi.as_ref().filter(|p| p.continent_id == map_id)
    }
}

/// A global string from the stock UI, empty when it is missing.
fn global_text(script: &UiScript, key: &str) -> String {
    script
        .lua()
        .globals()
        .get::<String>(key)
        .unwrap_or_default()
}

/// The corpse and spirit-healer static POI slots' shared shape (`0x7f4990`, `0x7f4a00`): icon 8,
/// importance -1, flags 2, on `map` at `pos`.
fn static_poi(name: String, map: u32, pos: [f32; 3]) -> benilla_formats::AreaPoi {
    benilla_formats::AreaPoi {
        importance: u32::MAX, // -1, ahead of every landmark band
        icon: 8,
        icons: [8; 9],
        faction_id: 0,
        pos: [pos[0], pos[1], 0.0],
        continent_id: map,
        flags: 0x2,
        area_id: 0,
        name,
        description: String::new(),
        world_state_id: 0,
        map_link: 0,
    }
}

/// `SPELL_EFFECT_SELF_RESURRECT`, the `Spell.dbc` effect the item leg scans for.
const SPELL_EFFECT_SELF_RESURRECT: u32 = 94;

/// What `UseSoulstone()` would spend now; resolved app-side, where the spell catalog and item cache
/// live.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SelfRes {
    /// `PLAYER_SELF_RES_SPELL` is non-zero: send `CMSG_SELF_RES` and the server casts it.
    Spell { spell: u32, label: String },
    /// The field is zero but a carried item's on-use spell self-resurrects: use the item, named
    /// for the item.
    Item {
        bag_index: u8,
        slot: u8,
        guid: u64,
        entry: u32,
        label: String,
    },
}

impl SelfRes {
    /// What `HasSoulstone()` returns.
    fn label(&self) -> &str {
        match self {
            Self::Spell { label, .. } | Self::Item { label, .. } => label,
        }
    }
}

/// `HasSoulstone()`'s answer (`0x51acd0`): nil while `UNIT_FIELD_HEALTH` is positive (a released
/// ghost has health 1), else what [`self_res_to_spend`] finds.
fn resolve_self_res(
    store: &benilla_protocol::ObjectFields,
    objects: &Objects,
    items: &crate::items::Items,
    spells: Option<&Spells>,
    commands: &NetCommands,
) -> Option<SelfRes> {
    if !store.unit_is_dead() {
        return None;
    }
    self_res_to_spend(store, objects, items, spells, commands)
}

/// `UseSoulstone()`'s routing (`0x51add0`), which tests no health:
///
/// 1. The field: non-zero is the spell leg (`0x51ae07`), named from `Spell.dbc`, `"UNKNOWN"` when
///    unresolved.
/// 2. On a zero field, the carried inventory at the walker's default mask (`0x47`) for an item
///    whose on-use spell carries [`SPELL_EFFECT_SELF_RESURRECT`] (`0x51ae47` -> `0x6d6640`, each
///    item tested by `0x6d6560`).
///
/// An item template still in flight reads as no self-res until it lands.
fn self_res_to_spend(
    store: &benilla_protocol::ObjectFields,
    objects: &Objects,
    items: &crate::items::Items,
    spells: Option<&Spells>,
    commands: &NetCommands,
) -> Option<SelfRes> {
    if let Some(spell) = store.player_self_res_spell() {
        let label = spells
            .and_then(|s| s.catalog.get(spell))
            .map_or_else(|| "UNKNOWN".to_owned(), |d| d.name.clone());
        return Some(SelfRes::Spell { spell, label });
    }
    let slots = crate::windows::items::collect_inventory(
        store,
        objects,
        benilla_ui::frames::items::InventoryScope::DEFAULT,
    );
    slots.into_iter().find_map(|(bag_index, slot, guid)| {
        let entry = objects.object(guid)?.object_entry()?;
        let t = items.template(entry, guid, commands)?;
        let self_res = t.spells.iter().any(|sp| {
            sp.trigger == 0
                && spells.is_some_and(|c| {
                    c.catalog
                        .get(sp.spell_id)
                        .is_some_and(|d| d.effects.contains(&SPELL_EFFECT_SELF_RESURRECT))
                })
        });
        self_res.then(|| SelfRes::Item {
            bag_index,
            slot,
            guid,
            entry,
            label: t.name.clone(),
        })
    })
}

/// Compute `GetResSicknessDuration`'s duration in milliseconds (`0x6118c0`):
/// - `ChrRaces.dbc` `+0x24` for `race`, else `15007` (`0x6118ea`, `0x611926`);
/// - `SpellDuration.dbc`: `base + per_level * level`, clamped to `max` (`0x611986`-`0x611990`);
/// - `SPELLMOD_DURATION` (op 1, `0x6119a0`);
/// - `None` when `<= 999` ms (`0x6119ab`).
fn res_sickness_ms(
    race: Option<u8>,
    level: u32,
    race_spells: Option<&std::collections::HashMap<u8, u32>>,
    spells: &Spells,
    mods: Option<&crate::spell::SpellModifiers>,
) -> Option<u32> {
    let spell_id = race
        .and_then(|r| race_spells?.get(&r).copied())
        .unwrap_or(DEFAULT_RES_SICKNESS_SPELL);
    let display = spells.catalog.get(spell_id)?;
    let row = spells.durations.get(display.duration_index)?;
    let mut ms = row
        .base_ms
        .wrapping_add(row.per_level_ms.wrapping_mul(level as i32));
    if ms >= row.max_ms {
        ms = row.max_ms;
    }
    if let Some(mods) = mods {
        ms = mods.apply(display, crate::spell::OP_DURATION, ms);
    }
    (ms > 999).then_some(ms as u32)
}

/// Drive the FFXDeath screen pass off `PLAYER_FLAGS_GHOST`, instant both ways; in the reference the
/// flag's watcher also drives the death light and ambience.
fn drive_death_look(
    self_q: Query<&ObjectStore, With<SelfPlayer>>,
    mut ffx: ResMut<benilla_world::ffx_glow::FfxDeathFade>,
) {
    let ghost = ghost_probe()
        .unwrap_or_else(|| self_q.single().is_ok_and(|store| store.0.player_is_ghost()));
    let target = if ghost { 1.0 } else { 0.0 };
    if ffx.0 != target {
        ffx.0 = target;
    }
}

/// `WOW_GHOST_PROBE=1|0`: pin the ghost-world look on or off without dying: the screen pass,
/// the death light (`LightParams` slot 4) and the DeathClouds sky. The death events still follow
/// the wire.
pub(crate) fn ghost_probe() -> Option<bool> {
    static PROBE: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    *PROBE.get_or_init(|| match std::env::var("WOW_GHOST_PROBE").ok()?.trim() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    })
}

/// One death verb inside its call, each press its own step whose raises fire before the verb returns.
pub(crate) fn run_verb(world: &mut World, action: DeathAction) {
    match action {
        // `AcceptResurrect` (`0x51aac0`) and `DeclineResurrect` (`0x51aaf0`), both through `0x6d1d30`.
        DeathAction::AcceptResurrect => answer_resurrect(world, true),
        DeathAction::DeclineResurrect => answer_resurrect(world, false),
        // `RetrieveCorpse` (`0x51b800`) declines a held offer first (`0x51b82b` -> `0x6d1d30`), then sends the reclaim whatever was held (`0x51b873`).
        DeathAction::RetrieveCorpse => {
            answer_resurrect(world, false);
            // Else 0: the server resolves the corpse through the player and never reads the guid.
            let corpse = world
                .get_resource::<DeathNet>()
                .and_then(|d| d.corpse_guid)
                .unwrap_or(0);
            if let Some(net) = world.get_resource::<NetCommands>() {
                let _ = net.0.send(ClientCommand::ReclaimCorpse { corpse });
            }
        }
        // The stored healer, re-checked for reach (`0x51b6a0` -> `0x6db010` with 0); it raises nothing.
        DeathAction::AcceptXpLoss => {
            if let Err(e) = world.run_system_cached_with(spirit_healer_talk_system, 0) {
                warn!("death: the spirit healer talk did not run: {e}");
            }
        }
        DeathAction::Repop => {
            let refused = world.run_system_cached(release_press).ok().flatten();
            if let Some(id) = refused {
                crate::windows::action::show_custom_fail_in_world(world, "release", id);
            }
        }
        DeathAction::UseSoulstone => {
            // The item leg cancels our casts ahead of its use (`0x51ae52` -> `0x809ac0`), each end fired at its step.
            if world.run_system_cached(soulstone_is_item).unwrap_or(false) {
                crate::ui_host::script_calls::press_step(
                    world,
                    crate::windows::transfer::cancel_player_spells,
                    (),
                );
            }
            let refused =
                crate::ui_host::script_calls::press_step(world, soulstone_press, ()).flatten();
            if let Some(id) = refused {
                crate::windows::action::show_custom_fail_in_world(world, "soulstone", id);
            }
        }
    }
}

/// `RepopMe` (`0x51aa90` -> `0x6d2950`): nothing unless dead or a ghost (`0x6d2961`); the self-res check's refusal answers its custom line's id (`0x6d2969` -> `0x727860`, shown at `0x72797e`) and nothing goes out; else `CMSG_REPOP_REQUEST`.
fn release_press(
    net: Res<NetCommands>,
    self_q: Query<(&ObjectStore, Option<&crate::units::unit_auras::UnitAuras>), With<SelfPlayer>>,
    ladder: crate::spell::CastLadder,
) -> Option<i32> {
    let (store, auras) = self_q.single().ok()?;
    if !store.0.is_dead_or_ghost() {
        return None;
    }
    let spell = store.0.player_self_res_spell().unwrap_or(0);
    let refusal = auras.and_then(|auras| {
        self_res_refusal(auras, spell, |id| {
            let d = ladder.spells.as_deref()?.catalog.get(id)?;
            Some((d.attributes_ex7, d.effect_apply_aura, d.effect_misc_value))
        })
    });
    if refusal.is_none() {
        let _ = net.0.send(ClientCommand::RepopRequest { automatic: false });
    }
    refusal
}

/// Whether `UseSoulstone` would use a carried item now (`0x51ae47`).
fn soulstone_is_item(
    targeting: crate::spell::cast_target::CastTargeting,
    ladder: crate::spell::CastLadder,
) -> bool {
    targeting.self_store.single().is_ok_and(|store| {
        matches!(
            self_res_to_spend(
                &store.0,
                &ladder.objects,
                &ladder.items,
                ladder.spells.as_deref(),
                &ladder.commands,
            ),
            Some(SelfRes::Item { .. })
        )
    })
}

/// `UseSoulstone` (`0x51add0`), resolved at the call; nothing is cleared here, the server zeroes `PLAYER_SELF_RES_SPELL`. Answers the self-res check's refusal, its custom line's id (`0x51ae07` -> `0x727860`).
#[allow(clippy::too_many_arguments)]
fn soulstone_press(
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    net: Res<NetCommands>,
    targeting: crate::spell::cast_target::CastTargeting,
    mut ladder: crate::spell::CastLadder,
    self_auras: Query<&crate::units::unit_auras::UnitAuras, With<SelfPlayer>>,
    // The soulstone's item leg is an item use, so it carries the bind gate.
    mut gate: crate::windows::bind_confirm::BindGate,
) -> Option<i32> {
    let mut refused = None;
    let store = targeting.self_store.single().ok().map(|s| s.0.clone());
    match store.as_ref().and_then(|store| {
        self_res_to_spend(
            store,
            &ladder.objects,
            &ladder.items,
            ladder.spells.as_deref(),
            &ladder.commands,
        )
    }) {
        Some(SelfRes::Spell { spell, .. }) => {
            let refusal = self_auras.single().ok().and_then(|auras| {
                self_res_refusal(auras, spell, |id| {
                    let d = ladder.spells.as_deref()?.catalog.get(id)?;
                    Some((d.attributes_ex7, d.effect_apply_aura, d.effect_misc_value))
                })
            });
            match refusal {
                // The check's custom line (`0x51ae07`), shown by the caller; nothing goes out.
                Some(id) => refused = Some(id),
                // `CMSG_SELF_RES` (`0x51ae30`).
                None => {
                    let _ = net.0.send(ClientCommand::SelfRes);
                }
            }
        }
        // An ordinary item use, like every bag click (`0x51ae6d`).
        Some(SelfRes::Item {
            bag_index,
            slot,
            guid,
            entry,
            ..
        }) => {
            let t = ladder
                .items
                .template(entry, guid, &ladder.commands)
                .cloned();
            let it = benilla_ui::frames::items::ItemUse {
                guid: Some(guid),
                start_quest: t.as_ref().map_or(0, |t| t.start_quest),
                bag_index,
                slot,
                entry,
                use_spell: t.as_ref().and_then(|t| t.use_spell).map(|u| u.spell_id),
                on_object: None,
                is_charter: false,
            };
            crate::windows::items::send_item_use(
                it,
                &targeting.context(),
                &mut ladder,
                &mut ui,
                &mut gate,
                false,
            );
        }
        // Nothing to spend: the reference returns silently.
        None => {}
    }
    // The press's cast-bar edges, fired at its step (`0x80b556`).
    ladder.press.defer(&mut ui);
    refused
}

/// The corpse distance (`0x51f5c0`) and its raise, in the world frame's layer update.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CorpseDistanceSet;

/// The death stores, the feed into the UI and the root and water-walk messages.
pub(crate) struct DeathPlugin;

impl Plugin for DeathPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        app.init_resource::<DeathNet>()
            .init_resource::<DeathGlobals>()
            .init_resource::<ActivePlayerInit>()
            .init_resource::<ReleasePoi>()
            .init_resource::<CorpsePoi>()
            .add_systems(
                PostUpdate,
                // The ghost's screen effect, a parameter of the render's screen pass (`0x4f8f3d` ->
                // `0x4f8770`).
                drive_death_look.in_set(crate::game_loop::RenderStep::World),
            )
            // The world frame's update, after the interact target (`0x4fa34a`): the corpse
            // distance (`0x4fa34f` -> `0x51f5c0`) places the corpse first (`0x51f606` ->
            // `0x51f430`), on the deck pose this frame's movement idle set.
            .add_systems(
                crate::game_loop::WorldFrameWork,
                (
                    resolve_corpse_position,
                    update_corpse_distance.run_if(crate::ui_host::script::ingame_ui_up),
                )
                    .chain()
                    .in_set(CorpseDistanceSet)
                    .after(crate::windows::session::update_interact_target),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::field::{
        FIELD_PLAYER_FLAGS, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH,
    };
    use benilla_protocol::messages::ObjectFields;

    struct Rig {
        globals: DeathGlobals,
        death_net: DeathNet,
        ui: UiEvents,
        net: NetCommands,
        rx: crossbeam_channel::Receiver<ClientCommand>,
        arena: bool,
        seated: bool,
    }

    impl Rig {
        fn new() -> Self {
            let (tx, rx) = crossbeam_channel::unbounded();
            Self {
                globals: DeathGlobals::default(),
                death_net: DeathNet::default(),
                ui: UiEvents::default(),
                net: NetCommands(tx),
                rx,
                arena: false,
                seated: false,
            }
        }

        /// Our descriptor now `pairs`, the edges `(index, old, new)`.
        fn changed(&mut self, pairs: &[(u16, u32)], edges: &[(u16, u32, u32)]) -> Vec<&str> {
            let fields = ObjectFields::from_pairs(pairs);
            let mut cx = DeathCx {
                globals: &mut self.globals,
                death_net: &mut self.death_net,
                ui: &mut self.ui,
                net: &self.net,
                now: 10.0,
                arena: self.arena,
                seated: self.seated,
            };
            own_fields_changed(0x10, edges, &fields, &mut cx);
            let names = self.ui.names();
            self.ui = UiEvents::default();
            names
        }

        fn sent(&self) -> Vec<ClientCommand> {
            self.rx.try_iter().collect()
        }
    }

    /// The release timer's three arms (`0x6dc070`): no window reads 0 at once, the timer bit arms
    /// 360 s unless out of bounds, anything else sets the no-timer flag; a UI load zeroes both,
    /// and the reclaim deadline with them.
    #[test]
    fn a_deadline_read_in_its_own_frame_answers_its_whole_delay() {
        // `R + 30 - R` lands a hair under 30 for many clock readings; the answer is still 30 s.
        for i in 0..2_000 {
            let now = 0.137 + f64::from(i) * 1.618_033;
            assert_eq!(left_ms(Some(now + 30.0), now), 30_000, "at {now}");
            assert_eq!(left_ms(Some(now + 30.0), now) / 1000, 30);
        }
        assert_eq!(left_ms(Some(1.0), 2.0), 0, "a past deadline reads 0");
        assert_eq!(left_ms(None, 2.0), 0);
    }

    #[test]
    fn the_release_timer_derives_from_the_window_bits_and_the_bounds_flag() {
        // `PLAYER_FIELD_BYTES` and `PLAYER_FLAGS`.
        let player = |bytes: u32, flags: u32| {
            ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_PLAYER_FIELD_BYTES, bytes),
                (benilla_protocol::field::FIELD_PLAYER_FLAGS, flags),
            ])
        };
        let mut g = DeathGlobals::default();
        assert_eq!(g.release_left_ms(5.0), Some(0), "a fresh UI reads 0");
        g.update_repop_timer(&player(0x10 | 0x08, 0), 5.0);
        assert_eq!(g.release_left_ms(5.0), Some(0));
        g.update_repop_timer(&player(0x08, 0), 5.0);
        assert_eq!(g.release_left_ms(65.0), Some(300_000));
        g.update_repop_timer(&player(0x08, PLAYER_FLAGS_OUT_OF_BOUNDS), 5.0);
        assert_eq!(g.release_left_ms(5.0), None);
        g.update_repop_timer(&player(0, 0), 5.0);
        assert_eq!(g.release_left_ms(5.0), None, "the no-timer flag");
        g.reclaim_at = Some(35.0);
        g.reset_at_ui_load();
        assert_eq!(g.release_left_ms(5.0), Some(0), "a UI load zeroes both");
        assert_eq!(g.reclaim_at, None, "and the reclaim deadline");
        assert_eq!(active_player_refresh(0), ("PLAYER_DEAD", true));
        assert_eq!(active_player_refresh(1), ("PLAYER_ALIVE", false));
    }

    /// The taxi benchmark bit fires on either edge in the flags watcher (`0x6e11e0`-`0x6e1207`):
    /// `ENABLE_` when it is now set, `DISABLE_` when cleared; another bit moving fires neither.
    #[test]
    fn the_taxi_benchmark_bit_fires_its_event_on_either_edge() {
        use benilla_protocol::field::FIELD_PLAYER_FLAGS;
        let mut rig = Rig::new();
        let on = [(FIELD_PLAYER_FLAGS, 0x2_0000)];
        assert_eq!(
            rig.changed(&on, &[(FIELD_PLAYER_FLAGS, 0, 0x2_0000)]),
            ["ENABLE_TAXI_BENCHMARK"]
        );
        assert_eq!(
            rig.changed(
                &[(FIELD_PLAYER_FLAGS, 0)],
                &[(FIELD_PLAYER_FLAGS, 0x2_0000, 0)]
            ),
            ["DISABLE_TAXI_BENCHMARK"]
        );
        // Bit `0x40` has no arm past the local gate (`0x6e10dc`-`0x6e127b`); `0x200` is the PvP
        // preference's (`0x6e1135`).
        assert!(rig
            .changed(&on, &[(FIELD_PLAYER_FLAGS, 0x2_0000, 0x2_0040)])
            .is_empty());
    }

    /// Health crossing zero is the death (`0x73f330` -> `0x729220`): the timer first, then
    /// `PLAYER_DEAD` with the cursor clear (`0x520fa2`); the release's health 1 is the life
    /// (`0x73d5bc`); the ghost bit set triggers the Death tutorial and asks where the corpse is,
    /// and cleared fires `PLAYER_UNGHOST` (`0x6df710`).
    #[test]
    fn our_death_fields_fire_from_their_watchers_in_field_order() {
        let mut rig = Rig::new();
        let dead = [(FIELD_UNIT_MAXHEALTH, 100), (FIELD_UNIT_HEALTH, 0)];
        assert_eq!(
            rig.changed(&dead, &[(FIELD_UNIT_HEALTH, 100, 0)]),
            [
                "<world>",
                "<world>",
                "<world>",
                "<world>",
                "PLAYER_DEAD",
                "<clear cursor>"
            ],
            "the mover sync (`0x73f3f3`), the player half's interact clear (`0x72923a` -> `0x6dc17a`, the bank's leg), then the swing-sent clear (`0x729241`), then the death anim's log (`0x7561ed`) ahead of its signal (`0x756238`)"
        );
        assert_eq!(
            rig.globals.release_left_ms(10.0),
            None,
            "derived: no timer bit"
        );

        // The release: health and the ghost bit in one update, health's watcher first.
        rig.death_net.release = Some(ReleasePoint {
            map: 0,
            position: [0.0; 3],
        });
        let ghost = [
            (FIELD_UNIT_MAXHEALTH, 100),
            (FIELD_UNIT_HEALTH, 1),
            (FIELD_PLAYER_FLAGS, 0x10),
        ];
        assert_eq!(
            rig.changed(
                &ghost,
                &[(FIELD_UNIT_HEALTH, 0, 1), (FIELD_PLAYER_FLAGS, 0, 0x10)]
            ),
            [
                "<world>",
                "<world>",
                "PLAYER_ALIVE",
                "<world>",
                "<world>",
                "<world>",
                "<world>"
            ],
            "the mover sync ahead of the life (`0x73f42b`), the questgivers' sweep (`0x73d5ab`), the ghost bit's Death tutorial in its watcher's turn (`0x6df72a`), the corpse ask a step behind the events (`0x524ae1`), then the watcher's two sweeps (`0x6df76e`, `0x71f94b`)"
        );
        assert!(rig.sent().is_empty(), "nothing goes out ahead of its step");
        assert!(
            rig.death_net.release.is_some(),
            "a ghost keeps the release point"
        );

        // The reclaim: the ghost bit drops, health stays above zero.
        let alive = [(FIELD_UNIT_MAXHEALTH, 100), (FIELD_UNIT_HEALTH, 50)];
        assert_eq!(
            rig.changed(
                &alive,
                &[(FIELD_UNIT_HEALTH, 1, 50), (FIELD_PLAYER_FLAGS, 0x10, 0)]
            ),
            ["PLAYER_UNGHOST", "<world>", "<world>"],
            "then the two sweeps (`0x6df76e`, `0x71f94b`)"
        );
        assert!(rig.death_net.release.is_none());
        assert!(rig.sent().is_empty(), "no ask while alive");
    }

    /// The dynamic dead bit is a death that leaves the release timer alone (`0x6dc0f0`), and its
    /// clear fires nothing (`0x740570`); a health still above zero answers `PLAYER_ALIVE`.
    #[test]
    fn the_dynamic_dead_bit_is_a_death_without_the_timer() {
        let mut rig = Rig::new();
        let flagged = [
            (FIELD_UNIT_MAXHEALTH, 100),
            (FIELD_UNIT_HEALTH, 0),
            (FIELD_UNIT_DYNAMIC_FLAGS, 0x20),
        ];
        assert_eq!(
            rig.changed(&flagged, &[(FIELD_UNIT_DYNAMIC_FLAGS, 0, 0x20)]),
            ["<world>", "<world>", "PLAYER_DEAD", "<clear cursor>"],
            "the death anim's log (`0x7561ed`) ahead of its signal (`0x756238`)"
        );
        assert_eq!(rig.globals.release_left_ms(10.0), Some(0), "never derived");
        assert!(rig
            .changed(&flagged, &[(FIELD_UNIT_DYNAMIC_FLAGS, 0x20, 0)])
            .is_empty());
        let feigning = [(FIELD_UNIT_MAXHEALTH, 100), (FIELD_UNIT_HEALTH, 40)];
        assert_eq!(
            rig.changed(&feigning, &[(FIELD_UNIT_DYNAMIC_FLAGS, 0, 0x20)]),
            ["<world>", "<world>", "PLAYER_ALIVE"],
            "a feigned death logs its `UNIT_DIED` too (`0x740570` -> `0x729220` -> `0x7561ed`)"
        );
    }

    /// Seated in a vehicle, the death anim, its `UNIT_DIED` log and its `PLAYER_DEAD` run only
    /// under `UNIT_FIELD_FLAGS_2 & 0x20000` (`0x729277`-`0x729299`); the player half still runs.
    #[test]
    fn a_seated_death_runs_its_anim_only_under_the_flag() {
        let mut rig = Rig::new();
        rig.seated = true;
        let dead = [(FIELD_UNIT_MAXHEALTH, 100), (FIELD_UNIT_HEALTH, 0)];
        assert_eq!(
            rig.changed(&dead, &[(FIELD_UNIT_HEALTH, 100, 0)]),
            ["<world>", "<world>", "<world>"],
            "the mover sync (`0x73f3f3`), the player half's interact clear (`0x6dc17a`), then the swing-sent clear (`0x729241`); the anim is skipped (`0x7292a2`)"
        );
        let flagged = [
            (FIELD_UNIT_MAXHEALTH, 100),
            (FIELD_UNIT_HEALTH, 0),
            (benilla_protocol::field::FIELD_UNIT_FLAGS_2, 0x2_0000),
        ];
        assert_eq!(
            rig.changed(&flagged, &[(FIELD_UNIT_HEALTH, 100, 0)]),
            [
                "<world>",
                "<world>",
                "<world>",
                "<world>",
                "PLAYER_DEAD",
                "<clear cursor>"
            ],
            "the mover sync, then the flag runs the anim: its log (`0x7561ed`), then its signal (`0x756238`)"
        );
        assert!(!runs_death_anim(true, 0x1_0000));
        assert!(runs_death_anim(false, 0));
    }

    /// `0x524a30`: the range latch's drop fires `CORPSE_OUT_OF_RANGE` and the ghost asks, both
    /// outside an arena only.
    #[test]
    fn the_corpse_update_unlatches_and_asks_outside_an_arena() {
        let mut rig = Rig::new();
        rig.death_net.in_range = true;
        let ghost = [
            (FIELD_UNIT_MAXHEALTH, 100),
            (FIELD_UNIT_HEALTH, 1),
            (FIELD_PLAYER_FLAGS, 0x10),
        ];
        // The Death tutorial first (`0x6df72a`), then the corpse update (`0x6df764`).
        assert_eq!(
            rig.changed(&ghost, &[(FIELD_PLAYER_FLAGS, 0, 0x10)]),
            [
                "<world>",
                "CORPSE_OUT_OF_RANGE",
                "<world>",
                "<world>",
                "<world>"
            ],
            "the tutorial, the event, the ask's step (`0x6df72a`, `0x524a72`, `0x524ae1`), then the two sweeps (`0x6df76e`, `0x71f94b`)"
        );
        assert!(!rig.death_net.in_range);
        assert!(rig.sent().is_empty(), "the ask waits for its step");
        rig.arena = true;
        rig.death_net.in_range = true;
        assert_eq!(
            rig.changed(&ghost, &[(FIELD_PLAYER_FLAGS, 0, 0x10)]),
            ["<world>", "<world>", "<world>"]
        );
        assert!(!rig.death_net.in_range, "the latch drops silently");
        assert!(rig.sent().is_empty(), "no ask inside an arena");
    }

    /// `0x6d1fc0`: the healer's combat reach plus 4 yd, inclusive; an unheld healer is out.
    #[test]
    fn the_spirit_healer_reach_is_its_combat_reach_plus_four_yards() {
        let at = |x: f32| Some((1.5, Vec3::new(x, 0.0, 0.0)));
        assert!(within_spirit_healer_reach(Vec3::ZERO, at(5.5)));
        assert!(!within_spirit_healer_reach(Vec3::ZERO, at(5.6)));
        assert!(!within_spirit_healer_reach(Vec3::ZERO, None));
    }

    /// `0x6d1d30`: an answer goes out once for the offer's caster, then zeroes it; a second answer
    /// sends nothing, and the sickness and timer bytes stay.
    #[test]
    fn a_resurrect_answer_goes_out_once_and_keeps_the_offer_bytes() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut w = World::new();
        w.insert_resource(NetCommands(tx));
        w.insert_resource(DeathGlobals {
            resurrect: Some(ResurrectOffer {
                caster: 0x77,
                name: "Priest".into(),
                sickness: true,
                has_timer: true,
                awaiting_name: false,
                offerer: None,
            }),
            ..Default::default()
        });
        answer_resurrect(&mut w, true);
        answer_resurrect(&mut w, false);
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(matches!(
            sent.as_slice(),
            [ClientCommand::ResurrectResponse {
                caster: 0x77,
                accept: true
            }]
        ));
        let offer = w.resource::<DeathGlobals>().resurrect.clone().unwrap();
        assert_eq!(offer.caster, 0);
        assert!(offer.sickness && offer.has_timer);
    }

    /// `0x512c40`: the instance event when the display map is not the corpse's.
    #[test]
    fn the_in_range_event_names_an_instance_entrance() {
        let cp = |display_map: i32, corpse_map: u32| CorpsePoint {
            display_map,
            position: [0.0; 3],
            local: [0.0; 3],
            corpse_map,
            transport: 0,
        };
        assert_eq!(corpse_range_event(cp(0, 0)), "CORPSE_IN_RANGE");
        assert_eq!(corpse_range_event(cp(0, 36)), "CORPSE_IN_INSTANCE");
    }

    /// `GetResSicknessDuration` (`0x6118c0`) reads the race's `ChrRaces.dbc` `+0x24` spell and its
    /// `SpellDuration.dbc` row at our level, nil at 999 ms or less.
    #[test]
    fn res_sickness_duration_reads_chr_races_and_spell_duration() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let race_spells =
            benilla_formats::load_race_res_sickness_spells(&mut chain).expect("ChrRaces.dbc");
        assert_eq!(race_spells.get(&1), Some(&15007));
        let Some(spells) = crate::windows::action::real_spells() else {
            return;
        };

        // Spell 15007 uses SpellDuration row 427: base -600_000, per_level 60_000, max 600_000.
        assert_eq!(
            res_sickness_ms(Some(1), 1, Some(&race_spells), &spells, None),
            None
        );
        assert_eq!(
            res_sickness_ms(Some(1), 10, Some(&race_spells), &spells, None),
            None
        );
        assert_eq!(
            res_sickness_ms(Some(1), 11, Some(&race_spells), &spells, None),
            Some(60_000)
        );
        assert_eq!(
            res_sickness_ms(Some(1), 20, Some(&race_spells), &spells, None),
            Some(600_000)
        );
        assert_eq!(
            res_sickness_ms(Some(1), 80, Some(&race_spells), &spells, None),
            Some(600_000)
        );
        // No player or no race row defaults to spell 15007 (`0x6118ea`).
        assert_eq!(
            res_sickness_ms(None, 80, Some(&race_spells), &spells, None),
            Some(600_000)
        );
        // A race row naming another spell (e.g. Arcane Intellect 1459, 30 min) uses that spell.
        let mut custom = race_spells.clone();
        custom.insert(1, 1459);
        assert_eq!(
            res_sickness_ms(Some(1), 10, Some(&custom), &spells, None),
            Some(1_800_000)
        );
    }
}

#[cfg(test)]
mod corpse_tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    const BOAT: u32 = 0x10;

    fn corpse_on(transport: u32, local: [f32; 3]) -> CorpsePoint {
        CorpsePoint {
            display_map: 0,
            position: local,
            local,
            corpse_map: 0,
            transport,
        }
    }

    fn app(cp: CorpsePoint) -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.insert_resource(NetCommands(tx))
            .insert_resource(DeathNet {
                corpse: Some(cp),
                ..default()
            })
            .init_resource::<benilla_session::net::GuidIndex>()
            .init_resource::<Time<Real>>();
        (app, rx)
    }

    fn resolved(app: &App) -> [f32; 3] {
        app.world().resource::<DeathNet>().corpse.unwrap().position
    }

    /// `0x523db0` puts the low word under the MO_TRANSPORT high word.
    #[test]
    fn the_transport_guid_is_the_mo_transport_high_word() {
        assert_eq!(corpse_transport_guid(0x10), 0x1FC0_0000_0000_0010);
        assert_eq!(corpse_transport_guid(0x8000_0001), 0xFFFF_FFFF_8000_0001);
    }

    /// `0x512bd0`'s matrix turns the local point about Z by the facing, then moves it.
    #[test]
    fn the_answer_frame_turns_then_moves_the_local_point() {
        assert_eq!(
            transport_frame_point([1.0, 2.0, 3.0], None),
            [1.0, 2.0, 3.0]
        );
        let p = transport_frame_point(
            [1.0, 0.0, 2.0],
            Some(([100.0, 200.0, 10.0], std::f32::consts::FRAC_PI_2)),
        );
        assert!((p[0] - 100.0).abs() < 1e-4 && (p[1] - 201.0).abs() < 1e-4);
        assert_eq!(p[2], 12.0);
    }

    /// An unstreamed transport is asked for once per 30 s, and the answer carries the point.
    #[test]
    fn an_unstreamed_transport_is_asked_for_and_its_answer_carries_the_corpse() {
        let (mut app, rx) = app(corpse_on(BOAT, [1.0, 0.0, 0.0]));
        app.world_mut()
            .run_system_once(resolve_corpse_position)
            .unwrap();
        app.world_mut()
            .run_system_once(resolve_corpse_position)
            .unwrap();
        let asks: Vec<_> = rx.try_iter().collect();
        assert!(
            matches!(
                asks.as_slice(),
                [ClientCommand::CorpseMapPositionQuery { transport: BOAT }]
            ),
            "one ask in the throttle window: {asks:?}"
        );
        app.world_mut()
            .resource_mut::<DeathNet>()
            .corpse_transport_frame = Some(([50.0, 60.0, 5.0], 0.0));
        app.world_mut()
            .run_system_once(resolve_corpse_position)
            .unwrap();
        assert_eq!(resolved(&app), [51.0, 60.0, 5.0]);
    }

    /// A streamed transport carries the local point by its own pose, and asks nothing.
    #[test]
    fn a_streamed_transport_carries_the_corpse_by_its_pose() {
        let (mut app, rx) = app(corpse_on(BOAT, [1.0, 2.0, 3.0]));
        let boat = app
            .world_mut()
            .spawn(Transform::from_translation(wow_to_bevy([
                100.0, 200.0, 10.0,
            ])))
            .id();
        app.world_mut()
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(corpse_transport_guid(BOAT), boat);
        app.world_mut()
            .run_system_once(resolve_corpse_position)
            .unwrap();
        let p = resolved(&app);
        assert!((p[0] - 101.0).abs() < 1e-3 && (p[1] - 202.0).abs() < 1e-3);
        assert!((p[2] - 13.0).abs() < 1e-3);
        assert!(rx.try_iter().next().is_none());
    }
}

#[cfg(test)]
mod self_res_tests {
    use std::collections::HashMap;

    use benilla_formats::{SpellCatalog, SpellDisplay};
    use benilla_protocol::messages::{ItemInfo, ItemSpellEntry};
    use benilla_protocol::ObjectFields;

    use super::{resolve_self_res, self_res_to_spend, SelfRes, SPELL_EFFECT_SELF_RESURRECT};
    use crate::items::Items;
    use crate::windows::action::Spells;
    use benilla_session::net::{ClientCommand, NetCommands};

    /// Reincarnation's effect spell, what the server writes into the field.
    const REINCARNATION: u32 = 21169;
    /// `PLAYER_SELF_RES_SPELL`.
    const F_SELF_RES: u16 = benilla_protocol::field::FIELD_PLAYER_SELF_RES_SPELL;
    /// `UNIT_FIELD_HEALTH` and `UNIT_FIELD_MAXHEALTH`: `unit_is_dead()` also needs a non-zero max.
    const F_HEALTH: u16 = benilla_protocol::field::FIELD_UNIT_HEALTH;
    const F_MAXHEALTH: u16 = benilla_protocol::field::FIELD_UNIT_MAXHEALTH;
    /// `PLAYER_FIELD_PACK_SLOT_1`: the backpack's 16 slots, two dwords per guid.
    const F_PACK_1: u16 = benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1;

    fn commands() -> (NetCommands, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        (NetCommands(tx), rx)
    }

    fn catalog(pairs: impl IntoIterator<Item = (u32, SpellDisplay)>) -> Spells {
        Spells {
            catalog: SpellCatalog::from_displays(pairs.into_iter().collect::<HashMap<_, _>>()),
            ..Spells::empty_for_tests()
        }
    }

    fn named(name: &str, effects: [u32; 3]) -> SpellDisplay {
        SpellDisplay {
            name: name.to_string(),
            effects,
            ..Default::default()
        }
    }

    /// Nil while health is positive, including a released ghost's 1 (`BuildPlayerRepop`).
    #[test]
    fn the_dead_gate_precedes_the_field() {
        let (net, _rx) = commands();
        let items = Items::default();
        // Nothing streamed: the spell leg answers before the inventory walk.
        let mut objs = crate::windows::items::TestObjects::new();
        let objects = objs.get();
        let spells = catalog([(REINCARNATION, named("Reincarnation", [94, 0, 0]))]);

        let alive = ObjectFields::from_pairs(&[
            (F_MAXHEALTH, 4000),
            (F_HEALTH, 4000),
            (F_SELF_RES, REINCARNATION),
        ]);
        assert_eq!(
            resolve_self_res(&alive, &objects, &items, Some(&spells), &net),
            None,
            "alive with a self-res owed: nil"
        );
        // `UseSoulstone` tests no health (`0x51add0`): the field alone routes it (`0x51ae07`).
        assert_eq!(
            self_res_to_spend(&alive, &objects, &items, Some(&spells), &net),
            Some(SelfRes::Spell {
                spell: REINCARNATION,
                label: "Reincarnation".into(),
            })
        );

        let ghost = ObjectFields::from_pairs(&[
            (F_MAXHEALTH, 4000),
            (F_HEALTH, 1),
            (F_SELF_RES, REINCARNATION),
        ]);
        assert_eq!(
            resolve_self_res(&ghost, &objects, &items, Some(&spells), &net),
            None,
            "a released ghost still holds the field, and still answers nil"
        );

        let dead = ObjectFields::from_pairs(&[
            (F_MAXHEALTH, 4000),
            (F_HEALTH, 0),
            (F_SELF_RES, REINCARNATION),
        ]);
        assert_eq!(
            resolve_self_res(&dead, &objects, &items, Some(&spells), &net),
            Some(SelfRes::Spell {
                spell: REINCARNATION,
                label: "Reincarnation".into(),
            })
        );
    }

    /// The reference pushes the literal.
    #[test]
    fn an_unresolvable_spell_id_reads_unknown_not_nil() {
        let (net, _rx) = commands();
        let items = Items::default();
        let mut objs = crate::windows::items::TestObjects::new();
        let objects = objs.get();
        let dead =
            ObjectFields::from_pairs(&[(F_MAXHEALTH, 4000), (F_HEALTH, 0), (F_SELF_RES, 999_999)]);
        for spells in [None, Some(catalog([]))] {
            assert_eq!(
                resolve_self_res(&dead, &objects, &items, spells.as_ref(), &net),
                Some(SelfRes::Spell {
                    spell: 999_999,
                    label: "UNKNOWN".into(),
                }),
                "no catalog and an empty catalog are the same miss"
            );
        }
    }

    /// The item leg; the backpack holds a self-res on an equip trigger, an unrelated on-use spell,
    /// and the real one.
    #[test]
    fn a_zero_field_falls_through_to_a_carried_item() {
        let (net, _rx) = commands();
        let mut items = Items::default();
        let mut objs = crate::windows::items::TestObjects::new();

        let item = |name: &str, spells: Vec<ItemSpellEntry>| ItemInfo {
            spells,
            ..crate::items::test_template(name)
        };
        let block = |spell_id: u32, trigger: u32| ItemSpellEntry {
            index: 0,
            spell_id,
            trigger,
            charges: 0,
            cooldown_ms: -1,
            category: 0,
            category_cooldown_ms: -1,
        };
        // 3026 "Use Soulstone" is the real effect-94 spell; 439 "Healing Potion" is not.
        items.insert_template(10, Some(item("Healthstone", vec![block(439, 0)])));
        items.insert_template(11, Some(item("Worn Trinket", vec![block(3026, 1)])));
        items.insert_template(
            12,
            Some(item("Ankh of Reincarnation", vec![block(3026, 0)])),
        );
        for (guid, entry) in [(0xA0_u64, 10_u32), (0xA1, 11), (0xA2, 12)] {
            objs.spawn(
                guid,
                ObjectFields::from_pairs(&[(benilla_protocol::field::FIELD_OBJECT_ENTRY, entry)]),
            );
        }
        let objects = objs.get();
        let spells = catalog([
            (
                3026,
                named("Use Soulstone", [SPELL_EFFECT_SELF_RESURRECT, 0, 0]),
            ),
            (439, named("Healing Potion", [6, 0, 0])),
        ]);

        // Backpack slots 23, 24 and 25 hold the three, in that order.
        let mut pairs = vec![(F_MAXHEALTH, 4000), (F_HEALTH, 0)];
        for (i, guid) in [0xA0_u64, 0xA1, 0xA2].iter().enumerate() {
            let f = F_PACK_1 + 2 * i as u16;
            pairs.push((f, (*guid & 0xffff_ffff) as u32));
            pairs.push((f + 1, (*guid >> 32) as u32));
        }
        let dead = ObjectFields::from_pairs(&pairs);

        match resolve_self_res(&dead, &objects, &items, Some(&spells), &net) {
            Some(SelfRes::Item { entry, label, .. }) => {
                assert_eq!(
                    entry, 12,
                    "the EQUIP-trigger copy and the potion are skipped"
                );
                assert_eq!(label, "Ankh of Reincarnation", "the ITEM names the button");
            }
            other => panic!("expected the item leg, got {other:?}"),
        }

        // Without it the answer is nil, not the spell leg's "UNKNOWN".
        let bare = ObjectFields::from_pairs(&[(F_MAXHEALTH, 4000), (F_HEALTH, 0)]);
        assert_eq!(
            resolve_self_res(&bare, &objects, &items, Some(&spells), &net),
            None
        );
    }

    /// The self-resurrect check (`0x727860`): a live prevent-resurrection effect refuses the spell
    /// leg with the custom line its misc value names, unless the self-res spell carries
    /// `AttributesEx7 & 0x8000000`; the walk reads every effect, not only the live ones.
    #[test]
    fn a_prevent_resurrection_aura_refuses_the_self_res_with_its_custom_id() {
        use benilla_protocol::messages::{AuraRecord, AuraUpdate};

        const DEBUFF: u32 = 1000;
        const PLAIN: u32 = 1001;
        let auras = |slots: &[(u32, u8)]| {
            let mut t = crate::units::unit_auras::UnitAuras::default();
            let slots = slots
                .iter()
                .enumerate()
                .map(|(i, &(spell_id, flags))| {
                    let record = AuraRecord {
                        spell_id,
                        flags,
                        level: 1,
                        stacks: 1,
                        caster: None,
                        duration_ms: None,
                    };
                    (i as u8, Some(record))
                })
                .collect();
            t.apply(
                &AuraUpdate {
                    unit: 1,
                    all: false,
                    slots,
                },
                0.0,
            );
            t
        };
        let spell = |ex7: u32| {
            move |id| match id {
                REINCARNATION => Some((ex7, [0; 3], [0; 3])),
                DEBUFF => Some((0, [0, super::AURA_PREVENT_RESURRECTION, 0], [0, 77, 0])),
                PLAIN => Some((0, [0; 3], [0; 3])),
                _ => None,
            }
        };
        let refusal = |slots: &[(u32, u8)], ex7| {
            super::self_res_refusal(&auras(slots), REINCARNATION, spell(ex7))
        };
        // Effect bit 1 is the aura effect's own.
        assert_eq!(refusal(&[(PLAIN, 1), (DEBUFF, 2)], 0), Some(77));
        assert_eq!(refusal(&[(PLAIN, 1)], 0), None, "no such aura");
        assert_eq!(refusal(&[(DEBUFF, 1)], 0), None, "the effect is not live");
        assert_eq!(
            refusal(&[(DEBUFF, 2)], 0x800_0000),
            None,
            "the spell bypasses"
        );
    }

    /// `#1295` (`0x6dc0f0`): death clears target (`0x6dc16e`), interact target (`0x6dc17a`),
    /// open loot (`0x6dc185`), and player spells (`0x6dc18d`), and when `UNIT_FLAG_TAXI_FLIGHT`
    /// is set sends `CMSG_REPOP_REQUEST { automatic: false }` (`0x6dc198`-`0x6dc1a9`).
    #[test]
    fn on_death_clears_target_loot_spells_and_repop_on_taxi() {
        use super::{DeathCx, DeathGlobals, DeathNet};
        use crate::ui_host::script::live::UiEvents;
        use benilla_protocol::{field, ObjectFields};
        use benilla_session::net::{ObjectStore, SelfPlayer};
        use bevy::prelude::{Messages, World};

        let mut world = World::new();
        let (tx, rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<UiEvents>();
        world.init_resource::<DeathGlobals>();
        world.init_resource::<DeathNet>();
        world.init_resource::<crate::target::Selection>();
        world.init_resource::<crate::target::AssistAttack>();
        world.init_resource::<crate::target::SetterRestHold>();
        world.init_resource::<crate::units::creature_anim::SwingFlags>();
        world.init_resource::<crate::spell::auto_combat::CombatModeFlags>();
        world.init_resource::<crate::spell::AutoRepeatActive>();
        world.init_resource::<crate::spell::QueuedMeleeSpell>();
        world.init_resource::<crate::spell::PendingCast>();
        world.init_resource::<crate::spell::ActiveChannel>();
        world.init_resource::<crate::spell::SpellTargeting>();
        world.init_resource::<crate::units::creature_anim::PlaySeq>();
        world.init_resource::<benilla_session::net::GuidIndex>();
        world.init_resource::<benilla_session::net::SelfGuid>();
        world.init_resource::<benilla_session::net::Reputations>();
        world.init_resource::<crate::windows::party::GroupState>();
        world.init_resource::<crate::windows::loot::LootState>();
        world.init_resource::<crate::windows::loot::LootLatch>();
        world.init_resource::<Messages<crate::units::creature_anim::SheathRequest>>();
        world.init_resource::<Messages<crate::units::creature_anim::CastEvent>>();

        const ME: u64 = 10;
        const TARGET: u64 = 0x55;
        let fields = ObjectFields::from_pairs(&[
            (field::FIELD_OBJECT_TYPE, 0x19),
            (field::FIELD_UNIT_HEALTH, 0),
            (field::FIELD_UNIT_MAXHEALTH, 100),
            (field::FIELD_UNIT_FLAGS, super::UNIT_FLAG_TAXI_FLIGHT),
        ]);
        let me_e = world
            .spawn((
                benilla_session::net::Guid(ME),
                SelfPlayer,
                ObjectStore(fields.clone()),
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(ME, me_e);
        world.resource_mut::<benilla_session::net::SelfGuid>().0 = Some(ME);
        world.resource_mut::<crate::target::Selection>().guid = Some(TARGET);

        {
            let mut globals = DeathGlobals::default();
            let mut death_net = DeathNet::default();
            let mut ui = UiEvents::default();
            let net = NetCommands(world.resource::<NetCommands>().0.clone());
            let mut cx = DeathCx {
                globals: &mut globals,
                death_net: &mut death_net,
                ui: &mut ui,
                net: &net,
                now: 1.0,
                arena: false,
                seated: false,
            };
            super::on_death(ME, &fields, false, &mut cx);
            world.insert_resource(ui);
        }
        UiEvents::run_steps(&mut world);

        assert_eq!(
            world.resource::<crate::target::Selection>().guid,
            None,
            "target cleared at 0x6dc16e"
        );
        let cmds: Vec<_> = rx.try_iter().collect();
        assert!(
            cmds.iter()
                .any(|c| matches!(c, ClientCommand::RepopRequest { automatic: false })),
            "taxi death sends automatic=false RepopRequest (0x6dc1a9), got {cmds:?}"
        );
    }
}
