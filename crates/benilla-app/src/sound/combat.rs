//! Melee combat audio. `SMSG_ATTACKERSTATEUPDATE` arrives as a [`SwingMessage`], then the attack
//! clip's M2 events fire mid-swing through [`AnimSoundEvent`] and [`SwingImpact`].
//!
//! - Exertion, the attacker's vocal: packet-driven at swing start, only when victimState is
//!   nonzero, crit bit as class, rolled unless a crit.
//! - `$CSS`, the whoosh: `WeaponSwingSounds2` by weapon weight ([`swing_weight`]), silent for the
//!   states that [`whiffed`].
//! - Contact, at the `$AH0-3`/`$CAH` crossing ([`SwingImpact`]): first the natural weapon's
//!   `CustomAttack[n]` column on an `$AHn` (`0x7562ec`), then the weapon's impact for the victim's
//!   slot (`0x755df5`), each only for a round with damage, or else the miss sound
//!   ([`feedback_misses`]), then the victim dispatch (the parry or block clang, the deflect and
//!   absorb stubs, the injury vocal). A victim that refuses the flinch takes that dispatch at most
//!   once in 3000-4999 ms, on one clock (`0xca1600`).
//! - A hit key with no round waiting ([`UnansweredHit`]): a player's cast strikes (`0x7563f1`), any
//!   other unit exerts itself, neither rolled nor muted (`0x756415`).
//!
//! Metal vs wood is `Material.dbc`'s `Flags & 1` throughout. A `text_only` flush plays the hit
//! feedback alone, the hit or miss sound (`0x755a60`). `$CPP` and `$CST` are not audio.

use std::time::Duration;

use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;

use benilla_formats::{impact_slot, WeaponImpactCatalog};

use crate::units::creature_anim::{
    refuses_wound_anim, AnimDriver, AnimSoundEvent, SpellClang, StrikeSounds, SwingImpact,
    SwingMessage, UnansweredHit, Wielded,
};
use crate::units::entities::HeldAttached;
use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_protocol::EntityKind;
use benilla_session::net::{ActiveMover, NetEntity, SelfPlayer};
use benilla_world::schedule::WorldStage;

use super::anim_events::strike_play;
use super::creature::{own_vocal, vocal_point, Voices};
use super::kit::{
    bark_chance_pass, object_sound_playing, play_kit_ext, Bus, KitRef, PlayExtras, Priority,
    SoundCategory, SoundKits, Volume, EXERTION_CHANCE_CREATURE, EXERTION_CHANCE_PLAYER,
    INJURY_CHANCE_CREATURE, INJURY_CHANCE_PLAYER,
};
use super::{AudioListener, SoundConfig, SoundOutput};

// The `HitInfo` bits the victim round `0x755e40` reads for the vocal.
const HITINFO_AFFECTS_VICTIM: u32 = benilla_protocol::messages::hit_info::AFFECTS_VICTIM;
const HITINFO_MISS: u32 = benilla_protocol::messages::hit_info::MISS;
const HITINFO_CRITICAL: u32 = benilla_protocol::messages::hit_info::CRIT;
const HITINFO_CRUSHING: u32 = benilla_protocol::messages::hit_info::CRUSHING;
const HITINFO_FAKE_DAMAGE: u32 = benilla_protocol::messages::hit_info::FAKE_DAMAGE;
// vmangos `VictimState`.
const VICTIM_DODGE: u32 = 2;
const VICTIM_PARRY: u32 = 3;
const VICTIM_BLOCK: u32 = 5;
const VICTIM_EVADE: u32 = 6;
const VICTIM_IMMUNE: u32 = 7;
const VICTIM_DEFLECT: u32 = 8;

/// `HITINFO_LEFTSWING`, the offhand swing; the reference picks the hand by it
/// (`(hitInfo >> 2) & 1`).
const HITINFO_LEFTSWING: u32 = 0x4;

/// The `(DONOTRENAME)Combat Miss 1H/2H` sounds, cached by name at startup.
const COMBAT_MISS_1H: u32 = 7080;
const COMBAT_MISS_2H: u32 = 7081;

/// The victim dispatch's fixed stub kits, from the same startup name cache, played at the victim
/// two yards up on bus 0 at volume 1.0: deflect (victimState 8) plays
/// `(DONOTRENAME)ShieldWoodImpact`; absorb, resist or immune play `(DONOTRENAME)AbsorbGetHit`.
const DEFLECT_KIT: u32 = 3262;
const ABSORB_KIT: u32 = 3334;

/// The full absorb and resist bits (`0x755e40`): [`ABSORB_KIT`] instead of the wound vocal.
const HITINFO_ABSORB_OR_RESIST: u32 = benilla_protocol::messages::hit_info::FULL_ABSORB
    | benilla_protocol::messages::hit_info::FULL_RESIST;

/// The stub emitters' lift, a constant add as the armor foley's; the generic weapon impact passes
/// its position through unlifted.
const STUB_HEIGHT: f32 = 2.0;

/// `ItemClass` 2, a weapon; any other held item swings in silence.
const ITEM_CLASS_WEAPON: u32 = 2;

/// Weapon subclasses swung two-handed, for the 2H miss sound (`0x714c80`).
const TWO_HANDED: [u32; 8] = [1, 5, 6, 8, 10, 12, 17, 20];
/// The fist subclass, the row a weaponless swing uses.
const UNARMED_SUBCLASS: u32 = 13;

/// `WeaponSwingSounds2.dbc`, the connecting swing's kit by `(weight, critical)`.
#[derive(Resource)]
pub(crate) struct WeaponSwings(pub(crate) benilla_formats::WeaponSwingCatalog);

fn load_weapon_swings(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_weapon_swing_catalog(&mut chain)
    };
    match loaded {
        Ok(cat) => commands.insert_resource(WeaponSwings(cat)),
        Err(e) => warn!("sound: weapon swing sounds failed to load: {e:#}"),
    }
}

#[derive(Resource)]
pub(crate) struct WeaponImpacts(pub(crate) WeaponImpactCatalog);

fn load_weapon_impacts(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_weapon_impact_catalog(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!("sound: {} weapon impact rows", cat.len());
            commands.insert_resource(WeaponImpacts(cat));
        }
        Err(e) => warn!("sound: weapon impacts failed to load: {e:#}"),
    }
}

/// The round each attacker holds, read when its `$CSS` event fires in a later frame.
#[derive(Default)]
struct LastSwing(EntityHashMap<SwingMessage>);

impl LastSwing {
    /// Drops `swing` where its attacker still holds it: a flush (`0x7561c9`) and a hit key
    /// (`0x75646a`) both clear the round, so a later `$CSS` finds none (`0x7566ad`).
    fn end(&mut self, swing: &SwingMessage) {
        if self
            .0
            .get(&swing.attacker)
            .is_some_and(|s| s.seq == swing.seq)
        {
            self.0.remove(&swing.attacker);
        }
    }
}

/// The attacker's swinging weapon (`0x755540`) as its `WeaponImpactSounds` `(subclass, metal)`,
/// unarmed for an empty hand. The subclass is the item's sound override where it has one
/// (`0x4d068a`, `0x4d056a`).
/// `metal` is the item's `Material` with `Flags & 1`, so leather, cloth and the unknown id 0 are
/// non-metal, as is an empty hand.
fn swing_weapon(
    wielded: Option<&Wielded>,
    offhand: bool,
    materials: Option<&benilla_formats::MaterialCatalog>,
) -> (u32, bool) {
    // The reference's weapon reads pass `visFlag = 0`: a disarmed hand swings as unarmed.
    let hand = wielded.and_then(|w| {
        if offhand {
            w.armed_off()
        } else {
            w.armed_main()
        }
    });
    match hand {
        // class 2 = weapon; anything else in hand (held misc) swings as unarmed.
        Some((2, subclass)) => {
            let material = u32::from(wielded.map_or(0, |w| {
                w.materials[usize::from(offhand).min(w.materials.len() - 1)]
            }));
            let sounds_as = wielded.and_then(|w| w.sound_override[usize::from(offhand)]);
            (
                u32::from(sounds_as.unwrap_or(subclass)),
                materials.is_some_and(|m| m.is_metal(material)),
            )
        }
        _ => (UNARMED_SUBCLASS, false),
    }
}

/// The weapon a parry or block sound reads (`0x746578`): none while the weapons are put away
/// (`0x755546`).
fn drawn_weapon<'a>(
    wielded: Option<&'a Wielded>,
    driver: Option<&AnimDriver>,
) -> Option<&'a Wielded> {
    wielded.filter(|_| driver.and_then(|d| d.sheath_state()) != Some(0))
}

/// The weapon the hit sound reads (`0x755df5`): a drawn one whose model also hangs at the swinging
/// hand (`0x75557c`-`0x7555d0`), so a druid in a form hits unarmed.
fn hit_weapon<'a>(
    wielded: Option<&'a Wielded>,
    driver: Option<&AnimDriver>,
    held: Option<&HeldAttached>,
    offhand: bool,
) -> Option<&'a Wielded> {
    drawn_weapon(wielded, driver).filter(|_| held.is_some_and(|h| h.hangs_at_hand(offhand)))
}

/// A creature victim's `WeaponImpactSounds` slot (`[vt+0x90]`): its `CreatureSoundData` column,
/// `>= 4` refused, remapped by `{0, 8, 7, 9}` to flesh, stone, wood, ethereal. A player victim
/// instead presents its chest armor (at the call site), the only route to the chain and plate
/// slots.
fn creature_impact_slot(impact_type: u32) -> usize {
    match impact_type {
        1 => impact_slot::STONE,
        2 => impact_slot::WOOD,
        3 => impact_slot::ETHEREAL,
        _ => impact_slot::FLESH,
    }
}

/// The states silent at `$CSS` (`0x7566b5`-`0x7566cf`): unaffected, dodge and evade; every other
/// outcome plays the swing. This reads no hit flags, and immune and deflect connect.
fn whiffed(victim_state: u32) -> bool {
    matches!(victim_state, 0 | VICTIM_DODGE | VICTIM_EVADE)
}

/// The swinging weapon's weight (`0x746360`): `ItemSubClass.dbc`'s `WeaponSwingSize` (field 9) for
/// a weapon, Light for an empty hand, `None` for a held non-weapon, which plays nothing.
fn swing_weight(
    wielded: Option<&Wielded>,
    offhand: bool,
    sub_classes: &benilla_formats::ItemSubClassCatalog,
) -> Option<u32> {
    // `visFlag = 0`: a disarmed hand takes the empty-hand leg.
    match wielded.and_then(|w| {
        if offhand {
            w.armed_off()
        } else {
            w.armed_main()
        }
    }) {
        None => Some(0),
        Some((class, subclass)) if u32::from(class) == ITEM_CLASS_WEAPON => {
            sub_classes.weapon_swing_size(ITEM_CLASS_WEAPON, u32::from(subclass))
        }
        Some(_) => None,
    }
}

/// Whether a round plays the weapon's hit sound (`0x755a60`): damage or the faked kind, no missed melee spell and no word (`0x755a87`).
fn weapon_hits(swing: &SwingMessage) -> bool {
    swing.displayed
        && (swing.damage > 0 || swing.hit_info & HITINFO_FAKE_DAMAGE != 0)
        && matches!(swing.victim_state, 0 | 1 | 4)
}

/// Whether the hit feedback plays the miss sound (`0x755a60`): a dodge (`0x755b26`), or a round
/// with no damage and no faked kind that no word has ended (`0x755c49`), a full absorb included.
fn feedback_misses(swing: &SwingMessage) -> bool {
    let unhurt = swing.damage == 0 && swing.hit_info & HITINFO_FAKE_DAMAGE == 0;
    let worded = matches!(
        swing.victim_state,
        VICTIM_PARRY | VICTIM_BLOCK | VICTIM_EVADE | VICTIM_IMMUNE | VICTIM_DEFLECT
    );
    swing.displayed && (swing.victim_state == VICTIM_DODGE || (unhurt && !worded))
}

/// Parry or block: the victim's clang ([`defense_clang`]). A block is its amount, not state 5, so a
/// partial one clangs beside the hit sound (`0x755f1c`).
fn defended(swing: &SwingMessage) -> bool {
    swing.victim_state == VICTIM_PARRY || swing.blocked != 0
}

/// The victim's defending item as `(class, material)` (`0x754ef0`): a parry takes the mainhand
/// weapon, the offhand beside a mainhand that is no weapon, and nothing with that hand empty; a
/// block takes the offhand, which must be class 2 or 4.
fn defending_item(wielded: Option<&Wielded>, block: bool) -> Option<(u8, u8)> {
    let w = wielded?;
    // `visFlag = 0`: a disarmed mainhand is an empty one (`0x754f0a`).
    if !block {
        if let (2, _) = w.armed_main()? {
            return Some((2, w.materials[0]));
        }
    }
    let (class, _) = w.armed_off()?;
    matches!(class, 2 | 4).then_some((class, w.materials[1]))
}

/// The clang (`0x4d0540`): the attacker's weapon row, slot by the defending item's class, not the
/// victimState: class 2 the parry pair, class 4 the shield pair, its `Material` picking metal or
/// wood, and nothing in hand the wooden parry; a crit takes the crit column (`0x4d05e0`).
fn defense_clang(
    row: &benilla_formats::WeaponImpactRow,
    item: Option<(u8, u8)>,
    materials: Option<&benilla_formats::MaterialCatalog>,
    crit: bool,
) -> u32 {
    let metal = |m: u8| materials.is_some_and(|c| c.is_metal(u32::from(m)));
    let slot = match item {
        Some((2, m)) if metal(m) => impact_slot::PARRY_METAL,
        Some((2, _)) => impact_slot::PARRY_WOOD,
        Some((4, m)) if metal(m) => impact_slot::SHIELD_METAL,
        Some((4, _)) => impact_slot::SHIELD_WOOD,
        _ => impact_slot::PARRY_WOOD,
    };
    landed_impact(row, slot, crit)
}

/// The generic weapon impact for a landed hit, crit-tiered.
fn landed_impact(row: &benilla_formats::WeaponImpactRow, slot: usize, crit: bool) -> u32 {
    if crit {
        row.crit[slot]
    } else {
        row.impact[slot]
    }
}

/// A unit as the combat sounds see it; the store is for a player victim's chest armor.
type CombatUnit = (
    &'static Transform,
    Option<&'static Wielded>,
    &'static NetEntity,
    Option<&'static benilla_session::net::ObjectStore>,
    // Whose vocal it is ([`own_vocal`]).
    (Has<SelfPlayer>, Has<ActiveMover>),
);

/// A cast's parry or block (`0x755850`): the attacker's drawn mainhand weapon on what the victim
/// parries with, or no weapon on its shield, never the crit column.
fn spell_clang(
    clang: &SpellClang,
    attacker: Option<(&Wielded, Option<&AnimDriver>)>,
    victim: Option<&Wielded>,
    impacts: &WeaponImpactCatalog,
    materials: Option<&benilla_formats::MaterialCatalog>,
) -> u32 {
    let weapon = attacker
        .filter(|(_, driver)| !clang.block && driver.and_then(|d| d.sheath_state()) != Some(0));
    let (subclass, metal) = swing_weapon(weapon.map(|(w, _)| w), false, materials);
    let item = defending_item(victim, clang.block);
    impacts
        .get(subclass, metal)
        .map_or(0, |row| defense_clang(row, item, materials, false))
}

/// The DBC tables the melee sounds read, each optional: a missing one silences its own branch.
#[derive(bevy::ecs::system::SystemParam)]
struct MeleeTables<'w, 's> {
    impacts: Option<Res<'w, WeaponImpacts>>,
    swing_sounds: Option<Res<'w, WeaponSwings>>,
    materials: Option<Res<'w, super::Materials>>,
    /// Owned by the tooltip; the whoosh reads the same rows' weight column.
    sub_classes: Option<Res<'w, crate::windows::items::ItemSubClasses>>,
    voices: Voices<'w, 's>,
    strikes: StrikeSounds<'w, 's>,
}

fn combat_sounds(
    mut swings: MessageReader<SwingMessage>,
    (mut contacts, mut clangs, mut unanswered): (
        MessageReader<SwingImpact>,
        MessageReader<SpellClang>,
        MessageReader<UnansweredHit>,
    ),
    mut events: MessageReader<AnimSoundEvent>,
    mut last: Local<LastSwing>,
    // The clock is one for all victims (`0xca1600`).
    (time, mut wound_clock, names): (
        Res<Time>,
        Local<Option<Duration>>,
        Option<Res<crate::units::names::NameCache>>,
    ),
    (units, drivers, held): (Query<CombatUnit>, Query<&AnimDriver>, Query<&HeldAttached>),
    tables: MeleeTables,
    objects: crate::net::Objects,
    items: Option<Res<crate::items::Items>>,
    net_commands: Res<benilla_session::net::NetCommands>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    // Exertion fires from the packet, at swing start.
    let mut exertions: Vec<(Entity, bool)> = Vec::new();
    for s in swings.read() {
        last.0.insert(s.attacker, *s);
        // Gated on victimState alone, with no victim-health test.
        if s.victim_state != 0 {
            exertions.push((s.attacker, s.hit_info & HITINFO_CRITICAL != 0));
        }
    }
    // Sweep despawned attackers so a long session does not accumulate dead keys.
    if last.0.len() > 128 {
        last.0.retain(|e, _| units.contains(*e));
    }
    let keys =
        !(events.is_empty() && contacts.is_empty() && clangs.is_empty() && unanswered.is_empty());
    if !keys && exertions.is_empty() {
        return;
    }
    let MeleeTables {
        impacts,
        swing_sounds,
        materials,
        sub_classes,
        voices,
        mut strikes,
    } = tables;
    let (Some(impacts), Some(mut kits), Some(assets)) = (impacts, kits, assets) else {
        return;
    };
    let listener = listener.pos;
    // Without `Material.dbc` every weapon is non-metal and every victim flesh, the reference's
    // answers for an unknown material.
    let mats = materials.as_deref().map(|m| &m.0);
    // Whose a melee sound is, for its priority: our character or the active mover, by the play.
    let you = |unit: Option<Entity>| {
        unit.and_then(|u| units.get(u).ok())
            .is_some_and(|(.., (is_you, _))| is_you)
    };
    let moved = |unit: Option<Entity>| {
        unit.and_then(|u| units.get(u).ok())
            .is_some_and(|(.., (_, moved))| moved)
    };
    // Every play carries its voice bus; a kit refused at the bus cap is a silent success.
    let play = |kits: &mut SoundKits,
                out: &mut SoundOutput,
                kit: u32,
                pos: Vec3,
                extras: PlayExtras,
                what: &str| {
        if kit == 0 {
            return;
        }
        if let Err(e) = play_kit_ext(
            kits,
            &assets,
            out,
            &config,
            listener,
            KitRef::Id(kit),
            Some(pos),
            SoundCategory::Sfx,
            extras,
        ) {
            warn!("combat {what} (kit {kit}): {e:#}");
        }
    };

    // `force = 0`, so the class roll applies: class 0 is 70 for a creature and 35 for a player,
    // class 1 (a crit) 100.
    for (attacker, crit) in exertions {
        let Ok((tr, _, net, store, (is_you, moved))) = units.get(attacker) else {
            continue;
        };
        // The `AISOUNDDESC` gate on the attacker: exertion is classes 0/1.
        if net.kind != EntityKind::Player && object_sound_playing(&out, attacker) {
            continue;
        }
        if !crit {
            let threshold = if net.kind == EntityKind::Player {
                EXERTION_CHANCE_PLAYER
            } else {
                EXERTION_CHANCE_CREATURE
            };
            if !bark_chance_pass(threshold, kits.roll()) {
                continue;
            }
        }
        let vocal = voices
            .of(attacker)
            .map(|v| v.exertion[usize::from(crit)])
            .unwrap_or(0);
        let voice_filter = player_voice_filter(&out, net, store);
        play(
            &mut kits,
            &mut out,
            vocal,
            vocal_point(net.kind, tr.translation),
            PlayExtras {
                bus: Bus::exertion(more_audible(net, store, names.as_deref())),
                own: own_vocal(net.kind, is_you, moved),
                priority: Priority::of_own(own_vocal(net.kind, is_you, moved)),
                voice_filter,
                ..default()
            },
            "exertion",
        );
    }

    for UnansweredHit { unit, pos } in unanswered.read().copied() {
        let Ok((tr, _, net, ..)) = units.get(unit) else {
            continue;
        };
        if net.kind == EntityKind::Player {
            if let Some(kit) = strikes.of(unit) {
                let (at, extras) = strike_play(tr.translation);
                play(&mut kits, &mut out, kit, at, extras, "strike"); // `0x763655`
            }
        } else if net.kind == EntityKind::Unit {
            // No handle and no near test, the pushes at `0x756407`-`0x756411`.
            let extras = PlayExtras {
                once: true,
                stacks: true,
                ..default()
            };
            let (kit, at) = (
                voices.of(unit).map_or(0, |v| v.exertion[0]),
                pos.unwrap_or(tr.translation),
            );
            play(&mut kits, &mut out, kit, at, extras, "hit key"); // `0x756404`
        }
    }

    let contacts: Vec<SwingImpact> = contacts.read().copied().collect();
    // A flush comes with a packet, ahead of the frame's keys.
    for flush in contacts.iter().filter(|imp| imp.text_only) {
        last.end(&flush.swing);
    }
    // `$CSS`: `WeaponSwingSounds2` on bus 10 (cap 2).
    for ev in events.read() {
        if ev.ident != *b"$CSS" {
            continue;
        }
        let Some(swing) = last.0.get(&ev.entity) else {
            continue; // no round held: flushed, past its hit key, or spawned mid-fight
        };
        let Ok((attacker_tr, wielded, ..)) = units.get(ev.entity) else {
            continue;
        };
        if whiffed(swing.victim_state) {
            continue;
        }
        let offhand = swing.hit_info & HITINFO_LEFTSWING != 0;
        // The connecting swing.
        let (Some(swings), Some(subs)) = (swing_sounds.as_deref(), sub_classes.as_deref()) else {
            continue;
        };
        let Some(weight) = swing_weight(wielded, offhand, &subs.0) else {
            continue; // a non-weapon in the hand: the weight read returns false and nothing plays
        };
        let Some(kit) = swings.0.kit(weight, swing.hit_info & HITINFO_CRITICAL != 0) else {
            continue; // the reference's `swingType >= 3` bail: silence, never a fallback weight
        };
        play(
            &mut kits,
            &mut out,
            kit,
            // The event's own point, usually on a moving bone.
            ev.pos.unwrap_or(attacker_tr.translation),
            PlayExtras {
                bus: Bus::WEAPON_SWING,
                priority: Priority::of_own(moved(Some(ev.entity)) || moved(swing.victim)), // `0x4d0774`
                // Half volume under `HITINFO_MISS`; vmangos never sends a miss with a connecting
                // victimState.
                volume_mult: Volume(if swing.hit_info & HITINFO_MISS != 0 {
                    0.5
                } else {
                    1.0
                }),
                ..default()
            },
            "connecting swing",
        );
    }

    for clang in clangs.read() {
        let Ok((at, wielded, ..)) = units.get(clang.victim) else {
            continue;
        };
        let attacker = clang.attacker.and_then(|a| {
            let (_, wielded, ..) = units.get(a).ok()?;
            Some((wielded?, drivers.get(a).ok()))
        });
        let kit = spell_clang(clang, attacker, wielded, &impacts.0, mats);
        play(
            &mut kits,
            &mut out,
            kit,
            at.translation + Vec3::Y * STUB_HEIGHT,
            PlayExtras {
                bus: Bus::MELEE_IMPACT,
                priority: Priority::of_own(moved(clang.attacker)), // `0x4d0626`
                ..default()
            },
            "spell clang",
        );
    }

    // The contact family: the weapon-sound block, then the victim dispatch.
    for imp in &contacts {
        let swing = &imp.swing;
        last.end(swing);
        let attacker = units.get(swing.attacker).ok();
        let victim = swing.victim.and_then(|v| units.get(v).ok());
        // The fired tag's own point; the receive-time fallback fired no tag, so it takes the
        // attacker, then the victim.
        let Some(pos) = imp
            .pos
            .or_else(|| attacker.map(|(t, ..)| t.translation))
            .or_else(|| victim.map(|(t, ..)| t.translation))
        else {
            continue;
        };
        let crit = swing.hit_info & HITINFO_CRITICAL != 0;
        // The attacker's weapon rows, the hit's and the clang's; `None` for a wand or thrown
        // weapon.
        let offhand = swing.hit_info & HITINFO_LEFTSWING != 0;
        let row_of = |weapon| {
            let (subclass, metal) = swing_weapon(weapon, offhand, mats);
            impacts.0.get(subclass, metal)
        };
        let wielded = attacker.and_then(|(_, w, ..)| w);
        let driver = drivers.get(swing.attacker).ok();
        let hung = held.get(swing.attacker).ok();
        let row = row_of(hit_weapon(wielded, driver, hung, offhand));
        let clang_row = row_of(drawn_weapon(wielded, driver));

        // The natural weapon's sound, for a round with damage (`0x7562f3`) and the attacker's own row (`0x756308`).
        if let Some(n) = imp.natural.filter(|_| swing.damage > 0) {
            let own = voices.own(swing.attacker);
            let kit = own.and_then(|v| v.custom_attack.get(usize::from(n)).copied());
            play(
                &mut kits,
                &mut out,
                kit.unwrap_or(0),
                pos,
                PlayExtras {
                    bus: Bus::MELEE_IMPACT,
                    once: true,
                    ..default()
                },
                "natural impact",
            );
        }

        // The weapon's own hit sound at the victim (`0x755dc8`), beside a natural weapon's too; it wants both units (`0x755d91`).
        if let (true, Some(row), Some(_), Some((at, _, net, store, _))) =
            (weapon_hits(swing), row, attacker, victim)
        {
            // A player victim presents its chest armor, self-only.
            let slot = match mats.filter(|_| net.kind == EntityKind::Player) {
                Some(mats) => items
                    .as_deref()
                    .and_then(|it| super::worn_chest_material(store, &objects, it, &net_commands))
                    .map_or(impact_slot::FLESH, |m| mats.armor_impact_slot(m) as usize),
                None => creature_impact_slot(
                    swing
                        .victim
                        .and_then(|v| voices.own(v))
                        .map_or(0, |v| v.impact_type),
                ),
            };
            play(
                &mut kits,
                &mut out,
                landed_impact(row, slot, crit),
                at.translation,
                PlayExtras {
                    bus: Bus::MELEE_IMPACT,
                    // Our character's, not the mover's (`0x755d97`, `0x4d06e7`).
                    priority: Priority::of_own(you(Some(swing.attacker)) || you(swing.victim)),
                    ..default()
                },
                "impact",
            );
        }

        // The miss sound, at the attacker and by its main hand, off-hand swings too
        // (`0x755b5f`, `0x755cda`); it wants both units.
        if let (true, Some((at, wielded, ..)), Some(_)) = (feedback_misses(swing), attacker, victim)
        {
            // By the subclass, not the sound override (`0x714c80`).
            let two_handed = matches!(
                wielded.and_then(Wielded::armed_main),
                Some((2, subclass)) if TWO_HANDED.contains(&u32::from(subclass))
            );
            let kit = if two_handed {
                COMBAT_MISS_2H
            } else {
                COMBAT_MISS_1H
            };
            play(
                &mut kits,
                &mut out,
                kit,
                at.translation,
                PlayExtras {
                    bus: Bus::DEFAULT,
                    // Our character's, not the mover's (`0x755b77`, `0x4d086a`).
                    priority: Priority::of_own(you(Some(swing.attacker)) || you(swing.victim)),
                    ..default()
                },
                "miss",
            );
        }

        // A supersede or stop flush (`0x756180`) runs the hit feedback (`0x755a60`) alone, not the
        // victim's round (`0x755e40`).
        if imp.text_only {
            continue;
        }

        // A victim that refuses the flinch skips the rest of the round while the clock runs; else
        // the round sets it 3000-4999 ms ahead, sound or none (`0x755eb8`-`0x755ef5`).
        let limited = swing.victim.zip(victim).is_some_and(|(v, (.., store, _))| {
            let template = store
                .and_then(|s| s.0.object_entry())
                .zip(names.as_deref())
                .and_then(|(entry, n)| n.creature_record(entry));
            refuses_wound_anim(template, drivers.get(v).ok())
        });
        if limited {
            let now = time.elapsed();
            if wound_clock.is_some_and(|until| now <= until) {
                continue;
            }
            let spread = (u64::from(kits.roll()) * 2000) >> 32;
            *wound_clock = Some(now + Duration::from_millis(3000 + spread));
        }

        if defended(swing) {
            // The clang at the victim, reached on every impact tag through the shared tail, natural
            // weapons included. No defending item skips only the clang: the wound vocal below still
            // runs.
            let defending = defending_item(
                victim.and_then(|(_, w, ..)| w),
                swing.victim_state != VICTIM_PARRY, // a parry wins over a block (`0x755efd`)
            );
            if let (Some(row), Some(item)) = (clang_row, defending) {
                let kit = defense_clang(row, Some(item), mats, crit);
                // The clang is lifted two yards, a constant add.
                let at = victim.map(|(t, ..)| t.translation).unwrap_or(pos) + Vec3::Y * STUB_HEIGHT;
                play(
                    &mut kits,
                    &mut out,
                    kit,
                    at,
                    PlayExtras {
                        bus: Bus::MELEE_IMPACT,
                        priority: Priority::of_own(
                            moved(Some(swing.attacker)) || moved(swing.victim), // `0x4d0626`
                        ),
                        ..default()
                    },
                    "defense clang",
                );
            }
        }

        let stub_at = |t: &Transform| t.translation + Vec3::Y * STUB_HEIGHT;
        if swing.victim_state == VICTIM_DEFLECT && swing.blocked == 0 {
            if let Some((victim_tr, ..)) = victim {
                play(
                    &mut kits,
                    &mut out,
                    DEFLECT_KIT,
                    stub_at(victim_tr),
                    PlayExtras::default(),
                    "deflect",
                );
            }
        }
        if swing.hit_info & HITINFO_ABSORB_OR_RESIST != 0 || swing.victim_state == VICTIM_IMMUNE {
            if let Some((victim_tr, ..)) = victim {
                play(
                    &mut kits,
                    &mut out,
                    ABSORB_KIT,
                    stub_at(victim_tr),
                    PlayExtras::default(),
                    "absorb",
                );
            }
        }

        // The wound vocal: absorb, resist and immune never reach it (`0x755f7f`); then `hitInfo & 0x2`
        // (`AFFECTS_VICTIM`), which `$CPP` clears for every defense (`0x755f89`), and the class is
        // crushing → 9, critical → 3, `MISS` → nothing, else 2.
        let crushing = swing.hit_info & HITINFO_CRUSHING != 0;
        if swing.hit_info & HITINFO_AFFECTS_VICTIM != 0
            && swing.hit_info & HITINFO_ABSORB_OR_RESIST == 0
            && swing.victim_state != VICTIM_IMMUNE
            && (crushing || crit || swing.hit_info & HITINFO_MISS == 0)
        {
            // The class decides both gates below.
            // The `AISOUNDDESC` gate: a live server-pushed sound on the victim suppresses classes
            // 0-3 and 8, so a crushing blow's class 9 gets through. The player twin has no gate.
            let vocal_victim = victim.filter(|(_, _, net, ..)| {
                crushing
                    || net.kind == EntityKind::Player
                    || !swing.victim.is_some_and(|v| object_sound_playing(&out, v))
            });
            if let Some((victim_tr, _, net, store, (is_you, moved))) = vocal_victim {
                // The class roll, keyed on the victim's type (`[vt+0x88]`): class 2 is 60 for a
                // creature and 30 for a player; classes 3 and 9 are 100.
                if !crushing && !crit {
                    let threshold = if net.kind == EntityKind::Player {
                        INJURY_CHANCE_PLAYER
                    } else {
                        INJURY_CHANCE_CREATURE
                    };
                    if !bark_chance_pass(threshold, kits.roll()) {
                        continue;
                    }
                }
                // A zero column plays nothing, with no fallback to another class: the reference
                // tests the id once, as does the player twin.
                let vocal = (swing.victim)
                    .and_then(|v| voices.of(v))
                    .map(|v| v.injury[if crushing { 2 } else { usize::from(crit) }])
                    .unwrap_or(0);
                // Your own wounds take bus 12 (cap 1, `0x763234`); a creature we move is no player.
                let bus = if net.kind == EntityKind::Player && is_you {
                    Bus::SELF_INJURY
                } else {
                    Bus::injury(more_audible(net, store, names.as_deref()))
                };
                let voice_filter = player_voice_filter(&out, net, store);
                play(
                    &mut kits,
                    &mut out,
                    vocal,
                    vocal_point(net.kind, victim_tr.translation),
                    PlayExtras {
                        bus,
                        own: own_vocal(net.kind, is_you, moved),
                        priority: Priority::of_own(own_vocal(net.kind, is_you, moved)),
                        voice_filter,
                        ..default()
                    },
                    "injury",
                );
            }
        }
    }
}

/// Whether the unit's template carries `MORE_AUDIBLE` as its vocal plays (`0x746b49`). A player
/// holds no template (`0x72db11`).
fn more_audible(
    net: &NetEntity,
    store: Option<&benilla_session::net::ObjectStore>,
    names: Option<&crate::units::names::NameCache>,
) -> bool {
    store
        .filter(|_| net.kind == EntityKind::Unit)
        .and_then(|s| s.0.object_entry())
        .zip(names)
        .and_then(|(entry, n)| n.creature_record(entry))
        .is_some_and(|r| r.type_flags & crate::units::names::type_flags::MORE_AUDIBLE != 0)
}

/// A player's exertion (classes 0/1) and wound (2/3/9) vocals take a Death Knight's voice chain:
/// the player's unit-sound play (`0x7631a0`) filters every class but 5-7 and 10-13. The creature
/// route never does.
fn player_voice_filter(
    out: &SoundOutput,
    net: &NetEntity,
    store: Option<&benilla_session::net::ObjectStore>,
) -> Option<super::dsp::VoiceFilter> {
    (net.kind == EntityKind::Player)
        .then(|| super::kit::voice_filter(out, store))
        .flatten()
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_systems(
        Startup,
        (load_weapon_impacts, load_weapon_swings).after(AssetSet::Open),
    )
    .add_systems(
        PostUpdate,
        combat_sounds
            .in_set(super::SoundPlays)
            .in_set(WorldStage::Present),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::creature::CreatureVoices;
    use crate::sound::test_rig::{kit, Rig};
    use crate::units::entities::mount::{MountBody, MountChild};
    use benilla_formats::{CreatureVoice, CreatureVoiceCatalog};
    use benilla_session::net::Embodied;
    use std::collections::HashMap;

    /// The reference's `$CSS` split is `{0, 2, 6}`; immune and deflect take the connecting swing.
    #[test]
    fn only_unaffected_dodge_and_evade_are_silent_at_the_swing_key() {
        for whiff in [0, VICTIM_DODGE, VICTIM_EVADE] {
            assert!(whiffed(whiff), "victimState {whiff} is silent");
        }
        for connects in [
            1,
            VICTIM_PARRY,
            4,
            VICTIM_BLOCK,
            VICTIM_IMMUNE,
            VICTIM_DEFLECT,
        ] {
            assert!(
                !whiffed(connects),
                "victimState {connects} takes the connecting swing"
            );
        }
    }

    /// The reference weight read's three answers on the shipped `ItemSubClass.dbc`. Skips without
    /// client data.
    #[test]
    fn the_swing_weight_is_the_dbc_column_not_a_guess() {
        let Some(data) = benilla_formats::wow_data() else {
            eprintln!("skipping: no WoW install found");
            return;
        };
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let subs = benilla_formats::load_item_sub_classes(&mut chain).expect("ItemSubClass.dbc");

        let hand = |item: Option<(u8, u8)>| {
            swing_weight(
                Some(&Wielded {
                    main: item,
                    ..default()
                }),
                false,
                &subs,
            )
        };
        // Light: daggers (15) and fist weapons (13).
        assert_eq!(hand(Some((2, 15))), Some(0), "dagger");
        assert_eq!(hand(Some((2, 13))), Some(0), "fist weapon");
        // Medium: the one-handers and the ranged bodies.
        for medium in [0u8, 2, 3, 4, 7, 16, 18, 19] {
            assert_eq!(hand(Some((2, medium))), Some(1), "subclass {medium}");
        }
        // Heavy: every two-hander, plus polearms, staves and spears.
        for heavy in [1u8, 5, 6, 8, 10, 17] {
            assert_eq!(hand(Some((2, heavy))), Some(2), "subclass {heavy}");
        }
        // An empty hand swings Light; a shield (class 4) or any other non-weapon is silent.
        assert_eq!(hand(None), Some(0), "unarmed");
        assert_eq!(hand(Some((4, 6))), None, "shield in hand");
        assert_eq!(hand(Some((0, 0))), None, "consumable in hand");
        // No `Wielded` component at all reads as an empty hand, like the reference's null item.
        assert_eq!(swing_weight(None, false, &subs), Some(0));
    }

    /// The weight picks the `WeaponSwingSounds2` row and the crit bit its column, on shipped
    /// data. Skips without client data.
    #[test]
    fn a_weapons_subclass_reaches_its_own_woosh_kit() {
        let Some(data) = benilla_formats::wow_data() else {
            eprintln!("skipping: no WoW install found");
            return;
        };
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let subs = benilla_formats::load_item_sub_classes(&mut chain).expect("ItemSubClass.dbc");
        let swings =
            benilla_formats::load_weapon_swing_catalog(&mut chain).expect("WeaponSwingSounds2.dbc");

        let kit = |item: Option<(u8, u8)>, crit: bool| {
            let w = swing_weight(
                Some(&Wielded {
                    main: item,
                    ..default()
                }),
                false,
                &subs,
            )?;
            swings.kit(w, crit)
        };
        assert_eq!(kit(Some((2, 15)), false), Some(233), "dagger");
        assert_eq!(kit(Some((2, 15)), true), Some(234), "dagger crit");
        assert_eq!(kit(Some((2, 7)), false), Some(235), "1H sword");
        assert_eq!(kit(Some((2, 7)), true), Some(236), "1H sword crit");
        assert_eq!(kit(Some((2, 8)), false), Some(237), "2H sword");
        assert_eq!(kit(Some((2, 8)), true), Some(238), "2H sword crit");
        assert_eq!(kit(None, false), Some(233), "unarmed swings light");
        assert_eq!(kit(Some((4, 6)), false), None, "a shield makes no whoosh");
    }

    /// The stub and miss kits are the `(DONOTRENAME)` rows the startup cache names. Skips without
    /// client data.
    #[test]
    fn the_deflect_and_absorb_stubs_name_real_kits() {
        let Some(data) = benilla_formats::wow_data() else {
            eprintln!("skipping: no WoW install found");
            return;
        };
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let kits = benilla_formats::load_sound_kit_catalog(&mut chain).expect("SoundEntries.dbc");

        let named = |id: u32| kits.get(id).map(|k| k.name.clone());
        assert_eq!(
            named(DEFLECT_KIT).as_deref(),
            Some("(DONOTRENAME)ShieldWoodImpact")
        );
        assert_eq!(
            named(ABSORB_KIT).as_deref(),
            Some("(DONOTRENAME)AbsorbGetHit")
        );
        assert_eq!(
            named(COMBAT_MISS_1H).as_deref(),
            Some("(DONOTRENAME)Combat Miss 1H")
        );
        assert_eq!(
            named(COMBAT_MISS_2H).as_deref(),
            Some("(DONOTRENAME)Combat Miss 2H")
        );
    }

    /// The shipped Sword1H-metal row's ids.
    fn sword1h_metal() -> benilla_formats::WeaponImpactRow {
        let mut impact = [0u32; 10];
        let mut crit = [0u32; 10];
        impact[impact_slot::FLESH] = 143;
        crit[impact_slot::FLESH] = 144;
        impact[impact_slot::CHAIN] = 145;
        crit[impact_slot::CHAIN] = 146;
        impact[impact_slot::PLATE] = 147;
        crit[impact_slot::PLATE] = 148;
        impact[impact_slot::STONE] = 3206;
        impact[impact_slot::SHIELD_METAL] = 3263;
        crit[impact_slot::SHIELD_METAL] = 3263;
        impact[impact_slot::SHIELD_WOOD] = 3262;
        crit[impact_slot::SHIELD_WOOD] = 3262;
        impact[impact_slot::PARRY_METAL] = 1002;
        impact[impact_slot::PARRY_WOOD] = 1001;
        benilla_formats::WeaponImpactRow { impact, crit }
    }

    /// Skips without client data (the metal test is `Material.dbc`'s).
    #[test]
    fn defense_clang_follows_the_defending_items_class_and_material() {
        let Some(data) = benilla_formats::wow_data() else {
            eprintln!("skipping: no WoW install found");
            return;
        };
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let mats = benilla_formats::load_material_catalog(&mut chain).expect("Material.dbc");
        let m = Some(&mats);
        let row = sword1h_metal();

        // Class 2 = the parry pair; 1 is metal, 2 is wood.
        assert_eq!(
            defense_clang(&row, Some((2, 1)), m, false),
            1002,
            "metal weapon"
        );
        assert_eq!(
            defense_clang(&row, Some((2, 2)), m, false),
            1001,
            "wooden weapon"
        );
        // Class 4 = the shield pair; a wooden shield is not the metal kit.
        assert_eq!(
            defense_clang(&row, Some((4, 1)), m, false),
            3263,
            "metal shield"
        );
        assert_eq!(
            defense_clang(&row, Some((4, 2)), m, false),
            3262,
            "wooden shield"
        );
        // Plate and chain shields are metal-flagged; leather and cloth are not.
        assert_eq!(
            defense_clang(&row, Some((4, 6)), m, false),
            3263,
            "plate shield"
        );
        assert_eq!(
            defense_clang(&row, Some((4, 8)), m, false),
            3262,
            "leather shield"
        );
        // Nothing to parry with is the wooden parry (`0x4d0592`), and a crit has its own column.
        assert_eq!(defense_clang(&row, None, m, false), 1001, "no item");
        assert_eq!(defense_clang(&row, Some((4, 1)), m, true), 3263, "crit");
        assert_eq!(defense_clang(&row, Some((2, 1)), m, true), 0, "crit parry");
        // A material the wire never resolved reads non-metal, like the reference's id 0.
        assert_eq!(
            defense_clang(&row, Some((4, 0)), m, false),
            3262,
            "no material"
        );
    }

    /// A staff with the two-handed sword's override, as item 20536.
    fn overridden_staff() -> Wielded {
        Wielded {
            sound_override: [Some(8), None],
            ..staff()
        }
    }

    /// The hit and the clang take the override's row, each hand its own (`0x4d068a`, `0x4d056a`),
    /// and no override leaves the subclass.
    #[test]
    fn a_sound_override_picks_the_impact_subclass() {
        let both = Wielded {
            off: Some((2, 7)),
            sound_override: [Some(8), Some(0)],
            ..staff()
        };
        assert_eq!(picked(Some(&overridden_staff())), 8);
        assert_eq!(picked(Some(&staff())), STAFF);
        assert_eq!(swing_weapon(Some(&both), true, None).0, 0, "the off hand");
        let empty = Wielded {
            main: None,
            ..overridden_staff()
        };
        assert_eq!(picked(Some(&empty)), UNARMED_SUBCLASS);
    }

    /// An overridden staff's hit, its parried swing and its parried cast ring the override's row.
    #[test]
    fn a_sound_override_is_heard_in_the_hit_and_the_clang() {
        use bevy::ecs::system::RunSystemOnce;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let impacts = benilla_formats::load_weapon_impact_catalog(&mut chain).expect("impacts");
        let row = |subclass| impacts.get(subclass, false).expect("a row");
        let kits =
            |sounds_as, slot| [row(sounds_as), row(STAFF)].map(|r| landed_impact(r, slot, false));
        let hit = kits(8, impact_slot::FLESH);
        assert_eq!(hit, [129, 941]);
        // The wooden parries of 8 and of the staff share a file, which the rig tells kits apart
        // by; the two-handed axe's (1) does not.
        let parry = kits(1, impact_slot::PARRY_WOOD);

        // The override, the round's victim state, its kit and the staff's own.
        for (sounds_as, state, expected) in [(8, 1, hit), (1, VICTIM_PARRY, parry)] {
            let (mut world, ..) = natural_rig(&data);
            let net = || NetEntity {
                kind: EntityKind::Unit,
                display_id: Some(999_999),
                scale: 1.0,
            };
            let hands = Wielded {
                sound_override: [Some(sounds_as), None],
                ..staff()
            };
            let mut attached = world.spawn((net(), Transform::default(), hands));
            attached.insert(HeldAttached::hung_at(1, Entity::PLACEHOLDER));
            let attacker = attached.id();
            // The parry needs something to parry with.
            let sword = Wielded {
                main: Some((2, 7)),
                ..default()
            };
            let victim = world.spawn((net(), Transform::default(), sword)).id();
            world.write_message(SwingImpact {
                swing: SwingMessage {
                    attacker,
                    victim: Some(victim),
                    hit_info: 0,
                    victim_state: state,
                    damage: u32::from(state == 1),
                    blocked: 0,
                    displayed: true,
                    school: 1,
                    seq: 0,
                },
                text_only: false,
                natural: None,
                pos: None,
            });
            world.run_system_once(combat_sounds).unwrap();
            let opened = world.resource::<SoundKits>();
            let got = expected.map(|kit| opened.opened(kit));
            assert_eq!(got, [true, false], "state {state}");
        }

        let clang = SpellClang {
            attacker: None,
            victim: Entity::PLACEHOLDER,
            block: false,
        };
        let hands = Wielded {
            sound_override: [Some(1), None],
            ..staff()
        };
        let kit = spell_clang(&clang, Some((&hands, None)), None, &impacts, None);
        assert_eq!(kit, parry[0], "a parried cast");
    }

    /// The whoosh's weight (`0x746360`) and the miss sound's hands (`0x714c80`) read the
    /// subclass, not the override.
    #[test]
    fn the_whoosh_and_the_miss_ignore_the_sound_override() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let subs = benilla_formats::load_item_sub_classes(&mut chain).expect("ItemSubClass");
        let weight = |w: &Wielded| swing_weight(Some(w), false, &subs);
        // A staff asking for a dagger's sounds.
        let light = Wielded {
            sound_override: [Some(15), None],
            ..staff()
        };
        assert_ne!(
            subs.weapon_swing_size(ITEM_CLASS_WEAPON, STAFF),
            subs.weapon_swing_size(ITEM_CLASS_WEAPON, 15)
        );
        assert_eq!(weight(&light), weight(&staff()));

        // A one-handed sword asking for a two-handed one's.
        let sword = Wielded {
            main: Some((2, 7)),
            sound_override: [Some(8), None],
            ..default()
        };
        let mut rig = Heard::new(&data, sword, (0, HITINFO_MISS, 0), Vec3::ZERO);
        rig.hit_key();
        assert_eq!(rig.kits(), MISS_1H);
    }

    /// The selector picks the hand the outcome names.
    #[test]
    fn the_defending_item_is_the_hand_the_outcome_names() {
        let sword_and_board = Wielded {
            main: Some((2, 7)),
            off: Some((4, 6)),
            materials: [1, 6, 0],
            ..default()
        };
        assert_eq!(
            defending_item(Some(&sword_and_board), false),
            Some((2, 1)),
            "a parry takes the mainhand sword"
        );
        assert_eq!(
            defending_item(Some(&sword_and_board), true),
            Some((4, 6)),
            "a block takes the offhand shield"
        );

        // A non-weapon mainhand falls through to the offhand on a parry.
        let torch_and_board = Wielded {
            main: Some((0, 0)),
            off: Some((4, 6)),
            materials: [0, 6, 0],
            ..default()
        };
        assert_eq!(defending_item(Some(&torch_and_board), false), Some((4, 6)));

        // An empty main hand parries with nothing, whatever the offhand holds (`0x754f0a`).
        let board = Wielded {
            main: None,
            ..torch_and_board
        };
        assert_eq!(defending_item(Some(&board), false), None);

        // Nothing in the offhand, nothing defending: an unarmed parry is silent.
        let bare = Wielded::default();
        assert_eq!(defending_item(Some(&bare), false), None);
        assert_eq!(defending_item(Some(&bare), true), None);
        assert_eq!(defending_item(None, true), None);
    }

    /// `0x755850`: a parried cast rings the caster's drawn weapon on the parrying one, a blocked
    /// one a bare fist's row on the shield.
    #[test]
    fn a_parried_or_blocked_cast_rings() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let impacts = benilla_formats::load_weapon_impact_catalog(&mut chain).expect("impacts");
        let mats = benilla_formats::load_material_catalog(&mut chain).expect("Material.dbc");
        let armed = Wielded {
            main: Some((2, 7)),
            off: Some((4, 6)),
            materials: [1, 6, 0],
            ..default()
        };
        let ring = |attacker: Option<&Wielded>, block| {
            let clang = SpellClang {
                attacker: None,
                victim: Entity::PLACEHOLDER,
                block,
            };
            let attacker = attacker.map(|w| (w, None));
            spell_clang(&clang, attacker, Some(&armed), &impacts, Some(&mats))
        };
        let slot =
            |subclass, metal, slot: usize| impacts.get(subclass, metal).unwrap().impact[slot];
        let parry = impact_slot::PARRY_METAL;
        assert_eq!(ring(Some(&armed), false), slot(7, true, parry));
        assert_eq!(ring(None, false), slot(UNARMED_SUBCLASS, false, parry));
        let shield = slot(UNARMED_SUBCLASS, false, impact_slot::SHIELD_METAL);
        assert_eq!(ring(Some(&armed), true), shield);
    }

    /// The staff's row, or the unarmed one, as `(subclass, metal)`.
    fn picked(weapon: Option<&Wielded>) -> u32 {
        swing_weapon(weapon, false, None).0
    }

    const STAFF: u32 = 10;

    fn staff() -> Wielded {
        Wielded {
            main: Some((2, 10)),
            ..default()
        }
    }

    /// The hit sound takes the weapon only with its model at the hand (`0x75557c`-`0x7555d0`):
    /// a druid in a form, whose body hangs none, hits unarmed, and out of it with the staff.
    #[test]
    fn a_druid_in_a_form_hits_unarmed() {
        let staff = staff();
        let drawn = AnimDriver::sheathed_as(1);
        let hit = |held: Option<&HeldAttached>| {
            picked(hit_weapon(Some(&staff), Some(&drawn), held, false))
        };
        assert_eq!(hit(None), UNARMED_SUBCLASS, "bear form");
        assert_eq!(hit(Some(&HeldAttached::default())), UNARMED_SUBCLASS);
        let at = |point| HeldAttached::hung_at(point, Entity::PLACEHOLDER);
        assert_eq!(hit(Some(&at(1))), STAFF, "out of the form");
        assert_eq!(
            hit(Some(&at(2))),
            UNARMED_SUBCLASS,
            "the other hand's model"
        );
    }

    /// Put away, the weapon is read by neither sound (`0x755546`); drawn, the clang reads it with
    /// no model asked (`0x746578`).
    #[test]
    fn a_stowed_weapon_hits_and_clangs_unarmed() {
        let staff = staff();
        let stowed = AnimDriver::sheathed_as(0);
        let drawn = AnimDriver::sheathed_as(1);
        let hung = HeldAttached::hung_at(1, Entity::PLACEHOLDER);
        assert_eq!(
            picked(hit_weapon(Some(&staff), Some(&stowed), Some(&hung), false)),
            UNARMED_SUBCLASS
        );
        assert_eq!(
            picked(drawn_weapon(Some(&staff), Some(&stowed))),
            UNARMED_SUBCLASS
        );
        assert_eq!(picked(drawn_weapon(Some(&staff), Some(&drawn))), STAFF);
    }

    #[test]
    fn only_a_parry_or_a_blocked_amount_is_defended() {
        let round = |victim_state, blocked| SwingMessage {
            attacker: Entity::PLACEHOLDER,
            victim: None,
            hit_info: 0,
            victim_state,
            damage: 0,
            blocked,
            displayed: true,
            school: 1,
            seq: 0,
        };
        assert!(defended(&round(VICTIM_PARRY, 0)));
        assert!(defended(&round(VICTIM_BLOCK, 30)));
        assert!(defended(&round(1, 30)));
        for state in [
            0,
            1,
            VICTIM_DODGE,
            4,
            VICTIM_BLOCK,
            VICTIM_EVADE,
            VICTIM_IMMUNE,
            VICTIM_DEFLECT,
        ] {
            assert!(!defended(&round(state, 0)), "victimState {state}");
        }
    }

    #[test]
    fn landed_impact_reads_the_victim_slot_crit_tiered() {
        let row = sword1h_metal();
        assert_eq!(landed_impact(&row, impact_slot::FLESH, false), 143);
        assert_eq!(landed_impact(&row, impact_slot::FLESH, true), 144);
        assert_eq!(landed_impact(&row, impact_slot::CHAIN, false), 145);
        assert_eq!(landed_impact(&row, impact_slot::PLATE, false), 147);
        assert_eq!(landed_impact(&row, impact_slot::PLATE, true), 148);
        assert_eq!(landed_impact(&row, impact_slot::STONE, false), 3206);
    }

    /// The reference's remap never reaches the chain or plate slots.
    #[test]
    fn the_creature_impact_slot_is_the_four_entry_remap() {
        assert_eq!(creature_impact_slot(0), impact_slot::FLESH);
        assert_eq!(creature_impact_slot(1), impact_slot::STONE);
        assert_eq!(creature_impact_slot(2), impact_slot::WOOD);
        assert_eq!(creature_impact_slot(3), impact_slot::ETHEREAL);
        for refused in [4, 5, 99, u32::MAX] {
            assert_eq!(
                creature_impact_slot(refused),
                impact_slot::FLESH,
                "impact type {refused} is past the reference's `>= 4` bail"
            );
        }
        for t in 0..4 {
            let slot = creature_impact_slot(t);
            assert_ne!(slot, impact_slot::CHAIN);
            assert_ne!(slot, impact_slot::PLATE);
        }
    }

    /// The chest armor's slot on shipped data, asserted as the kit heard. Skips without client
    /// data.
    #[test]
    fn a_players_chest_armor_picks_the_chain_and_plate_columns() {
        let Some(data) = benilla_formats::wow_data() else {
            eprintln!("skipping: no WoW install found");
            return;
        };
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let materials = benilla_formats::load_material_catalog(&mut chain).expect("Material.dbc");
        let impacts =
            benilla_formats::load_weapon_impact_catalog(&mut chain).expect("WeaponImpactSounds");
        let sword = impacts.get(7, true).expect("metal 1H sword row");

        let hit = |material: u32| {
            landed_impact(sword, materials.armor_impact_slot(material) as usize, false)
        };
        // Shipped row 8 (subclass 7, metal): flesh 143, chain 145, plate 147.
        assert_eq!(hit(6), 147, "plate chest");
        assert_eq!(hit(5), 145, "chain chest");
        assert_eq!(hit(8), 143, "leather chest rings as flesh");
        assert_eq!(hit(7), 143, "cloth chest rings as flesh");
        assert_eq!(hit(0), 143, "no chest / unstreamed → flesh");
    }

    /// A hit key with no round: a creature's unrolled exertion (`0x756415`), or a player's strike while a cast runs (`0x763570`).
    #[test]
    fn an_unanswered_hit_key_exerts_a_creature_and_strikes_for_a_player() {
        use bevy::ecs::system::RunSystemOnce;
        const GNOLL: u32 = 123;
        const WOLF: u32 = 161;
        const MINING: u32 = 2575;
        const STRIKE: u32 = 1143;
        let data = benilla_formats::wow_data_or_skip!();
        let unit = EntityKind::Unit;
        let player = EntityKind::Player;
        // The kind, a mount, a running cast; the gnoll's exertion, the mount's, the strike.
        for (kind, mounted, casts, heard) in [
            (unit, false, true, [true, false, false]),
            (unit, true, false, [false, true, false]),
            (player, false, true, [false, false, true]),
            (player, false, false, [false; 3]),
        ] {
            let mut chain = benilla_formats::open_chain(&data).expect("open chain");
            let voices = benilla_formats::load_creature_voice_catalog(&mut chain).expect("voices");
            let impacts = benilla_formats::load_weapon_impact_catalog(&mut chain).expect("impacts");
            let exertion = |display| voices.for_display(display).expect("a voice").exertion[0];
            let kits = [exertion(GNOLL), exertion(WOLF), STRIKE];
            assert!(kits[0] != 0 && kits[1] != 0 && kits[0] != kits[1]);
            let mut world = World::new();
            super::super::deviceless_rig(&mut world, chain);
            world.insert_resource(CreatureVoices(voices));
            world.insert_resource(WeaponImpacts(impacts));
            world.init_resource::<benilla_session::net::GuidIndex>();
            let (tx, _rx) = crossbeam_channel::unbounded();
            world.insert_resource(benilla_session::net::NetCommands(tx));
            let visual = benilla_formats::VisualStages {
                strike_sound: Some(STRIKE),
                ..Default::default()
            };
            let visuals = [(93, visual)].into();
            world.insert_resource(crate::units::creature_anim::SpellVisuals(
                benilla_formats::SpellVisualCatalog::from_tables(visuals, Default::default()),
            ));
            let display = benilla_formats::SpellDisplay {
                visual: 93,
                ..Default::default()
            };
            world.insert_resource(crate::windows::action::Spells {
                catalog: benilla_formats::SpellCatalog::from_displays([(MINING, display)].into()),
                ..crate::windows::action::Spells::empty_for_tests()
            });
            world.init_resource::<Messages<SwingMessage>>();
            world.init_resource::<Messages<SwingImpact>>();
            world.init_resource::<Messages<UnansweredHit>>();
            world.init_resource::<Messages<SpellClang>>();
            world.init_resource::<Messages<AnimSoundEvent>>();
            let net = |kind, display| NetEntity {
                kind,
                display_id: Some(display),
                scale: 1.0,
            };
            let unit = world.spawn((net(kind, GNOLL), Transform::default())).id();
            if mounted {
                let body = MountBody { host: unit };
                let mount = world.spawn((net(EntityKind::Unit, WOLF), body)).id();
                world.entity_mut(unit).insert(MountChild(mount));
            }
            if casts {
                world
                    .entity_mut(unit)
                    .insert(crate::units::creature_anim::Casting {
                        spell_id: MINING,
                        cast_count: 1,
                        until: None,
                        listed: true,
                        hidden: false,
                    });
            }
            world.write_message(UnansweredHit { unit, pos: None });
            world.run_system_once(combat_sounds).unwrap();
            let opened = world.resource::<SoundKits>();
            let got = kits.map(|kit| opened.opened(kit));
            assert_eq!(got, heard, "{kind:?}, mounted {mounted}, casts {casts}");
        }
    }

    /// The swing and wound vocals are our own unit's for our character and for a creature we move
    /// (`0x747310`, `0x7631a0`).
    #[test]
    fn our_own_combat_vocals_have_no_position() {
        use bevy::ecs::system::RunSystemOnce;
        /// A gnoll's display, and its voice's critical swing and wound.
        const GNOLL: u32 = 123;
        const EXERTION: u32 = 307;
        const WOUND: u32 = 310;
        let data = benilla_formats::wow_data_or_skip!();
        for (kind, case, _, own) in super::super::OWN_CASES {
            let mut chain = benilla_formats::open_chain(&data).expect("open chain");
            let voices = benilla_formats::load_creature_voice_catalog(&mut chain).expect("voices");
            let impacts = benilla_formats::load_weapon_impact_catalog(&mut chain).expect("impacts");
            let mut world = World::new();
            super::super::deviceless_rig(&mut world, chain);
            world.insert_resource(CreatureVoices(voices));
            world.insert_resource(WeaponImpacts(impacts));
            world.init_resource::<benilla_session::net::GuidIndex>();
            let (tx, _rx) = crossbeam_channel::unbounded();
            world.insert_resource(benilla_session::net::NetCommands(tx));
            world.init_resource::<Messages<SwingMessage>>();
            world.init_resource::<Messages<SwingImpact>>();
            world.init_resource::<Messages<UnansweredHit>>();
            world.init_resource::<Messages<SpellClang>>();
            world.init_resource::<Messages<AnimSoundEvent>>();
            let net = NetEntity {
                kind,
                display_id: Some(GNOLL),
                scale: 1.0,
            };
            let unit = world.spawn((net, Transform::default())).id();
            let other = world.spawn_empty().id();
            super::super::stand_off(&mut world, unit, case);
            // Critical, so that neither vocal is rolled.
            let swing = |attacker, victim| SwingMessage {
                attacker,
                victim: Some(victim),
                hit_info: HITINFO_CRITICAL | HITINFO_AFFECTS_VICTIM,
                victim_state: 1,
                damage: 1,
                blocked: 0,
                displayed: true,
                school: 1,
                seq: 0,
            };
            world.write_message(swing(unit, other));
            world.write_message(SwingImpact {
                swing: swing(other, unit),
                text_only: false,
                natural: None,
                pos: None,
            });
            world.run_system_once(combat_sounds).unwrap();
            let kits = world.resource::<SoundKits>();
            let got = [EXERTION, WOUND].map(|kit| kits.opened(kit));
            assert_eq!(got, [own; 2], "{kind:?} {case:?}");
        }
    }
    /// A blocked amount clangs the shield on a full block and on a partial one, which keeps its hit
    /// sound (`0x755f1c`, `0x755df5`). The wound vocal goes by the flinch bit, which `$CPP` clears
    /// and an unseen attacker's round keeps (`0x755f89`).
    #[test]
    fn a_blocked_amount_clangs_and_the_wound_vocal_reads_the_flinch_bit() {
        use bevy::ecs::system::RunSystemOnce;
        /// A gnoll's display and its voice's critical wound.
        const GNOLL: u32 = 123;
        const WOUND: u32 = 310;
        const FLINCH: u32 = HITINFO_AFFECTS_VICTIM;
        let data = benilla_formats::wow_data_or_skip!();
        // State, damage, blocked, flinch bit, attacker in view; the clang, the hit, the wound.
        for (state, damage, blocked, flinch, seen, heard) in [
            (VICTIM_BLOCK, 0, 30, 0, true, [true, false, false]),
            (1, 5, 30, 0, true, [true, true, false]),
            (1, 5, 30, FLINCH, false, [true, false, true]),
            (1, 5, 0, FLINCH, true, [false, true, true]),
        ] {
            let mut chain = benilla_formats::open_chain(&data).expect("open chain");
            let voices = benilla_formats::load_creature_voice_catalog(&mut chain).expect("voices");
            let impacts = benilla_formats::load_weapon_impact_catalog(&mut chain).expect("impacts");
            let unarmed = impacts.get(UNARMED_SUBCLASS, false).expect("a row");
            // Critical, so that the wound vocal is not rolled; an unresolved `Material` is wood.
            let clang = landed_impact(unarmed, impact_slot::SHIELD_WOOD, true);
            let hit = landed_impact(unarmed, impact_slot::FLESH, true);
            assert!(clang != 0 && hit != 0 && clang != hit);
            let mut world = World::new();
            super::super::deviceless_rig(&mut world, chain);
            world.insert_resource(CreatureVoices(voices));
            world.insert_resource(WeaponImpacts(impacts));
            world.init_resource::<benilla_session::net::GuidIndex>();
            let (tx, _rx) = crossbeam_channel::unbounded();
            world.insert_resource(benilla_session::net::NetCommands(tx));
            world.init_resource::<Messages<SwingMessage>>();
            world.init_resource::<Messages<SwingImpact>>();
            world.init_resource::<Messages<UnansweredHit>>();
            world.init_resource::<Messages<SpellClang>>();
            world.init_resource::<Messages<AnimSoundEvent>>();
            let net = || NetEntity {
                kind: EntityKind::Unit,
                display_id: Some(GNOLL),
                scale: 1.0,
            };
            let shield = Wielded {
                off: Some((4, 6)),
                ..default()
            };
            let attacker = world.spawn((net(), Transform::default())).id();
            let victim = world.spawn((net(), Transform::default(), shield)).id();
            world.write_message(SwingImpact {
                swing: SwingMessage {
                    attacker: if seen { attacker } else { Entity::PLACEHOLDER },
                    victim: Some(victim),
                    hit_info: HITINFO_CRITICAL | flinch,
                    victim_state: state,
                    damage,
                    blocked,
                    displayed: true,
                    school: 1,
                    seq: 0,
                },
                text_only: false,
                natural: None,
                pos: None,
            });
            world.run_system_once(combat_sounds).unwrap();
            let kits = world.resource::<SoundKits>();
            let got = [clang, hit, WOUND].map(|kit| kits.opened(kit));
            let case = format!("state {state}, damage {damage}, blocked {blocked}, seen {seen}");
            assert_eq!(got, heard, "{case}");
        }
    }

    /// A natural weapon sounds for a round with damage and the attacker's own row (`0x7562f3`, `0x756308`), beside the weapon's.
    #[test]
    fn a_natural_weapon_sounds_for_damage_beside_the_weapons_hit() {
        const ABSORB: u32 = benilla_protocol::messages::hit_info::FULL_ABSORB;
        const ROWLESS: u32 = 999_999;
        let data = benilla_formats::wow_data_or_skip!();
        // The outcome, its flags, the damage, an attacker with a row; the natural, the hit.
        for (state, hit_info, damage, voiced, heard) in [
            (1, 0, 5, true, [true, true]),
            (1, 0, 5, false, [false, true]),
            (VICTIM_PARRY, 0, 0, true, [false, false]),
            (VICTIM_BLOCK, 0, 0, true, [false, false]),
            (1, ABSORB, 0, true, [false, false]),
            (1, HITINFO_FAKE_DAMAGE, 0, true, [false, true]),
            // Damage under a word's outcome: the natural weapon's alone (`0x755a90`).
            (VICTIM_BLOCK, 0, 5, true, [true, false]),
        ] {
            let (mut world, display, kits) = natural_rig(&data);
            let attacker = if voiced { display } else { ROWLESS };
            let place = Vec3::ZERO;
            strike(&mut world, attacker, (state, hit_info, damage), [place; 2]);
            let opened = world.resource::<SoundKits>();
            let got = kits.map(|kit| opened.opened(kit));
            assert_eq!(got, heard, "{state} {hit_info:#x} {damage} {voiced}");
        }
    }

    /// The natural weapon's sound is at the key's point, the weapon's hit at the victim (`0x755dc8`).
    #[test]
    fn the_weapons_hit_is_at_the_victim_and_the_natural_weapon_at_the_key() {
        let data = benilla_formats::wow_data_or_skip!();
        let far = Vec3::X * 1.0e6;
        for (places, heard) in [
            ([Vec3::ZERO, far], [true, false]),
            ([far, Vec3::ZERO], [false, true]),
        ] {
            let (mut world, display, kits) = natural_rig(&data);
            strike(&mut world, display, (1, 0, 5), places);
            let opened = world.resource::<SoundKits>();
            assert_eq!(kits.map(|kit| opened.opened(kit)), heard);
        }
    }

    /// The world the round's sounds read, with a display's first natural weapon and the unarmed hit's kit.
    fn natural_rig(data: &std::path::Path) -> (World, u32, [u32; 2]) {
        let mut chain = benilla_formats::open_chain(data).expect("open chain");
        let voices = benilla_formats::load_creature_voice_catalog(&mut chain).expect("voices");
        let impacts = benilla_formats::load_weapon_impact_catalog(&mut chain).expect("impacts");
        let (display, natural) = (1..40_000)
            .find_map(|d| Some((d, voices.for_display(d)?.custom_attack[0])).filter(|k| k.1 != 0))
            .expect("a natural weapon");
        let unarmed = impacts.get(UNARMED_SUBCLASS, false).expect("a row");
        let hit = landed_impact(unarmed, impact_slot::FLESH, false);
        assert!(hit != 0 && hit != natural);
        let mut world = World::new();
        super::super::deviceless_rig(&mut world, chain);
        world.insert_resource(CreatureVoices(voices));
        world.insert_resource(WeaponImpacts(impacts));
        world.init_resource::<benilla_session::net::GuidIndex>();
        let (tx, _rx) = crossbeam_channel::unbounded();
        world.insert_resource(benilla_session::net::NetCommands(tx));
        world.init_resource::<Messages<SwingMessage>>();
        world.init_resource::<Messages<SwingImpact>>();
        world.init_resource::<Messages<UnansweredHit>>();
        world.init_resource::<Messages<SpellClang>>();
        world.init_resource::<Messages<AnimSoundEvent>>();
        (world, display, [natural, hit])
    }

    /// Runs one round's `$AH0` at the first place on a rowless victim at the second.
    fn strike(
        world: &mut World,
        attacker: u32,
        (victim_state, hit_info, damage): (u32, u32, u32),
        [key, at]: [Vec3; 2],
    ) {
        use bevy::ecs::system::RunSystemOnce;
        let mut spawn = |display, at| {
            let net = NetEntity {
                kind: EntityKind::Unit,
                display_id: Some(display),
                scale: 1.0,
            };
            world.spawn((net, Transform::from_translation(at))).id()
        };
        let (attacker, victim) = (spawn(attacker, key), spawn(999_999, at));
        world.write_message(SwingImpact {
            swing: SwingMessage {
                attacker,
                victim: Some(victim),
                hit_info,
                victim_state,
                damage,
                blocked: 0,
                displayed: true,
                school: 1,
                seq: 0,
            },
            text_only: false,
            natural: Some(0),
            pos: Some(key),
        });
        world.run_system_once(combat_sounds).unwrap();
    }

    /// One round between a wielding attacker and a creature, heard at `$CSS` or at its impact.
    struct Heard {
        world: World,
        attacker: Entity,
        swing: SwingMessage,
    }

    impl Heard {
        /// The kits read by [`Heard::kits`]: the 1H and 2H miss sounds and the unarmed hit.
        fn new(
            data: &std::path::Path,
            wielded: Wielded,
            (victim_state, hit_info, damage): (u32, u32, u32),
            at: Vec3,
        ) -> Self {
            let (mut world, ..) = natural_rig(data);
            let net = NetEntity {
                kind: EntityKind::Unit,
                display_id: Some(999_999),
                scale: 1.0,
            };
            let attacker = world
                .spawn((net, Transform::from_translation(at), wielded))
                .id();
            let net = NetEntity {
                kind: EntityKind::Unit,
                display_id: Some(999_999),
                scale: 1.0,
            };
            let victim = world.spawn((net, Transform::default())).id();
            let swing = SwingMessage {
                attacker,
                victim: Some(victim),
                hit_info,
                victim_state,
                damage,
                blocked: 0,
                displayed: true,
                school: 1,
                seq: 0,
            };
            Self {
                world,
                attacker,
                swing,
            }
        }

        fn run(&mut self) {
            use bevy::ecs::system::RunSystemOnce;
            self.world.run_system_once(combat_sounds).unwrap();
        }

        fn swing_key(&mut self) {
            self.world.write_message(self.swing);
            self.world.write_message(AnimSoundEvent {
                entity: self.attacker,
                ident: *b"$CSS",
                data: 0,
                anim_id: 0,
                pos: None,
                effect: None,
            });
            self.run();
        }

        fn impact(&mut self, impact: SwingImpact) {
            self.world.write_message(impact);
            self.run();
        }

        fn hit_key(&mut self) {
            self.impact(SwingImpact {
                swing: self.swing,
                text_only: false,
                natural: None,
                pos: None,
            });
        }

        /// The 1H miss, the 2H miss and the unarmed hit.
        fn kits(&self) -> [bool; 3] {
            let impacts = &self.world.resource::<WeaponImpacts>().0;
            let unarmed = impacts.get(UNARMED_SUBCLASS, false).expect("a row");
            let hit = landed_impact(unarmed, impact_slot::FLESH, false);
            let opened = self.world.resource::<SoundKits>();
            [COMBAT_MISS_1H, COMBAT_MISS_2H, hit].map(|kit| opened.opened(kit))
        }
    }

    const MISS_1H: [bool; 3] = [true, false, false];
    const MISS_2H: [bool; 3] = [false, true, false];
    const QUIET: [bool; 3] = [false; 3];

    /// A miss and a dodge sound at the hit key and not at `$CSS` (`0x7566b5`, `0x755a60`), an evade
    /// at neither (`0x755af4`), and a hit absorbed in full as a miss (`0x755c49`).
    #[test]
    fn the_miss_sound_is_the_hit_feedbacks() {
        const ABSORB: u32 = benilla_protocol::messages::hit_info::FULL_ABSORB;
        let data = benilla_formats::wow_data_or_skip!();
        for (round, heard) in [
            ((0, HITINFO_MISS, 0), MISS_1H),
            ((VICTIM_DODGE, 0, 0), MISS_1H),
            ((VICTIM_EVADE, 0, 0), QUIET),
            ((1, ABSORB, 0), MISS_1H),
        ] {
            let mut rig = Heard::new(&data, Wielded::default(), round, Vec3::ZERO);
            if whiffed(round.0) {
                rig.swing_key();
                assert_eq!(rig.kits(), QUIET, "{round:?} at $CSS");
            }
            rig.hit_key();
            assert_eq!(rig.kits(), heard, "{round:?} at the hit key");
        }
    }

    /// Which rounds the feedback sounds a miss for: none that a word ended, that drew no number
    /// (`0x755a75`), or that faked its damage (`0x755c56`).
    #[test]
    fn a_word_or_a_faked_hit_is_no_miss() {
        let data = benilla_formats::wow_data_or_skip!();
        let round = |state, hit_info, damage| {
            Heard::new(
                &data,
                Wielded::default(),
                (state, hit_info, damage),
                Vec3::ZERO,
            )
            .swing
        };
        for state in [
            VICTIM_PARRY,
            VICTIM_BLOCK,
            VICTIM_EVADE,
            VICTIM_IMMUNE,
            VICTIM_DEFLECT,
        ] {
            assert!(!feedback_misses(&round(state, 0, 0)), "{state}");
        }
        for state in [0, 1, 4] {
            assert!(feedback_misses(&round(state, 0, 0)), "{state}");
            assert!(!feedback_misses(&round(state, 0, 5)), "{state}");
            assert!(
                !feedback_misses(&round(state, HITINFO_FAKE_DAMAGE, 0)),
                "{state}"
            );
        }
        let undisplayed = SwingMessage {
            displayed: false,
            ..round(VICTIM_DODGE, 0, 0)
        };
        assert!(!feedback_misses(&undisplayed));
    }

    /// The miss sound goes by the main hand, for an off-hand swing too (`0x755b5f`, `0x714c80`),
    /// and plays at the attacker (`0x755b9f`).
    #[test]
    fn the_miss_sound_goes_by_the_main_hand_and_plays_at_the_attacker() {
        let data = benilla_formats::wow_data_or_skip!();
        let pair = |main, off| Wielded {
            main: Some((2, main)),
            off: Some((2, off)),
            ..default()
        };
        // A two-handed sword, a fishing pole and a spear beside a dagger; a dagger beside a sword.
        for (wielded, heard) in [
            (pair(8, 15), MISS_2H),
            (pair(20, 15), MISS_2H),
            (pair(12, 15), MISS_2H),
            (pair(15, 8), MISS_1H),
        ] {
            let round = (0, HITINFO_MISS | HITINFO_LEFTSWING, 0);
            let mut rig = Heard::new(&data, wielded, round, Vec3::ZERO);
            rig.hit_key();
            assert_eq!(rig.kits(), heard, "{:?}", wielded.main);
        }
        let far = Vec3::X * 1.0e6;
        let mut rig = Heard::new(&data, Wielded::default(), (0, HITINFO_MISS, 0), far);
        rig.hit_key();
        assert_eq!(rig.kits(), QUIET, "the attacker is out of earshot");
    }

    /// A round flushed by an attack stop (`0x756794` -> `0x756180`) plays its hit or miss sound,
    /// and none of the victim's round's (`0x755e40`).
    #[test]
    fn a_flushed_round_plays_its_hit_or_miss_sound() {
        const HIT: [bool; 3] = [false, false, true];
        let data = benilla_formats::wow_data_or_skip!();
        let flushed = |swing| SwingImpact {
            swing,
            text_only: true,
            natural: None,
            pos: None,
        };
        for (round, heard) in [((1, 0, 5), HIT), ((0, HITINFO_MISS, 0), MISS_1H)] {
            let mut rig = Heard::new(&data, Wielded::default(), round, Vec3::ZERO);
            rig.impact(flushed(rig.swing));
            assert_eq!(rig.kits(), heard, "{round:?}");
        }
        let mut rig = Heard::new(
            &data,
            Wielded::default(),
            (VICTIM_DEFLECT, 0, 0),
            Vec3::ZERO,
        );
        rig.impact(flushed(rig.swing));
        assert!(!rig.world.resource::<SoundKits>().opened(DEFLECT_KIT));
    }

    /// The swing key is silent once its round is flushed (`0x7561c9`) or past its hit key
    /// (`0x75646a`), and still sounds a round that took the flushed one's place (`0x756904`).
    #[test]
    fn a_round_that_ended_has_no_swing_sound() {
        let data = benilla_formats::wow_data_or_skip!();
        let round = |seq| {
            let hit = Heard::new(&data, Wielded::default(), (1, 0, 5), Vec3::ZERO);
            SwingMessage { seq, ..hit.swing }
        };
        let (old, new) = (round(1), round(2));
        let mut held = LastSwing::default();
        held.0.insert(old.attacker, old);
        held.end(&old);
        assert!(held.0.is_empty(), "its own flush or hit key ends it");
        held.0.insert(new.attacker, new);
        held.end(&old);
        assert!(held.0.contains_key(&new.attacker), "the next round stays");

        let landed = |swing, text_only| SwingImpact {
            swing,
            text_only,
            natural: None,
            pos: None,
        };
        // Whether `$CSS` sounds beside this frame's flush, then beside its hit key.
        for (text_only, sounds) in [(true, false), (false, true)] {
            let mut rig = Heard::new(&data, Wielded::default(), (1, 0, 5), Vec3::ZERO);
            let mut chain = benilla_formats::open_chain(&data).expect("open chain");
            let swings = benilla_formats::load_weapon_swing_catalog(&mut chain).expect("swings");
            let subs = benilla_formats::load_item_sub_classes(&mut chain).expect("subs");
            let kit = swings.kit(0, false).expect("a light swing");
            rig.world.insert_resource(WeaponSwings(swings));
            rig.world
                .insert_resource(crate::windows::items::ItemSubClasses(subs));
            rig.world.write_message(landed(rig.swing, text_only));
            rig.swing_key();
            let heard = rig.world.resource::<SoundKits>().opened(kit);
            assert_eq!(heard, sounds, "flushed: {text_only}");
        }
    }

    /// A melee spell's round that did not hit plays no hit sound (`0x755a75`-`0x755a87`).
    #[test]
    fn a_melee_spells_round_that_did_not_hit_has_no_hit_sound() {
        for (melee_spell_id, victim_state, hits) in [
            (0, 0, true),
            (0, 4, true),
            (7, 0, false),
            (7, 4, false),
            (7, 1, true),
        ] {
            let round = benilla_protocol::messages::AttackerState {
                hit_info: 0,
                attacker: 1,
                victim: 2,
                damage: 5,
                overkill: 0,
                victim_state,
                absorb: 0,
                resist: 0,
                blocked: 0,
                melee_spell_id,
                school_mask: 1,
            };
            for (damage, hit_info) in [(5, 0), (0, HITINFO_FAKE_DAMAGE)] {
                let swing = SwingMessage {
                    attacker: Entity::PLACEHOLDER,
                    victim: None,
                    hit_info,
                    victim_state,
                    damage,
                    blocked: 0,
                    displayed: round.displayed(),
                    school: 1,
                    seq: 0,
                };
                let case = (melee_spell_id, victim_state, damage);
                assert_eq!(weapon_hits(&swing), hits, "{case:?}");
            }
        }
    }

    /// The kits a round can open: the wound, the attacker's hit, the parry and block clangs, the
    /// absorb stub.
    struct Rounds {
        world: World,
        system: bevy::ecs::system::SystemId,
        attacker: Entity,
        kits: [u32; 5],
    }

    const WOUNDED: [bool; 5] = [true, true, false, false, false];
    const HIT_ONLY: [bool; 5] = [false, true, false, false, false];
    const PARRIED: [bool; 5] = [false, false, true, false, false];
    const BLOCKED: [bool; 5] = [false, false, false, true, false];
    const ABSORBED: [bool; 5] = [false, false, false, false, true];
    const SILENT: [bool; 5] = [false; 5];

    /// A critical round's `(victimState, hitInfo, damage, blocked)`: its vocal is never rolled.
    type Round = (u32, u32, u32, u32);
    const WOUND_HIT: Round = (1, HITINFO_AFFECTS_VICTIM, 5, 0);
    const PARRY: Round = (VICTIM_PARRY, 0, 0, 0);
    const BLOCK: Round = (VICTIM_BLOCK, 0, 0, 30);
    const ABSORB: Round = (1, HITINFO_ABSORB_OR_RESIST, 0, 0);

    /// The creature entries of a template with `type_flags` 0x8 and of one without.
    const NEVER_FLINCHES: u32 = 1;
    const FLINCHES: u32 = 2;

    impl Rounds {
        fn new(data: &std::path::Path) -> Self {
            const GNOLL: u32 = 123;
            let mut chain = benilla_formats::open_chain(data).expect("open chain");
            let voices = benilla_formats::load_creature_voice_catalog(&mut chain).expect("voices");
            let impacts = benilla_formats::load_weapon_impact_catalog(&mut chain).expect("impacts");
            let voice = voices.for_display(GNOLL).expect("a voice");
            let unarmed = impacts.get(UNARMED_SUBCLASS, false).expect("a row");
            let kits = [
                voice.injury[1],
                landed_impact(unarmed, impact_slot::FLESH, true),
                landed_impact(unarmed, impact_slot::PARRY_WOOD, true),
                landed_impact(unarmed, impact_slot::SHIELD_WOOD, true),
                ABSORB_KIT,
            ];
            for (i, kit) in kits.iter().enumerate() {
                assert!(*kit != 0 && !kits[..i].contains(kit), "{kits:?}");
            }
            let mut world = World::new();
            super::super::deviceless_rig(&mut world, chain);
            world.insert_resource(CreatureVoices(voices));
            world.insert_resource(WeaponImpacts(impacts));
            world.init_resource::<benilla_session::net::GuidIndex>();
            let (tx, _rx) = crossbeam_channel::unbounded();
            world.insert_resource(benilla_session::net::NetCommands(tx));
            let mut names = crate::units::names::NameCache::default();
            for (entry, type_flags) in [
                (
                    NEVER_FLINCHES,
                    crate::units::names::type_flags::DO_NOT_PLAY_WOUND_ANIM,
                ),
                (FLINCHES, 0),
            ] {
                names.insert_creature(
                    entry,
                    Some(crate::units::names::CreatureRecord {
                        type_flags,
                        ..Default::default()
                    }),
                );
            }
            world.insert_resource(names);
            world.init_resource::<Messages<SwingMessage>>();
            world.init_resource::<Messages<SwingImpact>>();
            world.init_resource::<Messages<UnansweredHit>>();
            world.init_resource::<Messages<SpellClang>>();
            world.init_resource::<Messages<AnimSoundEvent>>();
            // Registered, so the clock and the message cursors last from one run to the next.
            let system = world.register_system(combat_sounds);
            let net = NetEntity {
                kind: EntityKind::Unit,
                display_id: Some(GNOLL),
                scale: 1.0,
            };
            let attacker = world.spawn((net, Transform::default())).id();
            Self {
                world,
                system,
                attacker,
                kits,
            }
        }

        fn victim(&mut self, entry: u32) -> Entity {
            const OBJECT_FIELD_ENTRY: u16 = 3;
            let net = NetEntity {
                kind: EntityKind::Unit,
                display_id: Some(123),
                scale: 1.0,
            };
            let armed = Wielded {
                main: Some((2, 7)),
                off: Some((4, 6)),
                ..default()
            };
            let fields = [(OBJECT_FIELD_ENTRY, entry)];
            let store = benilla_session::net::ObjectStore(
                benilla_protocol::messages::ObjectFields::from_pairs(&fields),
            );
            self.world
                .spawn((net, Transform::default(), armed, store))
                .id()
        }

        fn queue(&mut self, victim: Entity, round: Round, text_only: bool) {
            let (victim_state, hit_info, damage, blocked) = round;
            self.world.write_message(SwingImpact {
                swing: SwingMessage {
                    attacker: self.attacker,
                    victim: Some(victim),
                    hit_info: HITINFO_CRITICAL | hit_info,
                    victim_state,
                    damage,
                    blocked,
                    displayed: true,
                    school: 1,
                    seq: 0,
                },
                text_only,
                natural: None,
                pos: None,
            });
        }

        /// The kits opened by what is queued, `after` milliseconds on.
        fn run(&mut self, after: u64) -> [bool; 5] {
            self.world
                .resource_mut::<Time>()
                .advance_by(Duration::from_millis(after));
            self.world.run_system(self.system).unwrap();
            let mut kits = self.world.resource_mut::<SoundKits>();
            self.kits.map(|kit| kits.take_opened(kit))
        }

        fn round(&mut self, after: u64, victim: Entity, round: Round) -> [bool; 5] {
            self.queue(victim, round, false);
            self.run(after)
        }
    }

    /// A victim that refuses the flinch is heard again only after 3000-4999 ms
    /// (`0x755ec1`-`0x755ef5`); the attacker's hit sound, earlier in the round, plays each time.
    #[test]
    fn a_victim_that_never_flinches_cries_once_until_the_clock_runs_out() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut rig = Rounds::new(&data);
        let boss = rig.victim(NEVER_FLINCHES);
        assert_eq!(rig.round(0, boss, WOUND_HIT), WOUNDED);
        assert_eq!(rig.round(1000, boss, WOUND_HIT), HIT_ONLY);
        assert_eq!(rig.round(2000, boss, WOUND_HIT), HIT_ONLY, "at 3000 ms");
        assert_eq!(rig.round(2000, boss, WOUND_HIT), WOUNDED, "at 5000 ms");
        assert_eq!(rig.round(1000, boss, WOUND_HIT), HIT_ONLY, "set again");
    }

    /// The clock at `0xca1600` is one for all such victims.
    #[test]
    fn victims_that_never_flinch_share_one_clock() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut rig = Rounds::new(&data);
        let (one, two) = (rig.victim(NEVER_FLINCHES), rig.victim(NEVER_FLINCHES));
        assert_eq!(rig.round(0, one, WOUND_HIT), WOUNDED);
        assert_eq!(rig.round(1000, two, WOUND_HIT), HIT_ONLY);
    }

    /// A victim that flinches neither waits for the clock nor sets it (`0x755ebd`-`0x755ebf`).
    #[test]
    fn a_victim_that_flinches_is_not_limited() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut rig = Rounds::new(&data);
        let (boss, whelp) = (rig.victim(NEVER_FLINCHES), rig.victim(FLINCHES));
        assert_eq!(rig.round(0, whelp, WOUND_HIT), WOUNDED);
        assert_eq!(rig.round(100, whelp, WOUND_HIT), WOUNDED);
        assert_eq!(rig.round(100, boss, WOUND_HIT), WOUNDED, "no clock yet");
        assert_eq!(rig.round(100, whelp, WOUND_HIT), WOUNDED, "while it runs");
    }

    /// The parry, block and absorb sounds come after the clock's test (`0x755f02`, `0x755f35`,
    /// `0x755ff9`).
    #[test]
    fn the_parry_block_and_absorb_sounds_wait_for_the_clock() {
        let data = benilla_formats::wow_data_or_skip!();
        for (round, heard) in [(PARRY, PARRIED), (BLOCK, BLOCKED), (ABSORB, ABSORBED)] {
            let mut rig = Rounds::new(&data);
            let boss = rig.victim(NEVER_FLINCHES);
            assert_eq!(rig.round(0, boss, round), heard, "{round:?}");
            assert_eq!(rig.round(1000, boss, round), SILENT, "{round:?}");
            assert_eq!(rig.round(4000, boss, round), heard, "{round:?}");
        }
    }

    /// The clock is set before any sound is decided (`0x755ef5`); a flush runs no victim round
    /// (`0x7561c4`) and leaves it.
    #[test]
    fn a_silent_round_sets_the_clock_and_a_flush_does_not() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut rig = Rounds::new(&data);
        let boss = rig.victim(NEVER_FLINCHES);
        rig.queue(boss, WOUND_HIT, true);
        assert_eq!(rig.run(0), HIT_ONLY, "flushed");
        assert_eq!(rig.round(0, boss, WOUND_HIT), WOUNDED);
        // No damage and no `AFFECTS_VICTIM`: the miss sound, earlier in the round, and no other.
        assert_eq!(rig.round(5000, boss, (1, 0, 0, 0)), SILENT);
        assert_eq!(rig.round(1000, boss, WOUND_HIT), HIT_ONLY);
    }

    /// Rounds of one frame ask the clock in their order.
    #[test]
    fn rounds_of_one_frame_ask_the_clock_in_order() {
        let data = benilla_formats::wow_data_or_skip!();
        for (first, second, heard) in [(PARRY, ABSORB, PARRIED), (ABSORB, PARRY, ABSORBED)] {
            let mut rig = Rounds::new(&data);
            let boss = rig.victim(NEVER_FLINCHES);
            rig.queue(boss, first, false);
            rig.queue(boss, second, false);
            assert_eq!(rig.run(0), heard, "{first:?} before {second:?}");
        }
    }

    /// Creatures and players, each with its own critical vocals, heard over channels that stay
    /// open: a full bus refuses the next (`0x4c6ae2`).
    struct Vocals {
        rig: Rig,
        system: bevy::ecs::system::SystemId,
        units: Vec<(Entity, u32, u32)>,
    }

    /// The creature entry of a template carrying `MORE_AUDIBLE` and of one without.
    const LOUD: u32 = 1;
    const PLAIN: u32 = 2;

    impl Vocals {
        fn new(data: &std::path::Path, units: &[(EntityKind, u32)]) -> Self {
            let (mut kits, mut displays, mut rows) = (Vec::new(), HashMap::new(), HashMap::new());
            for display in 1..=units.len() as u32 {
                let (exertion, injury) = (900_000 + display, 910_000 + display);
                kits.extend([kit(exertion, 100.0), kit(injury, 100.0)]);
                displays.insert(display, display);
                let voice = CreatureVoice {
                    exertion: [0, exertion],
                    injury: [0, injury, 0],
                    ..Default::default()
                };
                rows.insert(display, voice);
            }
            let mut chain = benilla_formats::open_chain(data).expect("open chain");
            let impacts = benilla_formats::load_weapon_impact_catalog(&mut chain).expect("impacts");
            let mut rig = Rig::with(kits, []);
            let world = &mut rig.world;
            let voices = CreatureVoiceCatalog::from_rows(displays, rows);
            world.insert_resource(CreatureVoices(voices));
            world.insert_resource(WeaponImpacts(impacts));
            world.init_resource::<benilla_session::net::GuidIndex>();
            let (tx, _rx) = crossbeam_channel::unbounded();
            world.insert_resource(benilla_session::net::NetCommands(tx));
            let mut names = crate::units::names::NameCache::default();
            for (entry, type_flags) in [
                (LOUD, crate::units::names::type_flags::MORE_AUDIBLE),
                (PLAIN, 0),
            ] {
                let record = crate::units::names::CreatureRecord {
                    type_flags,
                    ..Default::default()
                };
                names.insert_creature(entry, Some(record));
            }
            world.insert_resource(names);
            world.init_resource::<Messages<SwingMessage>>();
            world.init_resource::<Messages<SwingImpact>>();
            world.init_resource::<Messages<UnansweredHit>>();
            world.init_resource::<Messages<SpellClang>>();
            world.init_resource::<Messages<AnimSoundEvent>>();
            let system = world.register_system(combat_sounds);
            let units = (1..)
                .zip(units)
                .map(|(display, &(kind, entry))| {
                    const OBJECT_FIELD_ENTRY: u16 = 3;
                    let net = NetEntity {
                        kind,
                        display_id: Some(display),
                        scale: 1.0,
                    };
                    let fields = [(OBJECT_FIELD_ENTRY, entry)];
                    let store = benilla_session::net::ObjectStore(
                        benilla_protocol::messages::ObjectFields::from_pairs(&fields),
                    );
                    let unit = world.spawn((net, Transform::default(), store)).id();
                    (unit, 900_000 + display, 910_000 + display)
                })
                .collect();
            Self { rig, system, units }
        }

        fn swing(&self, attacker: Entity, victim: Option<Entity>) -> SwingMessage {
            SwingMessage {
                attacker,
                victim,
                hit_info: HITINFO_CRITICAL | HITINFO_AFFECTS_VICTIM,
                victim_state: 1,
                damage: 5,
                blocked: 0,
                displayed: true,
                school: 1,
                seq: 0,
            }
        }

        fn heard(&mut self, kit: u32) -> bool {
            self.rig.world.run_system(self.system).unwrap();
            self.rig.out().channels.iter().any(|c| c.kit == kit)
        }

        /// Whether unit `i`'s exertion at a swing's start opened a channel.
        fn exerts(&mut self, i: usize) -> bool {
            let (unit, kit, _) = self.units[i];
            let swing = self.swing(unit, None);
            self.rig.world.write_message(swing);
            self.heard(kit)
        }

        /// Whether unit `i`'s wound vocal at a hit's contact opened a channel.
        fn cries(&mut self, i: usize) -> bool {
            let (unit, _, kit) = self.units[i];
            let attacker = self.rig.world.spawn_empty().id();
            let swing = self.swing(attacker, Some(unit));
            self.rig.world.write_message(SwingImpact {
                swing,
                text_only: false,
                natural: None,
                pos: None,
            });
            self.heard(kit)
        }
    }

    /// `0x746b53`: exertion is on bus 15 for a `MORE_AUDIBLE` creature and 9 for another, each
    /// holding one (`0x9f2268`).
    #[test]
    fn a_more_audible_creature_exerts_on_its_own_bus() {
        let data = benilla_formats::wow_data_or_skip!();
        let unit = |entry| (EntityKind::Unit, entry);
        let mut rig = Vocals::new(&data, &[PLAIN, PLAIN, LOUD, LOUD].map(unit));
        assert!(rig.exerts(0));
        assert!(!rig.exerts(1), "bus 9 is full");
        assert!(rig.exerts(2), "bus 15");
        assert!(!rig.exerts(3), "bus 15 is full");
    }

    /// `0x746b86`: a wound is on bus 16 for a `MORE_AUDIBLE` creature and 11 for another, each
    /// holding two (`0x9f2268`).
    #[test]
    fn a_more_audible_creature_cries_on_its_own_bus() {
        let data = benilla_formats::wow_data_or_skip!();
        let unit = |entry| (EntityKind::Unit, entry);
        let units = [PLAIN, PLAIN, PLAIN, LOUD, LOUD, LOUD].map(unit);
        let mut rig = Vocals::new(&data, &units);
        assert!(rig.cries(0) && rig.cries(1));
        assert!(!rig.cries(2), "bus 11 is full");
        assert!(rig.cries(3) && rig.cries(4), "bus 16");
        assert!(!rig.cries(5), "bus 16 is full");
    }

    /// Bus 12 is our own character's (`0x763234`), possessing or not; a creature we move takes its
    /// template's (`0x746b30`).
    #[test]
    fn a_creature_we_move_cries_on_its_templates_bus() {
        let data = benilla_formats::wow_data_or_skip!();
        let unit = |entry| (EntityKind::Unit, entry);
        let mut units = [PLAIN, PLAIN, PLAIN, LOUD].map(unit).to_vec();
        units.push((EntityKind::Player, 0));
        let mut rig = Vocals::new(&data, &units);
        for moved in [2, 3] {
            let body = rig.units[moved].0;
            rig.rig
                .world
                .entity_mut(body)
                .insert((Embodied, ActiveMover));
        }
        let me = rig.units[4].0;
        rig.rig.world.entity_mut(me).insert(SelfPlayer);
        assert!(rig.cries(0) && rig.cries(1));
        assert!(!rig.cries(2), "on bus 11 with the rest");
        assert!(rig.cries(3), "bus 16");
        assert!(rig.cries(4), "our own, bus 12");
    }
}
