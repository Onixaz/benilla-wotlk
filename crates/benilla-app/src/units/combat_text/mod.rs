//! Floating combat text, the reference's WORLDTEXTSTRING engine.
//!
//! A handler picks a category 0-10 and submits a string over the recipient. The text is
//! world-anchored: the unit's overhead anchor is snapshotted at spawn (slot 18, else
//! `feet + scale × bbox_z × 1.25`), moved `z − 1/3`, and re-projected every frame, rising and
//! fading per its row. Numbers are bare `"%d"`, misses localized words; at most 4 texts per unit, a
//! hard drop. Damage over yourself is suppressed at the emitters (Gate A, `0x71f990`/`0x722340`);
//! the XP emitter (category 4) is self-anchored and skips it. Your own heals float green
//! (`0x722440`).
//!
//! Colour: the emitters key `B` (no spell record, or `AttributesEx3` bit 15, the sign of byte
//! `SpellRec+0x25`) and `K` (the `0x7190a0` source class). Under the `CombatDamage` master, self
//! melee is white, self spell gold `0xFFFFDE00`, pet melee orange `0xFFFF8400` (`PetMeleeDamage`),
//! pet spell gold (`PetSpellDamage`), and any other source floats nothing. Crit does not recolour
//! and there is no school colour. Bit 15 is [`melee_styled`]'s (vmangos
//! `SPELL_ATTR_EX3_NORMAL_RANGED_ATTACK`), set on exactly 8 rows of the real DBC, the basic ranged
//! shots, so a Throw or Auto Shot floats white off `SMSG_SPELLNONMELEEDAMAGELOG`. The word emitter
//! runs the same law and gates, so a spell's miss word is gold like its number.
//!
//! A travelling spell's word waits for the projectile: `SMSG_SPELL_GO`'s inline emit is skipped
//! when `Spell.dbc` Speed is nonzero, and the arrival calls the same emitter (`0x702fc0`).
//!
//! The rise is added to world z before projection; the block is h-centred with its bottom at the
//! projected point and clamped on-screen, but a point the projector rejects destroys the text and
//! frees its slot. The size is constant with distance, `round_half_away(v × √(W²+H²))`
//! ([`text_px`]): at 1024×768 a number is 23 px, a crit settles at 35 and pops to ~70. The face is
//! [`DamageTextFont`], created with flags 0: no outline.
//!
//! The fade replaces the colour's alpha byte every tick, so the table's packed alpha never renders.
//! The shadow is black, offset per axis by the viewport fraction, drawn down-right before the text,
//! its alpha capped to the text's.
//!
//! Each frame every live string claims bucket 1 of the shared SmartScreenRect solver
//! ([`crate::ui_host::smart_rect`]), each unit's slots walked descending: the newest number seats
//! first and the older one moves, re-derived every frame.
//!
//! The combat-log and spell handlers feed the spawns; the quads append to [`UiQuads`] after the
//! script extract ([`crate::ui_host::pass::UiQuadAppend`]).

mod law;

/// Re-exported for the emitter arms' tests; live code gets it through [`damage_color`].
#[cfg(test)]
pub(crate) use law::COLOR_SPELL_GOLD;
use law::{
    argb, claimed_box_px, fade_alpha, melee_text, scale_value, shadow_offset_px, text_px,
    CATEGORIES,
};
pub(crate) use law::{
    damage_color, melee_styled, miss_word, DamageSource, DamageTextGates, COLOR_MECHANIC,
    COLOR_PET_MELEE_ORANGE,
};

use bevy::prelude::*;

use benilla_ui::script::{JustifyH, JustifyV, Outline};

use crate::ui_host::pass::{overlay_z, UiQuadAppend, UiQuads};
use crate::ui_host::text::{layout_text_quads, Justify, UiFontAtlas};
use crate::units::entities::{overhead_anchor, BoneAttach, OverheadFallback};
use benilla_ui::text::layout::FontSpec;
use benilla_world::view::WorldCamera;

/// Spawn one floating text over `anchor`. The producer applies Gate A, so a spawn here shows
/// unless the cap drops it.
#[derive(Message)]
pub(crate) struct CombatTextSpawn {
    pub(crate) anchor: Entity,
    pub(crate) text: String,
    /// Config category 0-10 ([`CATEGORIES`]).
    pub(crate) category: u8,
    /// The emitter override ([`damage_color`]); `None` is the row's default.
    pub(crate) color: Option<u32>,
}

/// One live WORLDTEXTSTRING. `pos` is a spawn-time snapshot, so a unit that walks away leaves its
/// numbers behind; `anchor` is kept for the per-unit cap.
struct WorldText {
    anchor: Entity,
    pos: Vec3,
    born: f64,
    text: String,
    category: u8,
    /// Resolved at spawn: the emitter override, else the category row's default.
    color: u32,
    /// The unit slot, 0-3, first free; seats walk slots descending.
    slot: u8,
}

/// The live texts of all units, pooled; the per-anchor slot check stands in for per-unit arrays.
#[derive(Resource, Default)]
pub(crate) struct WorldTexts(Vec<WorldText>);

/// The face of the floating numbers: the Lua global `DAMAGE_TEXT_FONT`, resolved once per world
/// session. The reference reads its value once, through its global-string lookup, a plain
/// `lua_gettable`. The read runs in the world-entry load after the UI load, so after `Fonts.xml`
/// and every non-LoadOnDemand addon's `ADDON_LOADED`, where addons assign it. The handle has one
/// writer and `/reloadui` does not re-run the read, so a later assignment lands at the next world
/// entry. `None` draws in the default face; the reference has no fallback face and draws nothing.
#[derive(Resource, Default)]
pub(crate) struct DamageTextFont(pub(crate) Option<String>);

/// Read `DAMAGE_TEXT_FONT` at the tail of the world-entry UI load (`0x7e7bb0`). The global-string
/// lookup takes a string or number and leaves `""` otherwise, which the font factory rejects; empty
/// is `None`.
pub(crate) fn read_damage_text_font(script: &benilla_ui::script::UiScript) -> DamageTextFont {
    let value: Option<String> = script.lua().globals().get("DAMAGE_TEXT_FONT").ok();
    DamageTextFont(value.filter(|v| !v.is_empty()))
}

/// The client's per-unit slot count (`PLAYERNAMEDESC` +0x20..+0x2c): a 5th concurrent text over
/// one unit is dropped outright.
const MAX_PER_UNIT: usize = 4;

/// World text draws beneath all UI, as the reference draws it in the world scene: the append
/// lane's bottom band ([`crate::ui_host::pass::overlay_z`]).
const Z_WORLD_TEXT: u64 = overlay_z::WORLD_TEXT;

/// The first free of the unit's 4 slots; `None` is a hard drop, no eviction. The slot is also the
/// seat-order key.
fn free_slot(texts: &[WorldText], anchor: Entity) -> Option<u8> {
    (0..MAX_PER_UNIT as u8).find(|s| !texts.iter().any(|t| t.anchor == anchor && t.slot == *s))
}

/// The text's buffer: 64 bytes with the terminator (`0x7e6dc0` copies with length `0x40`), cut
/// back to a whole character.
const TEXT_MAX: usize = 63;

fn capped(text: &str) -> &str {
    let mut end = text.len().min(TEXT_MAX);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The per-frame engine: admit spawns, expire the dead and project the living into quads appended
/// to [`UiQuads`]. The [`UiQuadAppend`] set keeps the mesh rebuild from landing between the
/// script's replace and this append.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn float_combat_text(
    mut spawns: MessageReader<CombatTextSpawn>,
    mut texts: ResMut<WorldTexts>,
    time: Res<Time>,
    transforms: Query<&Transform, crate::ui_host::portrait::NotBooth>,
    // This frame's Transform, not last frame's GlobalTransform, so the text does not
    // lag a moving camera; the world camera is a root entity, so `GlobalTransform::from` is exact.
    camera: Query<(&Camera, &Transform), (With<WorldCamera>, crate::ui_host::portrait::NotBooth)>,
    view: Res<benilla_world::camera_step::WorldViewRect>,
    mut atlas: Option<ResMut<UiFontAtlas>>,
    mut quads: ResMut<UiQuads>,
    // The overhead anchor: the PlayerName attachment, else the bbox fallback.
    anchors: Query<&BoneAttach>,
    poses: Query<&benilla_world::rig_anim::RigPose>,
    fallbacks: Query<&OverheadFallback>,
    globals: Query<&GlobalTransform>,
    mounts: Query<(), With<crate::units::entities::mount::MountChild>>,
    // Claim bucket 1, rebuilt every pass; plates own bucket 0.
    mut bucket: Local<crate::ui_host::smart_rect::SmartBucket>,
    // Absent in a bare test world, which draws the default face.
    font: Option<Res<DamageTextFont>>,
    // The camera's distance and target; absent in a bare test world, which is third person.
    (rig, subject, body): (
        Option<Res<crate::player::CameraControl>>,
        Option<Res<crate::player::ViewSubject>>,
        Query<Entity, With<benilla_session::net::Embodied>>,
    ),
) {
    let now = time.elapsed_secs_f64();
    // Headless there is no camera: spawns and expiry run, nothing draws.
    let cam = camera
        .single()
        .ok()
        .map(|(c, pose)| (c, GlobalTransform::from(*pose)));
    let rect = cam.as_ref().and_then(|(c, _)| view.on(c));
    // The camera's target (`[cam+0x88]`) while in first person: no text is created over it
    // (`0x7e6049`-`0x7e6063`), and a live one is dropped (`0x7e51da`-`0x7e5214`).
    let first_person =
        rig.filter(|r| r.in_first_person())
            .and_then(|_| match subject.and_then(|s| s.remote) {
                Some(remote) => Some(remote.entity),
                None => body.single().ok(),
            });
    for spawn in spawns.read() {
        // Category 10 (threat update, `0x71929c` -> `0x7e5100` -> `0x7e50a0`) deletes any prior
        // category-10 text on the same unit before allocating its slot.
        if spawn.category == 10 {
            texts
                .0
                .retain(|t| !(t.anchor == spawn.anchor && t.category == 10));
        }
        if first_person == Some(spawn.anchor) {
            continue;
        }
        let Some(slot) = free_slot(&texts.0, spawn.anchor) else {
            continue; // the 4-slot hard drop
        };
        if benilla_assets::trace::enabled_for("wtx") {
            let line = format!(
                "{:?} cat={} color={:#010x} {:?}",
                spawn.anchor,
                spawn.category,
                spawn.color.unwrap_or_else(|| CATEGORIES
                    .get(usize::from(spawn.category))
                    .map_or(0, |c| c.color)),
                spawn.text
            );
            benilla_assets::trace::line("wtx", &line);
        }
        let Ok(tf) = transforms.get(spawn.anchor) else {
            continue; // anchor despawned before the spawn landed
        };
        // The spawn snapshot: the overhead anchor, then `z − 1/3`.
        let overhead = overhead_anchor(
            spawn.anchor,
            tf,
            &anchors,
            &poses,
            &fallbacks,
            &globals,
            &mounts,
        );
        debug!(
            "fct: \"{}\" (cat {}) over {:?}",
            spawn.text, spawn.category, spawn.anchor
        );
        if benilla_assets::trace::enabled() {
            let via_attach = anchors.get(spawn.anchor).is_ok_and(|a| {
                a.points
                    .contains_key(&crate::units::entities::ATTACH_OVERHEAD)
            });
            benilla_assets::trace::line(
                "fct",
                &format!(
                    "spawn \"{}\" cat={} anchor={:?} pos=({:.3},{:.3},{:.3}) attach18={}",
                    spawn.text,
                    spawn.category,
                    spawn.anchor,
                    overhead.x,
                    overhead.y,
                    overhead.z,
                    via_attach
                ),
            );
        }
        let pos = overhead - Vec3::Y / 3.0;
        texts.0.push(WorldText {
            anchor: spawn.anchor,
            pos,
            born: now,
            text: capped(&spawn.text).to_owned(),
            category: spawn.category,
            color: spawn
                .color
                .unwrap_or(CATEGORIES[spawn.category as usize].color),
            slot,
        });
    }
    texts.0.retain(|t| {
        first_person != Some(t.anchor)
            && ((now - t.born) * 1000.0) < CATEGORIES[t.category as usize].dur_ms as f64
    });
    if texts.0.is_empty() {
        return;
    }
    let (Some((cam, cam_tf)), Some(atlas)) = (cam, atlas.as_mut()) else {
        return; // headless or pre-world: age, draw nothing
    };
    let Some(rect) = rect else {
        return;
    };
    // Each text asks the world frame for its rect first (`0x7e71c8`), and one with none refuses it
    // (`0x7e71cf`) and has it deleted (`0x7e5214`).
    if !rect.is_laid() {
        texts.0.clear();
        return;
    }
    // The whole screen sizes and bounds the text, whatever the world frame's rect.
    let viewport = rect.window();
    if viewport.min_element() <= 0.0 {
        return; // no window to draw in, which refuses none
    }
    // The per-frame reset, then seats per unit in creation order (the anchor id here), slots
    // descending: the newest number seats first, the older is pushed.
    bucket.clear();
    let mut order: Vec<usize> = (0..texts.0.len()).collect();
    order.sort_by_key(|&i| (texts.0[i].anchor, std::cmp::Reverse(texts.0[i].slot)));
    // A rejected anchor destroys the text and frees its slot; reaped after the walk, which holds
    // the list.
    let mut culled: Vec<usize> = Vec::new();
    for i in order {
        let t = &texts.0[i];
        let cat = &CATEGORIES[t.category as usize];
        let elapsed_ms = ((now - t.born) * 1000.0) as f32;
        let life = elapsed_ms / cat.dur_ms;
        // The rise, the distance by the share of the life lived (`0x7e6590`), enters world z before
        // projection.
        let world = t.pos + Vec3::Y * (cat.rise * life);
        // Refused behind the camera or off the world frame's sides alone (`0x7e7208`, `0x7e7210`);
        // above or below, the seat's bounds take it (`0x7e7292`-`0x7e72ea`).
        let on_screen = rect.project(cam, &cam_tf, world).filter(|p| rect.spans(*p));
        let Some(screen) = on_screen else {
            culled.push(i);
            continue;
        };
        // Constant with distance: the worldtext path has no depth term.
        let size_value = scale_value(t.category, life);
        let target_px = text_px(size_value, viewport);
        // Deviation: the reference stretches a raster of at most 32 px; each whole-pixel size is
        // rasterized here, so the crit pop stays crisp.
        let mut e = atlas.lock();
        let mut glyphs = layout_text_quads(
            &mut e,
            &t.text,
            Rect::from_center_size(screen, Vec2::ZERO),
            argb(t.color),
            Justify {
                h: JustifyH::Center,
                v: JustifyV::Middle,
            },
            Z_WORLD_TEXT,
            FontSpec {
                // The bound face, not a hardcoded Friz: an addon's assignment is what draws.
                path: font.as_ref().and_then(|f| f.0.as_deref()),
                height: Some(target_px),
                outline: Outline::None,
                alpha_gradient: None,
                spacing: 0.0,
                wrap: benilla_ui::script::TextWrap::default(),
            },
            // A world overlay with its own seat; the UI grid does not apply.
            crate::ui_host::text::TextSeat::Exact,
        );
        drop(e);
        let (alpha_text, alpha_shadow) = fade_alpha(cat, elapsed_ms);
        let mut bounds: Option<Rect> = None;
        for q in &mut glyphs {
            // The fade replaces the alpha byte, never multiplies it.
            q.color[3] = f32::from(alpha_text) / 255.0;
            bounds = Some(bounds.map_or(q.rect, |b| b.union(q.rect)));
        }
        // The seat: clamp the centre inside the window across (`0x7e7246`-`0x7e7289`) and up
        // (`0x7e7292`-`0x7e72ea`), claim through bucket 1
        // ([`crate::ui_host::smart_rect`]), and put the ink h-centred with its bottom at the solved
        // centre. The string is created bottom-justified, so the ink rises above the point the
        // claimed rect brackets.
        if let Some(b) = bounds {
            // Claimed box: 1/G48 taller and 1/G44 wider than the glyphs ([`claimed_box_px`]).
            let claim = claimed_box_px(b.width(), size_value, viewport);
            let (hw, hh) = (claim.x * 0.5, claim.y * 0.5);
            let cx = screen
                .x
                .clamp(hw.min(viewport.x - hw), (viewport.x - hw).max(hw));
            let cy = screen
                .y
                .clamp(hh.min(viewport.y - hh), (viewport.y - hh).max(hh));
            let desired = Rect::new(cx - hw, cy - hh, cx + hw, cy + hh);
            let solved = bucket.resolve(desired, viewport);
            bucket.claim(solved);
            let target = (solved.min + solved.max) * 0.5;
            let shift = target - Vec2::new((b.min.x + b.max.x) * 0.5, b.max.y);
            if shift != Vec2::ZERO {
                for q in &mut glyphs {
                    q.rect = Rect {
                        min: q.rect.min + shift,
                        max: q.rect.max + shift,
                    };
                }
            }
        }
        // The shadow: black, the fade's shadow lane. Pushed first so the stable z-sort keeps it
        // behind the fill, as the reference draws shadow before main.
        if alpha_shadow > 0 {
            let off = shadow_offset_px(viewport);
            quads.overlays.extend(glyphs.iter().map(|q| {
                let mut s = q.clone();
                s.rect = Rect {
                    min: q.rect.min + off,
                    max: q.rect.max + off,
                };
                s.color = [0.0, 0.0, 0.0, f32::from(alpha_shadow) / 255.0];
                s
            }));
        }
        quads.overlays.append(&mut glyphs);
    }
    // Freeing the slot is the point: an unseen number would otherwise hold one of the unit's 4.
    drop_indices(&mut texts.0, culled);
}

/// Remove `idx` (in any order, no duplicates) from `v`, keeping the rest in order.
fn drop_indices<T>(v: &mut Vec<T>, mut idx: Vec<usize>) {
    if idx.is_empty() {
        return;
    }
    idx.sort_unstable();
    let mut i = 0;
    v.retain(|_| {
        let keep = idx.binary_search(&i).is_err();
        i += 1;
        keep
    });
}

/// `CharmedBy`, else `CreatedBy`, when set (`0x4f5f20`).
fn charmer_or_creator(store: &benilla_session::net::ObjectStore) -> Option<u64> {
    let set = |g: Option<u64>| g.filter(|&g| g != 0);
    set(store.0.unit_charmed_by()).or_else(|| set(store.0.unit_created_by()))
}

/// The active-player ownership test (`0x7190a0`), the source class `K`: the player, or a unit whose
/// charmer or creator, or whose owner's, is the player; `None` floats nothing.
pub(crate) fn owned_by_active_player<'a>(
    source: u64,
    me: Option<u64>,
    store_of: impl Fn(u64) -> Option<&'a benilla_session::net::ObjectStore>,
) -> Option<DamageSource> {
    let me = me?;
    if source == me {
        return Some(DamageSource::Player);
    }
    let owner = store_of(source)
        .filter(|s| s.is_unit())
        .and_then(charmer_or_creator)?;
    let up = store_of(owner).and_then(charmer_or_creator);
    (owner == me || up == Some(me)).then_some(DamageSource::Pet)
}

/// The melee number or word, floated on [`SwingImpact`], the swing's impact keyframe, so it lands
/// with the blow. Gate A and `K` apply.
fn melee_impact_text(
    mut impacts: MessageReader<crate::units::creature_anim::SwingImpact>,
    self_player: Query<(), With<benilla_session::net::SelfPlayer>>,
    self_guid: Res<benilla_session::net::SelfGuid>,
    index: Res<benilla_session::net::GuidIndex>,
    guids: Query<&benilla_session::net::Guid>,
    stores: Query<&benilla_session::net::ObjectStore>,
    gates: Res<DamageTextGates>,
    script: Option<NonSend<benilla_ui::script::UiScript>>,
    mut text: MessageWriter<CombatTextSpawn>,
) {
    let store_of = |g: u64| index.0.get(&g).and_then(|&e| stores.get(e).ok());
    for crate::units::creature_anim::SwingImpact { swing: s, .. } in impacts.read() {
        // First of all: a swing the display verdict hides floats nothing; the flinch, blood and
        // sounds still fire.
        if !s.displayed {
            continue;
        }
        let Some(victim) = s.victim else { continue };
        if self_player.contains(victim) {
            continue; // Gate A: never over your own head
        }
        let Some(source) = guids
            .get(s.attacker)
            .ok()
            .and_then(|g| owned_by_active_player(g.0, self_guid.0, store_of))
        else {
            continue; // K = other: never drawn
        };
        let Some(color) = damage_color(*gates, source, true) else {
            continue; // the CombatDamage and PetMeleeDamage gates
        };
        let words = script.as_deref();
        if let Some((category, body)) = melee_text(s.hit_info, s.victim_state, s.damage, words) {
            text.write(CombatTextSpawn {
                anchor: victim,
                text: body,
                category,
                color,
            });
        }
    }
}

/// Registers the spawn message, the pool, and the per-frame engine (after the script extract,
/// inside the append window the mesh rebuild waits on).
pub(crate) struct CombatTextPlugin;

/// The floating-text gates' change callback: the damage rows and the mechanic rows.
pub(crate) fn on_cvar(
    ev: On<crate::runtime::cvars::CvarChanged>,
    mut gates: ResMut<DamageTextGates>,
) {
    match ev.key().as_str() {
        "combatdamage" => gates.combat_damage = ev.flag(),
        "petmeleedamage" => gates.pet_melee = ev.flag(),
        "petspelldamage" => gates.pet_spell = ev.flag(),
        "combatlogperiodicspells" => gates.periodic = ev.flag(),
        "combathealing" => gates.healing = ev.flag(),
        // `0x74da1d`: the all row needs an int value above 0, the other two any nonzero one.
        "fctallspellmechanics" => gates.all_mechanics = ev.num() >= 1.0,
        "fctspellmechanics" => gates.mechanics = ev.flag(),
        "fctspellmechanicsother" => gates.mechanics_other = ev.flag(),
        _ => {}
    }
}

impl Plugin for CombatTextPlugin {
    fn build(&self, app: &mut App) {
        // The Update append window ([`UiQuadAppend`]), after the camera controller.
        app.add_observer(on_cvar);
        app.init_resource::<WorldTexts>()
            .init_resource::<DamageTextFont>()
            .init_resource::<DamageTextGates>()
            .add_message::<CombatTextSpawn>()
            .add_systems(
                PostUpdate,
                // The world text render (`0x7e5140` at `0x4fb042`), the lane's bottom band, ahead of
                // the bubbles' band.
                (melee_impact_text, float_combat_text)
                    .chain()
                    .before(crate::units::chat_bubble::BubbleSet)
                    .in_set(UiQuadAppend),
            );
    }
}

#[cfg(test)]
mod tests {
    /// A text keeps its first 63 bytes (`0x7e6dc0`), never half a character.
    #[test]
    fn a_text_is_cut_to_its_buffer() {
        let long = "a".repeat(70);
        assert_eq!(super::capped(&long).len(), 63);
        let wide = format!("{}é", "a".repeat(62));
        assert_eq!(super::capped(&wide), "a".repeat(62));
        assert_eq!(super::capped("HK: Knight"), "HK: Knight");
    }

    use super::law::COLOR_SPELL_GOLD;
    use super::*;

    /// A swing that misses floats `COMBAT_TEXT_MISS` as the VM holds it at the impact; an empty or
    /// absent one, or no VM, floats nothing.
    #[test]
    fn a_melee_miss_floats_the_global_of_its_outcome() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.insert_resource(benilla_session::net::SelfGuid(Some(1)))
            .init_resource::<benilla_session::net::GuidIndex>()
            .init_resource::<DamageTextGates>()
            .add_message::<crate::units::creature_anim::SwingImpact>()
            .add_message::<CombatTextSpawn>();
        let attacker = app.world_mut().spawn(benilla_session::net::Guid(1)).id();
        let victim = app.world_mut().spawn_empty().id();
        let words = |app: &mut App| {
            app.world_mut()
                .write_message(crate::units::creature_anim::SwingImpact {
                    swing: crate::units::creature_anim::SwingMessage {
                        attacker,
                        victim: Some(victim),
                        hit_info: 0x10,
                        victim_state: 0,
                        damage: 0,
                        blocked: 0,
                        displayed: true,
                        school: 1,
                        seq: 0,
                    },
                    text_only: false,
                    natural: None,
                    pos: None,
                });
            app.world_mut().run_system_once(melee_impact_text).unwrap();
            let words: Vec<String> = app
                .world_mut()
                .resource_mut::<Messages<CombatTextSpawn>>()
                .drain()
                .map(|s| s.text)
                .collect();
            app.world_mut()
                .resource_mut::<Messages<crate::units::creature_anim::SwingImpact>>()
                .clear();
            words
        };
        assert_eq!(words(&mut app), [""; 0], "no VM");
        let script = benilla_ui::script::UiScript::new().unwrap();
        script.run("COMBAT_TEXT_MISS = 'Verfehlt'").unwrap();
        app.insert_non_send_resource(script);
        assert_eq!(words(&mut app), ["Verfehlt"]);
        for chunk in ["COMBAT_TEXT_MISS = ''", "COMBAT_TEXT_MISS = nil"] {
            app.world()
                .non_send_resource::<benilla_ui::script::UiScript>()
                .run(chunk)
                .unwrap();
            assert_eq!(words(&mut app), [""; 0], "{chunk}");
        }
    }

    /// Headless, and with no attachment on the bare entities the anchor is the feet, so the
    /// snapshot is exactly `z − 1/3`.
    #[test]
    fn cap_is_four_per_unit_hard_drop() {
        let mut app = App::new();
        app.add_plugins(bevy::time::TimePlugin);
        app.init_resource::<UiQuads>();
        app.init_resource::<WorldTexts>();
        app.init_resource::<benilla_world::camera_step::WorldViewRect>();
        app.add_message::<CombatTextSpawn>();
        app.add_systems(Update, float_combat_text);
        let unit = app.world_mut().spawn(Transform::default()).id();
        let other = app.world_mut().spawn(Transform::default()).id();
        for i in 0..6 {
            app.world_mut().write_message(CombatTextSpawn {
                anchor: unit,
                text: format!("{i}"),
                category: 0,
                color: None,
            });
        }
        app.world_mut().write_message(CombatTextSpawn {
            anchor: other,
            text: "7".into(),
            category: 0,
            color: Some(COLOR_SPELL_GOLD),
        });
        app.update();
        let texts = app.world().resource::<WorldTexts>();
        assert_eq!(
            texts.0.iter().filter(|t| t.anchor == unit).count(),
            MAX_PER_UNIT,
            "the 5th and 6th spawns are hard-dropped"
        );
        assert_eq!(texts.0.iter().filter(|t| t.anchor == other).count(), 1);
        assert!((texts.0[0].pos.y - (-1.0 / 3.0)).abs() < 1e-6, "z − 1/3");
        // No override takes the row default; an override rides through.
        assert_eq!(texts.0[0].color, 0xFFFF_FFFF);
        let gold = texts.0.iter().find(|t| t.anchor == other).unwrap();
        assert_eq!(gold.color, COLOR_SPELL_GOLD);
    }

    /// The first-person drop (`0x7e6030`, `0x7e5170`) is over the camera's target alone: our body,
    /// or the far-sight or possessed unit in its place.
    #[test]
    fn first_person_drops_the_text_over_the_cameras_target() {
        use crate::player::{CameraControl, RemoteView, ViewSubject};
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_message::<CombatTextSpawn>()
            .init_resource::<WorldTexts>()
            .init_resource::<UiQuads>()
            .init_resource::<ViewSubject>()
            .init_resource::<benilla_world::camera_step::WorldViewRect>()
            .insert_resource(CameraControl::at_distance_for_test(1.8315))
            .add_systems(Update, float_combat_text);
        let me = app
            .world_mut()
            .spawn((Transform::default(), benilla_session::net::Embodied))
            .id();
        let other = app.world_mut().spawn(Transform::default()).id();
        let float_both = |app: &mut App| {
            for anchor in [me, other] {
                app.world_mut().write_message(CombatTextSpawn {
                    anchor,
                    text: "7".into(),
                    category: 4,
                    color: None,
                });
            }
            app.update();
        };
        let over = |app: &App, unit: Entity| {
            let texts = &app.world().resource::<WorldTexts>().0;
            texts.iter().filter(|t| t.anchor == unit).count()
        };

        // The compare is strict: 1.8315 yd is third person.
        float_both(&mut app);
        assert_eq!((over(&app, me), over(&app, other)), (1, 1));

        // Zoomed in: the live text over us goes with the new one, the other unit's stay.
        app.insert_resource(CameraControl::at_distance_for_test(1.8));
        app.update();
        assert_eq!((over(&app, me), over(&app, other)), (0, 1));
        float_both(&mut app);
        assert_eq!((over(&app, me), over(&app, other)), (0, 2));

        // The camera on the other unit: its text is dropped, ours floats.
        app.world_mut().resource_mut::<ViewSubject>().remote = Some(RemoteView {
            entity: other,
            feet: Vec3::ZERO,
            facing: 0.0,
        });
        float_both(&mut app);
        assert_eq!((over(&app, me), over(&app, other)), (1, 0));
    }

    /// The cull's walk collects indices unsorted, against the list before removal.
    #[test]
    fn drop_indices_takes_exactly_those() {
        let mut v = vec!["a", "b", "c", "d", "e"];
        drop_indices(&mut v, vec![3, 0, 1]); // unsorted, as the seat walk produces them
        assert_eq!(v, ["c", "e"]);
        drop_indices(&mut v, vec![]);
        assert_eq!(v, ["c", "e"], "no culls, no change");
        drop_indices(&mut v, vec![1]);
        assert_eq!(v, ["c"]);
        drop_indices(&mut v, vec![0]);
        assert!(v.is_empty());
    }

    /// `0x74da1d`: `fctAllSpellMechanics` opens on an int value above 0, so `-1` keeps it shut,
    /// while `fctSpellMechanics` opens on any nonzero one.
    #[test]
    fn the_all_mechanics_row_needs_a_positive_value() {
        let mut app = App::new();
        app.init_resource::<DamageTextGates>().add_observer(on_cvar);
        let mut set = |name: &str, new: &str| {
            app.world_mut().trigger(crate::runtime::cvars::CvarChanged {
                name: name.into(),
                old: "0".into(),
                new: new.into(),
                from_vm: false,
            });
            *app.world().resource::<DamageTextGates>()
        };
        assert!(set("fctAllSpellMechanics", "1").all_mechanics);
        assert!(!set("fctAllSpellMechanics", "-1").all_mechanics);
        assert!(set("fctSpellMechanics", "-1").mechanics);
    }

    /// `#690` (`0x71929c` -> `0x7e5100` -> `0x7e50a0`): category 10 uses row colour `0xFFFF_9900`
    /// and replaces any prior category 10 text on the same unit even when all 4 slots are occupied.
    #[test]
    fn category_ten_replaces_prior_threat_text_in_place() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_message::<CombatTextSpawn>()
            .init_resource::<WorldTexts>()
            .init_resource::<UiQuads>()
            .init_resource::<benilla_world::camera_step::WorldViewRect>()
            .add_systems(Update, float_combat_text);
        let unit = app.world_mut().spawn(Transform::default()).id();
        // Fill all 4 slots: 3 damage lines + 1 category-10 threat line.
        for i in 0..3 {
            app.world_mut().write_message(CombatTextSpawn {
                anchor: unit,
                text: format!("{i}"),
                category: 0,
                color: None,
            });
        }
        app.world_mut().write_message(CombatTextSpawn {
            anchor: unit,
            text: "High Threat".into(),
            category: 10,
            color: None,
        });
        app.update();
        assert_eq!(app.world().resource::<WorldTexts>().0.len(), MAX_PER_UNIT);

        // A second category-10 threat line replaces the prior category-10 line rather than dropping.
        app.world_mut().write_message(CombatTextSpawn {
            anchor: unit,
            text: "Pulling Aggro!".into(),
            category: 10,
            color: None,
        });
        app.update();
        let texts = &app.world().resource::<WorldTexts>().0;
        assert_eq!(texts.len(), MAX_PER_UNIT);
        let cat10: Vec<_> = texts.iter().filter(|t| t.category == 10).collect();
        assert_eq!(cat10.len(), 1);
        assert_eq!(cat10[0].text, "Pulling Aggro!");
        assert_eq!(cat10[0].color, 0xFFFF_9900);
    }
}
