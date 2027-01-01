//! The aura-state CharProc layer: what an aura does to its unit's own body (translucency, tint,
//! animation clock) while it lives; the kit's attach-point models are
//! [`arm_aura_state_fx`](crate::units::creature_anim::arm_aura_state_fx)'s.
//!
//! In the reference an aura slot change plays the spell's state kit (`SpellVisual` field 4) at
//! stage 2, and the kit's tail runs the CharProc dispatcher over its four proc slots
//! (`SpellVisualKit` fields 15-34). Three procs act on the body: 14 installs an alpha node, 1 a
//! tint node, 11 an animation rate. A node is keyed by spell id and linked at the head of its list,
//! only the head counts, and the aura's removal drops its spell's nodes.
//!
//! `UNIT_FIELD_BYTES_1` byte 3's stealth and ghost bits drive no body render in the reference: its
//! readers only suppress nameplates and markers. The body keys on the aura, never on the flag.
//!
//! Every kit play also runs the one-shot body procs ([`BodyProcPlay`]): 13 flashes the tint, 15
//! fades the body out and back.

use benilla_protocol::EntityKind;
use bevy::mesh::MeshTag;
use bevy::prelude::*;

use benilla_assets::materials::WowModelMaterial;
use benilla_world::interior::InteriorLit;
use benilla_world::model_fade::{
    fade_alpha, FadeCurve, FadeMaterials, PendingAppearFade, RenderFade, UnitAppearFade,
    APPEAR_FADE_SECS,
};

/// The aura-alpha ramp's default, 1000 ms linear by [`fade_alpha`] (`0x743e10`), when the head
/// node names no fade time (`0x71abf5`).
pub(crate) const AURA_ALPHA_FADE_SECS: f32 = 1.0;

/// The procedural fade's leg out, 500 ms (`0x7268aa`).
const PROC_FADE_OUT_SECS: f32 = 0.5;

/// Under half a step of the tag's 6-bit alpha field (1/64): a ramp this close has arrived.
const ALPHA_EPS: f32 = 1.0 / 128.0;

/// One CharProc node a kit installs on a unit, keyed by spell id as the reference keys `node+0x18`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum AuraNode {
    /// Proc 14: the alpha factor (`node+0x78`) and its fade time in seconds, `CharParamTwo`
    /// truncated to whole ms, 0 for the default (`0x72683a`).
    Alpha(f32, f32),
    /// Proc 1: the body tint, unpacked from the param's `0x00RRGGBB`.
    Tint([u8; 3]),
    /// Proc 11: the playback rate of the unit's own clocks, `0.0` for the whole freeze family.
    AnimRate(f32),
    /// Proc 17: an item whose display one item slot shows; the equipment resolve owns it
    /// (`entities::equipment::swap`).
    ItemSwap(u32),
}

/// One proc-11 node: an effect in the unit's list, so a kit clear matches its kit (`0x744bd0`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct RateNode {
    spell_id: u32,
    kit_id: u32,
    rate: f32,
}

/// One unit's CharProc node lists (the reference's `unit+0xb50` alpha and `unit+0xce0` tint lists)
/// and its alpha ramp. On the net entity root: the reference keeps one per unit object, and every
/// attached model renders off its owner's.
#[derive(Component, Debug, Default)]
#[component(storage = "SparseSet")]
pub(crate) struct AuraNodes {
    /// Proc-14 `(spell id, factor, fade secs)` nodes, newest first, as the reference links at the head.
    alpha: Vec<(u32, f32, f32)>,
    /// Proc-1 `(spell id, rgb)` nodes, newest first.
    tint: Vec<(u32, [u8; 3])>,
    /// Proc-11 nodes, newest first; the head drives the unit's clocks.
    rate: Vec<RateNode>,
    /// `baseAlpha`, the display row's `CreatureModelAlpha / 255` for every unit, players included;
    /// kept current by [`refresh_base_alpha`].
    base: f32,
    /// The ramp's live value, which the parts render at.
    current: f32,
    /// The ramp, `from` to `to` over `ramp` seconds from `started` (elapsed seconds).
    from: f32,
    to: f32,
    started: f32,
    ramp: f32,
    /// A proc-13 flash: the tint the head node's would yield to while it runs (`0x71a9a0`).
    flash: Option<Flash>,
    /// The flash's colour this frame, which [`apply_aura_tint`] paints over the head tint.
    flash_rgb: Option<[u8; 3]>,
    /// A proc-15 fade's return to `baseAlpha`: due time and its ramp in seconds (`0x73dc1f`).
    fade_back: Option<(f32, f32)>,
    /// Whether [`apply_aura_alpha`] owns this unit's parts: while translucent, plus the one frame
    /// at opaque that writes the settled alpha and hands the material back to its light law.
    authoring: bool,
    /// True while this unit's single alpha ramp (`0x744030`) is held at 0.0 behind a loading cover
    /// (`UnitAppearFade::Pending`), so when the cover lifts the ramp starts from 0.0 instead of
    /// `base`.
    waiting_appear: bool,
    /// The alpha goes to the rider's body and not its mount (`unit+0x994`, read at `0x71ac41`).
    body_only: bool,
    /// The spells whose alpha node came from a kit with flag `0x400`, which a reap latches back.
    body_only_spells: Vec<u32>,
}

impl AuraNodes {
    fn new(base: f32) -> Self {
        Self {
            base,
            current: base,
            from: base,
            to: base,
            ramp: AURA_ALPHA_FADE_SECS,
            ..Default::default()
        }
    }

    /// A node set held at `base` from the first frame, for an object with no aura path.
    pub(crate) fn steady(base: f32) -> Self {
        Self::new(base)
    }

    /// `baseAlpha` times the head alpha node's factor alone, never a product over the list; an
    /// empty list leaves `baseAlpha`.
    fn target(&self) -> f32 {
        let head = self.alpha.first().map_or(1.0, |&(_, f, _)| f);
        (self.base * head).clamp(0.0, 1.0)
    }

    /// Aim the ramp at the target from where it is now (`0x71abe0` -> `0x744030`).
    fn retarget(&mut self, now: f32) {
        self.fade_to(self.target(), self.ramp_secs(), now);
    }

    /// The head alpha node's fade duration in seconds (`node+0xa0`), else [`AURA_ALPHA_FADE_SECS`]
    /// (`0x71abf5`).
    fn ramp_secs(&self) -> f32 {
        self.alpha
            .first()
            .map(|&(_, _, secs)| secs)
            .filter(|&secs| secs > 0.0)
            .unwrap_or(AURA_ALPHA_FADE_SECS)
    }

    /// Absorb an active [`UnitAppearFade`] into this unit's single linear ramp (`0x744030`,
    /// `0x71abe0`) so the appear fade and aura fade never stack as two multiplied ramps.
    fn absorb_appear(&mut self, appear: UnitAppearFade, now: f32) -> bool {
        match appear {
            UnitAppearFade::Pending { .. } => {
                self.waiting_appear = true;
                self.current = 0.0;
                self.from = 0.0;
                self.to = 0.0;
                self.started = now;
                self.authoring = true;
                false
            }
            UnitAppearFade::Live { started } => {
                if self.waiting_appear {
                    self.waiting_appear = false;
                    self.from = 0.0;
                    self.to = self.target();
                    self.started = started;
                    self.ramp = self.ramp_secs();
                    self.current = fade_alpha(
                        self.from,
                        self.to,
                        if self.ramp > 0.0 {
                            (now - self.started) / self.ramp
                        } else {
                            1.0
                        },
                    );
                } else {
                    let cur = fade_alpha(0.0, self.base, (now - started) / APPEAR_FADE_SECS);
                    self.current = cur;
                    self.from = cur;
                    self.to = self.target();
                    self.started = now;
                    self.ramp = self.ramp_secs();
                }
                self.authoring = true;
                true
            }
        }
    }

    /// Drop a held appear whose fade was taken away before it went live: steady at the target.
    fn settle_appear(&mut self) {
        let target = self.target();
        self.waiting_appear = false;
        self.current = target;
        self.from = target;
        self.to = target;
    }

    /// The fade start (`0x744030`): a target equal to the live alpha, in the reference's 1/255
    /// steps, settles there with no ramp; any other restarts the ramp from the live alpha over
    /// `ramp` seconds, even mid-ramp toward the same end, and a zero `ramp` lands at once.
    fn fade_to(&mut self, target: f32, ramp: f32, now: f32) {
        let step = |a: f32| (a * 255.0).round();
        if step(target) == step(self.current) || ramp <= 0.0 {
            self.current = target;
            self.from = target;
            self.to = target;
            self.started = now;
            self.ramp = 0.0;
            return;
        }
        self.from = self.current;
        self.to = target;
        self.started = now;
        self.ramp = ramp;
    }

    /// Whether the fade is still running (`+0xc4` non-zero: set by `0x744030`, cleared when the
    /// ramp ends), or held behind a loading cover before it starts.
    pub(crate) fn fading(&self, now: f32) -> bool {
        self.waiting_appear || (self.ramp > 0.0 && now - self.started < self.ramp)
    }

    fn tick(&mut self, now: f32) -> f32 {
        let t = if self.ramp > 0.0 {
            (now - self.started) / self.ramp
        } else {
            1.0
        };
        self.current = fade_alpha(self.from, self.to, t);
        self.current
    }

    fn translucent(&self) -> bool {
        self.current < 1.0 - ALPHA_EPS
    }

    /// The tint this frame: a running flash, else the head tint node's RGB (`0x720dd1`).
    pub(crate) fn head_tint(&self) -> Option<[u8; 3]> {
        self.flash_rgb
            .or_else(|| self.tint.first().map(|(_, rgb)| *rgb))
    }

    /// The head proc-11 node's rate, the one the unit's clocks run at.
    pub(crate) fn head_anim_rate(&self) -> Option<f32> {
        self.rate.first().map(|n| n.rate)
    }

    /// A node set holding one proc-11 node, as a freeze aura leaves it, without the slot watcher.
    #[cfg(test)]
    pub(crate) fn with_rate_node_for_tests(spell_id: u32, rate: f32) -> Self {
        Self {
            rate: vec![RateNode {
                spell_id,
                kit_id: 0,
                rate,
            }],
            ..Default::default()
        }
    }
}

/// Publish every rig's head tint to [`benilla_world::instance_tint`], keyed on its rig slot. The
/// reference writes the tint as it changes, with none of the alpha's ramp (`unit+0xd04`). A frame
/// with no aura node, chain link or rig slot moved writes nothing.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn apply_aura_tint(
    rigs: Query<(
        Entity,
        Ref<benilla_world::rig_palette::RigSkin>,
        Has<benilla_world::model_fade::ParentModel>,
    )>,
    chain: Query<(
        Option<&AuraNodes>,
        Option<&benilla_world::model_fade::ParentModel>,
    )>,
    // A word moves only with its rig's slot, an aura node or a chain link; else every slot holds.
    nodes_moved: Query<
        Entity,
        Or<(
            Changed<AuraNodes>,
            Changed<benilla_world::model_fade::ParentModel>,
        )>,
    >,
    mut nodes_gone: RemovedComponents<AuraNodes>,
    mut links_gone: RemovedComponents<benilla_world::model_fade::ParentModel>,
    mut tints: ResMut<benilla_world::instance_tint::InstanceTints>,
    mut probe_logged: Local<bool>,
) {
    let probe = tint_probe();
    let gone = nodes_gone.read().count() + links_gone.read().count();
    let all = probe.is_some() || gone > 0;
    // A body rig is its unit; only a linked rig must walk to learn whether its chain moved.
    let moved: bevy::ecs::entity::EntityHashSet = nodes_moved.iter().collect();
    let mut painted = 0usize;
    for (root, rig, linked) in &rigs {
        // A new or recycled slot is a changed `RigSkin`, so it is never left with a stale colour.
        let touched = moved.contains(&root) || (linked && !moved.is_empty());
        if !all && !rig.is_changed() && !touched {
            continue;
        }
        let word = probe.or_else(|| chained_tint(&chain, root)).map_or(
            benilla_world::instance_tint::IDENTITY,
            benilla_world::instance_tint::pack,
        );
        tints.set(rig.slot, word);
        painted += 1;
    }
    if probe.is_some() && !*probe_logged {
        *probe_logged = true;
        info!("tint probe: painted {painted} live rig slot(s)");
    }
}

/// The tint a rig renders with: its own head node, else the nearest up its
/// [`benilla_world::model_fade::ParentModel`] chain, as the reference composes an attached model's
/// colours onto its parent's; only this walk reaches a rigged item's own slot.
fn chained_tint(
    chain: &Query<(
        Option<&AuraNodes>,
        Option<&benilla_world::model_fade::ParentModel>,
    )>,
    instance: Entity,
) -> Option<[u8; 3]> {
    let mut at = instance;
    for _ in 0..benilla_world::model_fade::MAX_MODEL_CHAIN {
        let Ok((nodes, parent)) = chain.get(at) else {
            return None;
        };
        if let Some(rgb) = nodes.and_then(AuraNodes::head_tint) {
            return Some(rgb);
        }
        at = parent?.0;
    }
    None
}

/// `WOW_TINT_PROBE=RRGGBB` paints every live rig slot that colour, auras ignored: the machine check
/// for the GPU half of the tint channel. It logs the slot count once, since an unchanged capture
/// cannot tell "nothing is rigged" from "the channel is broken".
fn tint_probe() -> Option<[u8; 3]> {
    static PROBE: std::sync::OnceLock<Option<[u8; 3]>> = std::sync::OnceLock::new();
    *PROBE.get_or_init(|| {
        let raw = std::env::var("WOW_TINT_PROBE").ok()?;
        let hex = raw.trim().trim_start_matches('#');
        let packed = u32::from_str_radix(hex, 16).ok()?;
        Some([
            (packed >> 16) as u8,
            ((packed >> 8) & 0xff) as u8,
            (packed & 0xff) as u8,
        ])
    })
}

/// A proc-11 aura holds this rig's clocks (`0x6f80b0`, `0x735dd0`); adding/removing the marker
/// freezes/thaws the entity's [`benilla_world::rig_anim::AnimPlayer`] directly.
#[derive(Component, Default, Debug)]
#[component(on_add = freeze_added, on_remove = freeze_removed)]
pub(crate) struct AnimRateFreeze;

fn freeze_clock_ms(world: &bevy::ecs::world::DeferredWorld) -> i64 {
    if let Some(c) = world.get_resource::<benilla_world::rig_anim::AnimClock>() {
        return c.now_ms;
    }
    world
        .get_resource::<Time>()
        .map_or(0, |t| (t.elapsed_secs_f64() * 1000.0).round() as i64)
}

fn freeze_added(
    mut world: bevy::ecs::world::DeferredWorld,
    ctx: bevy::ecs::lifecycle::HookContext,
) {
    let now_ms = freeze_clock_ms(&world);
    if let Some(mut player) = world.get_mut::<benilla_world::rig_anim::AnimPlayer>(ctx.entity) {
        player.set_frozen(true, now_ms);
    }
}

fn freeze_removed(
    mut world: bevy::ecs::world::DeferredWorld,
    ctx: bevy::ecs::lifecycle::HookContext,
) {
    let now_ms = freeze_clock_ms(&world);
    if let Some(mut player) = world.get_mut::<benilla_world::rig_anim::AnimPlayer>(ctx.entity) {
        player.set_frozen(false, now_ms);
    }
}

/// The rigs a unit's proc-11 freeze took at its start, the attach flags of `0x6f80b0`.
#[derive(Component, Debug)]
pub(crate) struct AnimRateFrozeRigs(Vec<Entity>);

/// Freeze a unit's loaded rig and mount at the proc-11 rate-0 edge only (`0x6f80b0`); thaw them
/// at its end (`0x6f87c0`), and any rig no frozen unit owns.
///
/// Deviation: a non-zero rate is ignored, because the only one shipped (`8947848.0` on kit 1744, a
/// packed grey in the rate column) is noise on the reference's integer-ms clock and has no faithful
/// form on our f32-second one.
pub(crate) fn apply_aura_anim_rate(
    units: Query<(
        Entity,
        &AuraNodes,
        Option<&crate::units::entities::mount::MountChild>,
        Option<&AnimRateFrozeRigs>,
    )>,
    orphans: Query<Entity, (With<AnimRateFrozeRigs>, Without<AuraNodes>)>,
    rigs: Query<(&benilla_world::rig_anim::AnimPlayer, Has<AnimRateFreeze>)>,
    marked: Query<(Entity, Option<&benilla_world::rig_anim::AnimPlayer>), With<AnimRateFreeze>>,
    mut owned: Local<Vec<Entity>>,
    mut commands: Commands,
) {
    owned.clear();
    for (entity, nodes, mount, froze) in &units {
        let frozen = nodes.head_anim_rate() == Some(0.0);
        match (frozen, froze) {
            (true, Some(froze)) => owned.extend_from_slice(&froze.0),
            (true, None) => {
                // Only a model loaded now freezes: a mount summoned later is a fresh, running one.
                let mut took = Vec::new();
                for rig in [Some(entity), mount.map(|m| m.0)].into_iter().flatten() {
                    let Ok((player, held)) = rigs.get(rig) else {
                        continue;
                    };
                    if !held {
                        trace_clock_edge("freeze", rig, player);
                        commands.entity(rig).try_insert(AnimRateFreeze);
                    }
                    took.push(rig);
                }
                owned.extend_from_slice(&took);
                commands.entity(entity).try_insert(AnimRateFrozeRigs(took));
            }
            (false, Some(_)) => {
                commands.entity(entity).try_remove::<AnimRateFrozeRigs>();
            }
            (false, None) => {}
        }
    }
    for unit in &orphans {
        commands.entity(unit).try_remove::<AnimRateFrozeRigs>();
    }
    // A rig no frozen unit owns thaws: the aura ended, or its unit lost its auras or despawned.
    for (rig, player) in &marked {
        if !owned.contains(&rig) {
            if let Some(player) = player {
                trace_clock_edge("thaw", rig, player);
            }
            commands.entity(rig).try_remove::<AnimRateFreeze>();
        }
    }
}

/// Trace (`WOW_MOVE_TRACE`, tag `aur`) one line per rig at each freeze edge, with each bone's
/// speed: a `@0` on a thaw line is a clip that will never advance again.
fn trace_clock_edge(what: &str, rig: Entity, player: &benilla_world::rig_anim::AnimPlayer) {
    if !benilla_assets::trace::enabled_for("aur") {
        return;
    }
    let clips: Vec<String> = player
        .armed_bones()
        .iter()
        .filter_map(|(b, s)| {
            s.current
                .clip
                .map(|c| format!("b{b}:{c}@{}", s.current.rate))
        })
        .collect();
    benilla_assets::trace::line(
        "aur",
        &format!("{what} rig={rig} clips=[{}]", clips.join(" ")),
    );
}

/// One kit play's CharProc node edge: an aura slot's state kit from
/// [`crate::units::creature_anim::arm_aura_state_fx`], or a missile's targeting kit.
#[derive(Message, Clone, Debug)]
pub(crate) enum AuraProc {
    /// A kit played: install its node procs, keyed by its spell id.
    Begin {
        entity: Entity,
        spell_id: u32,
        /// The kit's proc nodes, in slot order (the client walks all four and dispatches each).
        nodes: Vec<AuraNode>,
        /// The playing kit, which an anim-rate node keeps for a kit clear.
        kit_id: u32,
        /// Kit flag `0x400`: its alpha fades the rider's body, not the mount.
        body_only: bool,
    },
    /// The aura left the slots: drop every node this spell id installed.
    Reap { entity: Entity, spell_id: u32 },
}

/// The node one `SpellVisualKit` CharProc installs, or `None` for a proc type whose mechanism is
/// untraced.
pub(crate) fn node_for(proc: benilla_formats::CharProc) -> Option<AuraNode> {
    use benilla_formats::char_proc_type as ty;
    match proc.ty {
        ty::ALPHA => Some(AuraNode::Alpha(
            proc.params[0],
            (proc.params[2] * 1000.0).trunc() / 1000.0,
        )),
        // A float holding an integral `0x00RRGGBB`, truncated (`0x7266ec`-`0x7266fe`): the ghost's
        // 9222653.0 is `0x8CB9FD`.
        ty::TINT => {
            let packed = proc.params[0].clamp(0.0, 0xff_ffff as f32) as u32;
            Some(AuraNode::Tint([
                (packed >> 16) as u8,
                (packed >> 8) as u8,
                packed as u8,
            ]))
        }
        // A playback rate, passed through: the reference hands it to the bone speed setter
        // unexamined.
        ty::ANIM_RATE => Some(AuraNode::AnimRate(proc.params[0])),
        ty::ITEM_SWAP => proc.as_item_swap().map(AuraNode::ItemSwap),
        _ => None,
    }
}

/// Apply this frame's [`AuraProc`] edges to the units' node lists, then the kit clears, which drop
/// the anim-rate effects they match (`0x744bd0`), and the effect-list clears, which drop every
/// anim-rate effect but a death-persistent spell's on a death (`0x744ac0`). The alpha and tint
/// nodes are not in the effect list, so a death keeps them.
pub(crate) fn drain_aura_procs(
    mut edges: MessageReader<AuraProc>,
    (mut kit_clears, mut list_clears, spells): (
        MessageReader<crate::units::creature_anim::KitEffectClear>,
        MessageReader<crate::units::creature_anim::UnitEffectClear>,
        Option<Res<crate::windows::action::Spells>>,
    ),
    time: Res<Time>,
    mut commands: Commands,
    mut nodes: Query<&mut AuraNodes>,
    (units, stores, names): (
        Query<&benilla_session::net::NetEntity>,
        Query<&benilla_session::net::ObjectStore>,
        Option<Res<crate::units::names::NameCache>>,
    ),
    creatures: Option<Res<crate::units::entities::Creatures>>,
) {
    let now = time.elapsed_secs();
    let mut fresh: bevy::ecs::entity::EntityHashMap<AuraNodes> = Default::default();
    for edge in edges.read() {
        match edge {
            AuraProc::Begin {
                entity,
                spell_id,
                nodes: procs,
                kit_id,
                body_only,
            } => {
                // A harmful spell's tint passes a shielded creature by before it releases the
                // spell's older tint (`0x72668c`-`0x7266a8`), so that one stays.
                let shielded = units.get(*entity).is_ok_and(|net| {
                    skips_harmful_body_colour(
                        net,
                        stores.get(*entity).ok(),
                        names.as_deref(),
                        spells.as_deref(),
                        *spell_id,
                    )
                });
                let procs: std::borrow::Cow<[AuraNode]> = if shielded {
                    procs
                        .iter()
                        .copied()
                        .filter(|p| !matches!(p, AuraNode::Tint(_)))
                        .collect()
                } else {
                    procs.into()
                };
                // The item swap is the equipment resolve's, and alone builds no node set.
                if procs.iter().all(|p| matches!(p, AuraNode::ItemSwap(_))) {
                    continue;
                }
                if let Ok(mut n) = nodes.get_mut(*entity) {
                    install_kit(&mut n, *spell_id, *kit_id, &procs, *body_only, now);
                    trace_edge("arm", *entity, *spell_id, &n);
                } else {
                    // Staged, not inserted: `Commands` apply at the end of the system, so a second
                    // Begin this frame would build a fresh set and overwrite the first.
                    let n = fresh.entry(*entity).or_insert_with(|| {
                        AuraNodes::new(base_alpha(*entity, &units, creatures.as_deref()))
                    });
                    install_kit(n, *spell_id, *kit_id, &procs, *body_only, now);
                    trace_edge("arm", *entity, *spell_id, n);
                }
            }
            AuraProc::Reap { entity, spell_id } => {
                if let Ok(mut n) = nodes.get_mut(*entity) {
                    reap(&mut n, *spell_id, now);
                    trace_edge("reap", *entity, *spell_id, &n);
                } else if let Some(n) = fresh.get_mut(entity) {
                    // Armed and reaped in one frame: the staged set is the live one.
                    reap(n, *spell_id, now);
                    trace_edge("reap", *entity, *spell_id, n);
                }
            }
        }
    }
    for clear in kit_clears.read() {
        let matches = |r: &RateNode| {
            r.kit_id == clear.kit_id
                && clear.spell_id.is_none_or(|s| r.spell_id == s)
                // An anim-rate node's effect carries no fade stamp (`[effect+0xa0]` is 0).
                && clear.fade.is_none_or(|f| f == 0)
        };
        if let Ok(mut n) = nodes.get_mut(clear.entity) {
            if n.rate.iter().any(matches) {
                n.rate.retain(|r| !matches(r));
            }
        } else if let Some(n) = fresh.get_mut(&clear.entity) {
            n.rate.retain(|r| !matches(r));
        }
    }
    for clear in list_clears.read() {
        let ends = |r: &RateNode| clear.mode.ends(spells.as_deref(), r.spell_id);
        if let Ok(mut n) = nodes.get_mut(clear.entity) {
            if n.rate.iter().any(ends) {
                n.rate.retain(|r| !ends(r));
            }
        } else if let Some(n) = fresh.get_mut(&clear.entity) {
            n.rate.retain(|r| !ends(r));
        }
    }
    for (entity, n) in fresh {
        commands.entity(entity).try_insert(n);
    }
}

/// Drop every node one spell installed and re-aim the ramp; a reaped alpha node first latches its
/// kit's body-only bit, as the release walk does (`0x71aba7`).
fn reap(n: &mut AuraNodes, spell_id: u32, now: f32) {
    if n.alpha.iter().any(|&(s, ..)| s == spell_id) {
        n.body_only = n.body_only_spells.contains(&spell_id);
    }
    n.body_only_spells.retain(|&s| s != spell_id);
    n.alpha.retain(|(s, ..)| *s != spell_id);
    n.tint.retain(|(s, _)| *s != spell_id);
    n.rate.retain(|r| r.spell_id != spell_id);
    n.retarget(now);
}

/// Install one play's nodes at the head of each list. Each alpha and each tint node releases the
/// spell's own before it links, in its own case alone (`0x7267b7`, `0x7266b4`), so a kit without
/// one keeps it; an anim-rate effect replaces only one of its own spell and kit, so a replayed aura
/// does not stack.
fn install(n: &mut AuraNodes, spell_id: u32, kit_id: u32, procs: &[AuraNode], now: f32) {
    n.rate
        .retain(|r| (r.spell_id, r.kit_id) != (spell_id, kit_id));
    for node in procs {
        match *node {
            AuraNode::Alpha(f, secs) => {
                n.alpha.retain(|(s, ..)| *s != spell_id);
                // One outside 0..=1 installs none (`0x7267bc`-`0x7267d4`).
                if (0.0..=1.0).contains(&f) {
                    n.alpha.insert(0, (spell_id, f, secs));
                }
            }
            AuraNode::Tint(rgb) => {
                n.tint.retain(|(s, _)| *s != spell_id);
                n.tint.insert(0, (spell_id, rgb));
            }
            AuraNode::AnimRate(rate) => n.rate.insert(
                0,
                RateNode {
                    spell_id,
                    kit_id,
                    rate,
                },
            ),
            AuraNode::ItemSwap(_) => {}
        }
    }
    n.retarget(now);
}

/// [`install`] for a kit's nodes: a proc-14 node releases the spell's alpha, which latches the
/// released kit's body-only bit, then an installed one latches its own (`0x72682e`).
fn install_kit(
    n: &mut AuraNodes,
    spell_id: u32,
    kit_id: u32,
    procs: &[AuraNode],
    body_only: bool,
    now: f32,
) {
    let released = procs.iter().any(|p| matches!(p, AuraNode::Alpha(..)));
    let installed = procs
        .iter()
        .any(|p| matches!(p, AuraNode::Alpha(f, _) if (0.0..=1.0).contains(f)));
    if released && n.alpha.iter().any(|&(s, ..)| s == spell_id) {
        n.body_only = n.body_only_spells.contains(&spell_id);
    }
    if released {
        n.body_only_spells.retain(|&s| s != spell_id);
    }
    if installed {
        n.body_only = body_only;
        if body_only {
            n.body_only_spells.push(spell_id);
        }
    }
    install(n, spell_id, kit_id, procs, now);
}

/// Trace (`WOW_MOVE_TRACE=<path>`, tag `aur`) each node edge: the spell, its nodes, the target.
fn trace_edge(what: &str, entity: Entity, spell_id: u32, n: &AuraNodes) {
    if !benilla_assets::trace::enabled() {
        return;
    }
    let alphas: Vec<f32> = n.alpha.iter().map(|&(_, f, _)| f).collect();
    let tint = n.head_tint().map_or_else(String::new, |[r, g, b]| {
        format!(" tint=#{r:02x}{g:02x}{b:02x}")
    });
    let rate = n
        .head_anim_rate()
        .map_or_else(String::new, |r| format!(" animrate={r}"));
    benilla_assets::trace::line(
        "aur",
        &format!(
            "{what} e={entity} spell={spell_id} alpha={alphas:?}{tint}{rate} -> base {:.2} cur {:.2} target {:.2}",
            n.base,
            n.current,
            n.target()
        ),
    );
}

/// `baseAlpha`: the current display row's `CreatureModelAlpha / 255`, players included (Ghost
/// Wolf's display 4613 reads 102); no row reads 1.0.
fn base_alpha(
    entity: Entity,
    units: &Query<&benilla_session::net::NetEntity>,
    creatures: Option<&crate::units::entities::Creatures>,
) -> f32 {
    let Ok(net) = units.get(entity) else {
        return 1.0;
    };
    display_base_alpha(net, creatures)
}

/// The display-row half of [`base_alpha`], for callers already holding the `NetEntity`.
fn display_base_alpha(
    net: &benilla_session::net::NetEntity,
    creatures: Option<&crate::units::entities::Creatures>,
) -> f32 {
    if !matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
        return 1.0;
    }
    match (creatures, net.display_id) {
        (Some(c), Some(display)) => c.display_base_alpha(display).unwrap_or(1.0),
        _ => 1.0,
    }
}

/// Re-resolve a unit's base alpha when its display changes and ramp to it over the same 1000 ms, as
/// the reference's DISPLAYID watcher does: a display below 255 alpha is translucent with no aura.
/// `Changed<NetEntity>` stands for its record-change gate; the base compare ignores a scale-only
/// change.
pub(crate) fn refresh_base_alpha(
    time: Res<Time>,
    creatures: Option<Res<crate::units::entities::Creatures>>,
    mut commands: Commands,
    mut units: Query<
        (
            Entity,
            &benilla_session::net::NetEntity,
            Option<&mut AuraNodes>,
        ),
        Changed<benilla_session::net::NetEntity>,
    >,
) {
    let now = time.elapsed_secs();
    for (entity, net, nodes) in &mut units {
        // A GameObject's base alpha is its type's (`0x70dd50`), set where it spawns.
        if net.kind == EntityKind::GameObject {
            continue;
        }
        let base = display_base_alpha(net, creatures.as_deref());
        match nodes {
            Some(mut n) => {
                if (n.base - base).abs() > f32::EPSILON {
                    debug!(
                        "aura_visual: e={entity} display {:?} base alpha {:.2} -> {base:.2} (1 s ramp)",
                        net.display_id, n.base
                    );
                    n.base = base;
                    n.retarget(now);
                }
            }
            // A translucent display gets a node set, created at opaque so it ramps down.
            None if base < 1.0 => {
                debug!(
                    "aura_visual: e={entity} display {:?} authors base alpha {base:.2} (1 s ramp)",
                    net.display_id
                );
                let mut n = AuraNodes::new(1.0);
                n.base = base;
                n.retarget(now);
                commands.entity(entity).try_insert(n);
            }
            None => {}
        }
    }
}

/// The fadeable parts [`apply_aura_alpha`] writes, with every other factor of their alpha.
type AuraParts<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut FadeMaterials,
        &'static mut MeshTag,
        &'static mut MeshMaterial3d<WowModelMaterial>,
        Option<&'static benilla_world::doodad_anim::MatAnim>,
        Option<&'static InteriorLit>,
        Option<&'static RenderFade>,
        Has<PendingAppearFade>,
        Has<benilla_world::model_render::FarSideOfWater>,
    ),
    // Disjoint from the card query, as both take `&mut MeshTag`; no card carries `FadeMaterials`.
    Without<benilla_world::billboard::BillboardCard>,
>;

/// Write every authoring unit's parts' render alpha and material on the batch's sampled colour
/// alpha (`0x744030` at `0x73dc4e` composed in the scene render's animate, `0x821a20` at
/// `0x79ac13`), leaving the aura alpha on `FadeMaterials::instance_alpha` for the visibility
/// authority's product skip; [`AuraNodes::authoring`] latches the release.
///
/// Each part gets the reference's product: the ramped aura alpha × the batch's animated colour
/// alpha × its appear/despawn ramp, recomputed from state so a rerun cannot compound. A cutout or
/// opaque batch ignores alpha, so a part moves to its blend material while that product is under
/// 0.99999.
pub(crate) fn apply_aura_alpha(
    time: Res<Time>,
    mut commands: Commands,
    mut roots: Query<(
        Entity,
        &mut AuraNodes,
        Option<&crate::units::entities::mount::MountChild>,
    )>,
    children_of: Query<&Children>,
    mut parts: AuraParts,
    walk: AlphaWalk,
    far_twins: Res<benilla_world::model_render::FarSideTwins>,
    mut cards: Query<(
        &benilla_world::billboard::BillboardCard,
        &mut MeshTag,
        Option<&benilla_world::doodad_anim::MatAnim>,
        Option<&mut FadeMaterials>,
    )>,
    mut reauthor: ResMut<benilla_world::interior::InteriorReauthor>,
) {
    let now = time.elapsed_secs();
    // Each authoring unit's anchors and its alpha, for one card pass after the walks; a later
    // unit's walk overwrites an anchor two units share, as successive card passes did.
    let mut card_alpha = bevy::ecs::entity::EntityHashMap::<f32>::default();
    for (root, mut n, mount) in &mut roots {
        // The pre-animate's alpha ([`tick_body_procs`]), zero while held behind a cover.
        let alpha = if n.waiting_appear { 0.0 } else { n.current };
        let translucent = n.translucent();
        if !translucent && !n.authoring {
            continue; // settled opaque: not ours, nothing to release
        }
        // The walked set tells the card pass which anchors are this unit's.
        let mut walked = bevy::ecs::entity::EntityHashSet::default();
        // A body-only alpha leaves the mount's own parts out of the walk (`0x71ac4d`).
        let skip = mount.filter(|_| n.body_only).map(|m| m.0);
        author_descendants(
            root,
            (root, skip, alpha),
            Some(alpha),
            now,
            &mut commands,
            &walk,
            &children_of,
            &mut parts,
            &far_twins,
            &mut reauthor,
            &mut walked,
        );
        card_alpha.extend(walked.into_iter().map(|anchor| (anchor, alpha)));
        // A frame written at opaque was the release; the latch drops after it.
        n.authoring = translucent;
    }
    if !card_alpha.is_empty() {
        author_cards(&card_alpha, &mut cards);
    }
}

/// Fold the unit's aura alpha into its billboard cards, world-root entities that follow an anchor
/// in the model and so escape the descendant walk (a stealthed night elf's eye glow would stay
/// lit). A card is a unit's when its follow anchor is in that unit's walk.
fn author_cards(
    card_alpha: &bevy::ecs::entity::EntityHashMap<f32>,
    cards: &mut Query<(
        &benilla_world::billboard::BillboardCard,
        &mut MeshTag,
        Option<&benilla_world::doodad_anim::MatAnim>,
        Option<&mut FadeMaterials>,
    )>,
) {
    for (card, mut tag, anim, fm) in cards.iter_mut() {
        let Some(&alpha) = card.follows().and_then(|a| card_alpha.get(&a)) else {
            continue;
        };
        // From the animation's own factor, not the tag, so the card's alpha animation survives and
        // the release lands on the card's own value.
        let authored = anim.map_or(1.0, |a| a.factor);
        let bits = benilla_world::mesh_tag::with_alpha(tag.0, authored * alpha);
        if tag.0 != bits {
            tag.0 = bits;
        }
        if let Some(mut fm) = fm {
            if fm.instance_alpha != alpha {
                fm.instance_alpha = alpha;
            }
        }
    }
}

/// What [`author_descendants`] steps around: the rider's seat under a body-only alpha's mount.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct AlphaWalk<'w, 's> {
    frames: Query<'w, 's, &'static benilla_world::rig_anim::RigFrame>,
}

/// On a kit effect's root: kit flag `0x200`, its particles and ribbons keep their own alpha while
/// its geometry still takes the host's (`0x6f8f23`, `0x82e2a9`).
pub(crate) use benilla_world::model_fade::OwnAlpha as OwnModelAlpha;

/// Write `entity` if it is a fadeable part, then recurse regardless: held items, helms and
/// shoulders hang under joints that carry no [`FadeMaterials`]. `scope` is the unit root, the
/// mount a body-only alpha leaves alone, and the unit's alpha; `alpha` is this subtree's, `None`
/// where nothing is written.
fn author_descendants(
    entity: Entity,
    scope: (Entity, Option<Entity>, f32),
    alpha: Option<f32>,
    now: f32,
    commands: &mut Commands,
    walk: &AlphaWalk,
    children_of: &Query<&Children>,
    parts: &mut AuraParts,
    far_twins: &benilla_world::model_render::FarSideTwins,
    reauthor: &mut benilla_world::interior::InteriorReauthor,
    walked: &mut bevy::ecs::entity::EntityHashSet,
) {
    let (root, skip, unit_alpha) = scope;
    // The mount's subtree keeps the alpha it had, but for the rider's seat frame under it.
    let alpha = if skip == Some(entity) {
        None
    } else if walk.frames.get(entity).is_ok_and(|f| f.0 == root) {
        Some(unit_alpha)
    } else {
        alpha
    };
    if alpha == Some(unit_alpha) {
        walked.insert(entity);
    }
    let part = alpha.and_then(|a| parts.get_mut(entity).ok().map(|p| (a, p)));
    if let Some((alpha, (mut fm, mut tag, mut mat, anim, lit, fade, pending, far_side))) = part {
        // A part awaiting its appear-fade stays invisible until the ramp arms; writing it would
        // flash it at the aura alpha.
        if !pending {
            if fm.instance_alpha != alpha {
                fm.instance_alpha = alpha;
            }
            // One object alpha per unit (`0x744030`, `0x71abe0`): a linear appear `RenderFade` is
            // absorbed into `AuraNodes` and dropped rather than multiplied a second time; a
            // teardown smoothstep keeps its own curve.
            let ramp = match fade {
                Some(f) if f.curve == FadeCurve::Smoothstep => {
                    let t = if f.duration > 0.0 {
                        (now - f.started) / f.duration
                    } else {
                        1.0
                    };
                    f.alpha_at(t)
                }
                Some(_) => {
                    commands.entity(entity).try_remove::<RenderFade>();
                    1.0
                }
                None => 1.0,
            };
            let (own, factor) = anim.map_or((1.0, 1.0), |a| (a.current, a.factor));
            let combined = alpha * own * ramp;
            let bits = benilla_world::mesh_tag::with_alpha(tag.0, alpha * factor * ramp);
            if tag.0 != bits {
                tag.0 = bits;
            }
            // The whole alpha picks the pass; the far-side-of-water axis composes on top.
            let want = benilla_world::model_render::far_resolved(
                fm.material_for(lit, benilla_world::model_render::is_partial_alpha(combined)),
                far_side,
                far_twins,
            )
            .clone();
            if mat.0 != want {
                mat.0 = want;
                if alpha >= 1.0 && lit.is_some() {
                    // The released part's probe slot and fog bit are the interior classifier's.
                    reauthor.0.push(entity);
                }
            }
        }
    }
    if let Ok(kids) = children_of.get(entity) {
        for kid in kids {
            author_descendants(
                *kid,
                scope,
                alpha,
                now,
                commands,
                walk,
                children_of,
                parts,
                far_twins,
                reauthor,
                walked,
            );
        }
    }
}

/// A unit's live aura alpha, for the self-avatar feather, which composes it into its own product.
pub(crate) fn root_alpha(nodes: Option<&AuraNodes>) -> f32 {
    nodes.map_or(1.0, |n| n.current)
}

/// A proc-13 flash on the unit's tint (`0x72671d`): held at its colour through the delay, then eased
/// to white over the duration (`0x71a9a0`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Flash {
    rgb: [u8; 3],
    /// Elapsed seconds when the fade starts, the play's time plus the delay.
    fades: f32,
    duration: f32,
}

impl Flash {
    /// This frame's colour, `None` once run out (`0x71a9e9`).
    fn color(&self, now: f32) -> Option<[u8; 3]> {
        let elapsed = now - self.fades;
        if elapsed < 0.0 {
            return Some(self.rgb);
        }
        if elapsed >= self.duration {
            return None;
        }
        // White lerped toward the colour by a byte weight, as the colour lerp does (`0x71aa3f`).
        let t = ((1.0 - elapsed / self.duration) * 255.0) as i32;
        if t == 255 {
            return Some(self.rgb);
        }
        Some(
            self.rgb
                .map(|c| (255 + (((i32::from(c) - 255) * t) >> 8)) as u8),
        )
    }
}

/// One kit play's one-shot body proc, the dispatcher's flash (13) and procedural fade (15) cases;
/// every kit play at every stage dispatches them (`0x7265c0`).
#[derive(Message, Clone, Copy, Debug)]
pub(crate) struct BodyProcPlay {
    pub(crate) entity: Entity,
    pub(crate) spell_id: u32,
    pub(crate) proc: benilla_formats::CharProc,
}

/// The `CharProcType` of the flash and the procedural fade.
const PROC_FLASH: i32 = 13;
const PROC_FADE: i32 = 15;

/// Whether a dispatcher proc is one [`play_body_procs`] runs.
pub(crate) fn is_body_proc(proc: &benilla_formats::CharProc) -> bool {
    matches!(proc.ty, PROC_FLASH | PROC_FADE)
}

/// Whether a kit's tint (proc 1) and flash (proc 13) pass this unit by: its creature record's type
/// flags hold `0x40` and the spell record classes harmful (`0x7fe1b0` answers 2), tested as the
/// kit plays (`0x72668c`-`0x7266a8`, `0x72671d`-`0x726739`). Only a plain unit (object type 9)
/// takes a record (`0x72db11`), and a unit whose query has not answered has none, so players and
/// unqueried creatures are coloured.
fn skips_harmful_body_colour(
    net: &benilla_session::net::NetEntity,
    store: Option<&benilla_session::net::ObjectStore>,
    names: Option<&crate::units::names::NameCache>,
    spells: Option<&crate::windows::action::Spells>,
    spell_id: u32,
) -> bool {
    use crate::units::names::type_flags::NO_HARMFUL_BODY_COLOUR;
    net.kind == EntityKind::Unit
        && store
            .and_then(|s| s.0.object_entry())
            .zip(names)
            .and_then(|(entry, n)| n.creature_record(entry))
            .is_some_and(|r| r.type_flags & NO_HARMFUL_BODY_COLOUR != 0)
        && spells
            .and_then(|s| s.catalog.get(spell_id))
            .is_some_and(|d| d.is_harmful())
}

/// Start each [`BodyProcPlay`] on its unit's node set: the flash replaces any running one, and the
/// fade goes out over 500 ms, holds, then returns to `baseAlpha` (`0x71a940`).
pub(crate) fn play_body_procs(
    mut plays: MessageReader<BodyProcPlay>,
    time: Res<Time>,
    mut commands: Commands,
    mut nodes: Query<&mut AuraNodes>,
    units: Query<(
        &benilla_session::net::NetEntity,
        Option<&benilla_session::net::ObjectStore>,
    )>,
    creatures: Option<Res<crate::units::entities::Creatures>>,
    names: Option<Res<crate::units::names::NameCache>>,
    spells: Option<Res<crate::windows::action::Spells>>,
) {
    let now = time.elapsed_secs();
    let mut fresh: bevy::ecs::entity::EntityHashMap<AuraNodes> = Default::default();
    for play in plays.read() {
        let Ok((net, store)) = units.get(play.entity) else {
            continue;
        };
        if !matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
            continue;
        }
        let [p0, p1, p2, p3] = play.proc.params;
        // `_ftol` for every integer, as `0x407930` truncates.
        let ms = |v: f32| (v * 1000.0).trunc() / 1000.0;
        let edit = |n: &mut AuraNodes| match play.proc.ty {
            PROC_FLASH => {
                let packed = p0.trunc() as i64 as u32;
                n.flash = Some(Flash {
                    rgb: [(packed >> 16) as u8, (packed >> 8) as u8, packed as u8],
                    fades: now + ms(p1),
                    duration: ms(p2),
                });
            }
            _ => {
                // The target byte truncates `baseAlpha × param`, so any factor under 1 fades out
                // whole (`0x726881`, `0x71a97c`).
                let target = (n.base * p0).trunc().clamp(0.0, 1.0);
                if p1.trunc() < 12.0 {
                    n.fade_to(target, PROC_FADE_OUT_SECS, now);
                    // Back to `baseAlpha` after the 500 ms and the hold, over param 2's ms.
                    let due = now + PROC_FADE_OUT_SECS + p3.trunc() / 1000.0;
                    n.fade_back = Some((due, p2.trunc() / 1000.0));
                }
            }
        };
        if play.proc.ty == PROC_FLASH
            && skips_harmful_body_colour(
                net,
                store,
                names.as_deref(),
                spells.as_deref(),
                play.spell_id,
            )
        {
            continue;
        }
        if let Ok(mut n) = nodes.get_mut(play.entity) {
            edit(&mut n);
        } else {
            let n = fresh
                .entry(play.entity)
                .or_insert_with(|| AuraNodes::new(display_base_alpha(net, creatures.as_deref())));
            edit(n);
        }
    }
    for (entity, n) in fresh {
        commands.entity(entity).try_insert(n);
    }
}

/// Fire each due proc-15 fade return (`0x73dc1f`-`0x73dc46`, the fade armed through `0x744030`
/// at `0x73dc4e`), absorb an appear fade into the one ramp, then advance every unit's aura-alpha
/// ramp (the pre-animate's alpha application, `0x743ec0` at `0x73dc63`) and declare it on its
/// model root, then the running flashes, in the world update: the sorted models' pre-animate
/// publishes this frame's alpha and a rate freeze holds clocks.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn tick_body_procs(
    time: Res<Time>,
    mut commands: Commands,
    mut nodes: Query<(
        Entity,
        &mut AuraNodes,
        Option<&benilla_world::model_fade::ModelFade>,
        Option<&crate::units::entities::mount::MountChild>,
        Option<&UnitAppearFade>,
    )>,
    mount_fades: Query<&benilla_world::model_fade::ModelFade>,
) {
    let now = time.elapsed_secs();
    // A mount whose rider authors an alpha takes the rider's, not its own nodes'.
    let hosted: bevy::ecs::entity::EntityHashSet = nodes
        .iter()
        .filter_map(|(.., m, _)| m.map(|m| m.0))
        .collect();
    for (root, mut n, declared, mount, appear) in &mut nodes {
        // The pre-animate fires a due fade return and arms it before it applies the alpha
        // (`0x73dc1f`-`0x73dc4e`), so a zero-ramp return lands at base on its due frame.
        if let Some((_, back)) = n.fade_back.filter(|&(due, _)| now >= due) {
            n.fade_back = None;
            let base = n.base;
            n.fade_to(base, back, now);
        }
        match appear {
            Some(&appear) => {
                if n.absorb_appear(appear, now) {
                    commands.entity(root).try_remove::<UnitAppearFade>();
                }
            }
            // The fade went before it went live (a `Reattached` rebuild spawns steady): the held
            // zero lifts to the settled alpha.
            None if n.waiting_appear => n.settle_appear(),
            None => {}
        }
        let alpha = if n.waiting_appear { 0.0 } else { n.tick(now) };
        // One `afd` line per change of a unit's composed alpha: the frame clock beside the value.
        if benilla_assets::trace::enabled_for("afd") && declared.is_none_or(|d| d.0 != alpha) {
            benilla_assets::trace::line("afd", &format!("{root:?} {now:.3} {alpha:.4}"));
        }
        // Declared to the engine's composed model alpha (`model_fade::ModelFade`) before the
        // settled-opaque early-out, so the ramp's arrival at 1.0 is declared too.
        if !hosted.contains(&root) && declared.is_none_or(|d| d.0 != alpha) {
            commands
                .entity(root)
                .insert(benilla_world::model_fade::ModelFade(alpha));
        }
        // The unit's alpha goes on its mount's model, whose particles and ribbons read it; a
        // body-only alpha writes the rider's own model and the mount keeps its last (`0x71ac39`).
        if let Some(m) = mount.filter(|_| !n.body_only) {
            if mount_fades.get(m.0).map_or(true, |d| d.0 != alpha) {
                commands
                    .entity(m.0)
                    .try_insert(benilla_world::model_fade::ModelFade(alpha));
            }
        }
        if n.flash.is_none() && n.fade_back.is_none() {
            continue;
        }
        let rgb = n.flash.and_then(|f| f.color(now));
        if rgb != n.flash_rgb {
            n.flash_rgb = rgb;
        }
        if rgb.is_none() && n.flash.is_some() {
            n.flash = None;
        }
    }
}

#[cfg(test)]
mod tests;
