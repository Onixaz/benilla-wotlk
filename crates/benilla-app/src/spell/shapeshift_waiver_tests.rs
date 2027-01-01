//! The type-275 aura waiver (`0x7283a0`) end to end: auras arrive as packets, and the usable
//! verbs, the cast attempt, the cursor's send, the pet's cast and the tooltip read them live.

use benilla_formats::{ShapeshiftForm, SpellCatalog, SpellDisplay};
use benilla_protocol::field::{
    FIELD_OBJECT_TYPE, FIELD_UNIT_BYTES_1, FIELD_UNIT_BYTES_2, FIELD_UNIT_HEALTH,
    FIELD_UNIT_MAXHEALTH, FIELD_UNIT_SUMMON,
};
use benilla_protocol::messages::{ActionButton, AuraRecord, AuraUpdate, ACTION_KIND_SPELL};
use benilla_protocol::{ObjectFields, SessionEvent};
use benilla_ui::script::{LiveState, UiScript};
use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::*;
use crossbeam_channel::Receiver;

use super::cast_target::CastTargeting;
use super::{CastCommit, CastLadder, TargetedBind};
use crate::ui_host::script::live::with_world_view;
use crate::windows::action::{take_refusals, CastFail, Spells};
use crate::windows::spell_info::CallReads;
use benilla_session::net::{
    ClientCommand, GuidIndex, NetCommands, ObjectStore, SelfGuid, SelfPlayer,
};

pub(super) const ME: u64 = 0x10;
pub(super) const PET: u64 = 0xF140_0000_0000_0020;
pub(super) const ASKED: u32 = 900;
/// The waiving aura's spell, and one more for the walks past an aura.
pub(super) const WAIVER: u32 = 901;
pub(super) const OTHER: u32 = 902;
/// A true shapeshift, one whose row carries `0x400`, and two stances (row flag `0x1`).
const BEAST: u8 = 1;
const NO_CASTS: u8 = 2;
const STANCE_A: u8 = 17;
const STANCE_B: u8 = 18;
pub(super) const FAMILY: u32 = 4;
const SHAPESHIFTED: u8 = 0x3d;
const NEEDS_FORM: u8 = 0x56;
pub(super) const NEEDS_STEALTH: u8 = 0x57;
pub(super) const ONLY_STEALTHED: u32 = 0x2_0000;

/// A spell of [`FAMILY`] whose family flags are bit 3 of the first word.
pub(super) fn asked() -> SpellDisplay {
    SpellDisplay {
        spell_family: FAMILY,
        spell_family_flags: 1 << 3,
        ..Default::default()
    }
}

/// An aura spell whose second effect is type 275 and names [`asked`]; its first is another type.
fn waiver() -> SpellDisplay {
    SpellDisplay {
        spell_family: FAMILY,
        effect_apply_aura: [4, 275, 0],
        effect_spell_class_mask: [[0; 3], [1 << 3, 0, 0], [0; 3]],
        ..Default::default()
    }
}
/// [`waiver`]'s flags with its second effect applied.
const APPLIED: u8 = 0b010;

/// Each refusal of the form check on its own: name, spell, form, reason.
fn form_refusals() -> [(&'static str, SpellDisplay, u8, u8); 4] {
    [
        (
            "StancesNot names the form (0x72bafd)",
            SpellDisplay {
                stances_not: 1 << (STANCE_A - 1),
                ..asked()
            },
            STANCE_A,
            SHAPESHIFTED,
        ),
        (
            "Attributes 0x10000 in a shapeshift (0x72bb68)",
            SpellDisplay {
                attributes: 0x1_0000,
                ..asked()
            },
            BEAST,
            SHAPESHIFTED,
        ),
        (
            "the form row's 0x400 (0x72bbc0)",
            asked(),
            NO_CASTS,
            SHAPESHIFTED,
        ),
        (
            "Stances names another stance (0x72bbf5)",
            SpellDisplay {
                stances: 1 << (STANCE_A - 1),
                ..asked()
            },
            STANCE_B,
            NEEDS_FORM,
        ),
    ]
}

/// The auras that waive nothing: another effect applied, a mask that misses, another family,
/// another aura type.
fn idle_auras() -> [(&'static str, SpellDisplay, u8); 4] {
    [
        ("its first effect alone applied", waiver(), 0b001),
        (
            "its mask names another spell",
            SpellDisplay {
                effect_spell_class_mask: [[1 << 3, 0, 0], [1 << 4, 1 << 3, 1 << 3], [1 << 3, 0, 0]],
                ..waiver()
            },
            0b111,
        ),
        (
            "another spell family",
            SpellDisplay {
                spell_family: FAMILY + 1,
                ..waiver()
            },
            APPLIED,
        ),
        (
            "type 262 in place of 275",
            SpellDisplay {
                effect_apply_aura: [4, 262, 0],
                ..waiver()
            },
            APPLIED,
        ),
    ]
}

/// `d`'s form, stealth, family and aura fields alone, so no other leg of a real row answers.
fn gates(d: &SpellDisplay) -> SpellDisplay {
    SpellDisplay {
        attributes: d.attributes & (ONLY_STEALTHED | 0x1_0000),
        attributes_ex2: d.attributes_ex2 & 0x8_0000,
        stances: d.stances,
        stances_not: d.stances_not,
        spell_family: d.spell_family,
        spell_family_flags: d.spell_family_flags,
        effect_apply_aura: d.effect_apply_aura,
        effect_spell_class_mask: d.effect_spell_class_mask,
        ..Default::default()
    }
}

pub(super) struct Rig {
    pub(super) app: App,
    pub(super) sent: Receiver<ClientCommand>,
    pub(super) me: Entity,
}

impl Rig {
    /// Our player in `form`, with `rows` as the spell table and the packet handler in place;
    /// `autoUnshift` off, so every form refusal shows.
    pub(super) fn new(rows: Vec<(u32, SpellDisplay)>, form: u8) -> Self {
        let mut spells = Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(rows.into_iter().collect());
        for (id, flags) in [(BEAST, 0), (NO_CASTS, 0x400), (STANCE_A, 1), (STANCE_B, 1)] {
            let row = ShapeshiftForm {
                flags,
                ..Default::default()
            };
            spells.forms.insert(u32::from(id), row);
        }
        Self::with_spells(spells, form)
    }

    pub(super) fn with_spells(spells: Spells, form: u8) -> Self {
        let (tx, sent) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.insert_resource(NetCommands(tx))
            .insert_resource(spells)
            .insert_resource(SelfGuid(Some(ME)))
            .insert_resource(super::AutoPosture {
                stand: true,
                unshift: false,
            })
            .init_resource::<GuidIndex>()
            .init_resource::<Time<Real>>()
            .init_resource::<crate::items::Items>()
            .init_resource::<crate::units::names::NameCache>()
            .init_resource::<benilla_session::net::Reputations>()
            .init_resource::<crate::target::Selection>()
            .init_resource::<super::AutoSelfCast>()
            .init_resource::<super::PendingCast>()
            .init_resource::<super::QueuedMeleeSpell>()
            .init_resource::<super::Cooldowns>()
            .init_resource::<super::SpellModifiers>()
            .init_resource::<super::AutoRepeatActive>()
            .init_resource::<super::SpellTargeting>()
            .init_resource::<super::HeldForPick>()
            .init_resource::<crate::windows::action::RefusalsSeen>()
            .init_resource::<crate::windows::action::PlayerActions>()
            .init_resource::<crate::windows::action::ActionSlots>()
            .init_resource::<crate::windows::action::usable_cache::UsableCaches>()
            .init_resource::<crate::windows::cast::PressEdges>()
            .init_resource::<crate::ui_host::script::live::UiEvents>()
            .init_resource::<Messages<crate::units::creature_anim::SheathRequest>>()
            .init_resource::<Messages<crate::player::StandStateRequest>>()
            .init_non_send_resource::<crate::ui_host::script::live::UniqueSignals>()
            .add_plugins(crate::units::unit_auras::UnitAurasPlugin);
        let me = app.world_mut().spawn(SelfPlayer).id();
        let mut rig = Self { app, sent, me };
        rig.stream(ME, me, &Self::player(form));
        rig
    }

    fn player(form: u8) -> Vec<(u16, u32)> {
        vec![(FIELD_UNIT_BYTES_2, u32::from(form) << 24)]
    }

    /// `guid`'s descriptor: a living unit with `fields`.
    pub(super) fn stream(&mut self, guid: u64, entity: Entity, fields: &[(u16, u32)]) {
        let mut all = vec![
            (FIELD_OBJECT_TYPE, 0x19),
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_MAXHEALTH, 100),
        ];
        all.extend_from_slice(fields);
        let world = self.app.world_mut();
        world
            .entity_mut(entity)
            .insert(ObjectStore(ObjectFields::from_pairs(&all)));
        world.resource_mut::<GuidIndex>().0.insert(guid, entity);
    }

    /// A pet of ours in `form`, its bar up.
    pub(super) fn pet(&mut self, form: u8) {
        let pet = self.app.world_mut().spawn_empty().id();
        self.stream(PET, pet, &Self::player(form));
        let me = self.me;
        self.stream(
            ME,
            me,
            &[
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ],
        );
        let mut bar = crate::windows::pet::PetBar::default();
        bar.spells.pet_guid = PET;
        self.app.insert_resource(bar);
    }

    /// One aura packet for `unit`: `slot` takes `(spell, flags)` or empties.
    pub(super) fn aura(&mut self, unit: u64, slot: u8, aura: Option<(u32, u8)>) {
        let record = aura.map(|(spell_id, flags)| AuraRecord {
            spell_id,
            flags,
            level: 80,
            stacks: 1,
            caster: Some(unit),
            duration_ms: None,
        });
        let update = AuraUpdate {
            unit,
            all: false,
            slots: vec![(slot, record)],
        };
        crate::net::handlers::dispatch(
            self.app.world_mut(),
            vec![SessionEvent::AuraUpdate(update)],
        );
    }

    /// `IsUsableSpell`'s first return.
    pub(super) fn usable(&mut self, spell: u32, pet: bool) -> bool {
        with_world_view(self.app.world_mut(), |l| l.spell_usable(spell, pet))
            .expect("the walk's inputs")
            .0
    }

    /// The press of `spell` on the live context: the spells and aura cancels sent, and the refusals.
    pub(super) fn press(&mut self, spell: u32, pet: bool) -> (Vec<Sent>, Vec<CastFail>) {
        let world = self.app.world_mut();
        world
            .run_system_once(move |targeting: CastTargeting, mut ladder: CastLadder| {
                if pet {
                    let ctx = targeting.pet_context(PET, None, false);
                    ladder.send_pet(spell, &ctx, PET);
                } else {
                    ladder.send(spell, &targeting.context(), CastCommit::Spell);
                }
            })
            .expect("the press runs");
        self.outcome()
    }

    /// The targeting cursor's click that sends `spell` at `unit`.
    pub(super) fn click(&mut self, spell: u32, unit: u64) -> (Vec<Sent>, Vec<CastFail>) {
        self.click_commit(spell, CastCommit::Spell, unit)
    }

    /// The cursor's click with `commit` as its caster.
    pub(super) fn click_commit(
        &mut self,
        spell: u32,
        commit: CastCommit,
        unit: u64,
    ) -> (Vec<Sent>, Vec<CastFail>) {
        self.app
            .world_mut()
            .run_system_once(move |mut ladder: CastLadder| {
                ladder.commit_targeted(spell, commit, TargetedBind::Unit(unit));
            })
            .expect("the click runs");
        self.outcome()
    }

    pub(super) fn outcome(&mut self) -> (Vec<Sent>, Vec<CastFail>) {
        let world = self.app.world_mut();
        crate::windows::cast::PressEdges::run_tails(world);
        world.insert_resource(super::PendingCast::default());
        let sent = self
            .sent
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::CastSpell { spell_id, .. }
                | ClientCommand::PetCastSpell { spell_id, .. } => Some(Sent::Cast(spell_id)),
                ClientCommand::CancelAura { spell_id } => Some(Sent::Cancel(spell_id)),
                _ => None,
            })
            .collect();
        (sent, take_refusals(world))
    }
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub(super) enum Sent {
    Cast(u32),
    Cancel(u32),
}

/// The press went out, or was refused here with `reason` and sent nothing.
pub(super) fn cast() -> (Vec<Sent>, Vec<CastFail>) {
    (vec![Sent::Cast(ASKED)], vec![])
}
pub(super) fn refused(reason: u8) -> (Vec<Sent>, Vec<CastFail>) {
    (vec![], vec![CastFail::local(ASKED, reason)])
}

/// The usable check's form leg (`0x80b864`) and stealth leg (`0x80b88d`): each refusal lifts with
/// the aura's packet, returns with its removal, and stands under an aura that does not name the spell.
#[test]
fn is_usable_spell_follows_the_waiving_aura_at_every_refusal() {
    let stealth = SpellDisplay {
        attributes: ONLY_STEALTHED,
        ..asked()
    };
    let cases = form_refusals()
        .into_iter()
        .map(|(name, d, form, _)| (name, d, form))
        .chain([("only stealthed (0x72bc44)", stealth, 0)]);
    for (name, d, form) in cases {
        let mut rig = Rig::new(vec![(ASKED, gates(&d)), (WAIVER, waiver())], form);
        assert!(!rig.usable(ASKED, false), "{name}: refused bare");
        rig.aura(ME, 5, Some((WAIVER, APPLIED)));
        assert!(rig.usable(ASKED, false), "{name}: waived");
        rig.aura(ME, 5, None);
        assert!(!rig.usable(ASKED, false), "{name}: refused again");
        for (why, aura, flags) in idle_auras() {
            let mut rig = Rig::new(vec![(ASKED, gates(&d)), (WAIVER, aura)], form);
            rig.aura(ME, 5, Some((WAIVER, flags)));
            assert!(!rig.usable(ASKED, false), "{name}: {why}");
        }
    }
}

/// The cast attempt's form leg (`0x73a0f7`): each refusal carries its reason, lifts under the
/// aura, and stands under an aura that does not name the spell.
#[test]
fn a_press_is_refused_by_the_form_check_unless_the_aura_names_the_spell() {
    for (name, d, form, reason) in form_refusals() {
        let mut rig = Rig::new(vec![(ASKED, gates(&d)), (WAIVER, waiver())], form);
        assert_eq!(rig.press(ASKED, false), refused(reason), "{name}");
        rig.aura(ME, 5, Some((WAIVER, APPLIED)));
        assert_eq!(rig.press(ASKED, false), cast(), "{name}: waived");
        for (why, aura, flags) in idle_auras() {
            let mut rig = Rig::new(vec![(ASKED, gates(&d)), (WAIVER, aura)], form);
            rig.aura(ME, 5, Some((WAIVER, flags)));
            assert_eq!(rig.press(ASKED, false), refused(reason), "{name}: {why}");
        }
    }
}

/// The cast attempt's stealth leg (`0x73a13e`): refused out of stealth, passed by the visibility
/// flag `0x2` (`0x72bc35`) or by the aura (`0x72bc44`).
#[test]
fn a_stealth_only_press_needs_stealth_or_the_naming_aura() {
    let d = SpellDisplay {
        attributes: ONLY_STEALTHED,
        ..asked()
    };
    let mut rig = Rig::new(vec![(ASKED, gates(&d)), (WAIVER, waiver())], 0);
    assert_eq!(rig.press(ASKED, false), refused(NEEDS_STEALTH));
    rig.aura(ME, 5, Some((WAIVER, APPLIED)));
    assert_eq!(rig.press(ASKED, false), cast(), "waived");
    rig.aura(ME, 5, None);
    assert_eq!(rig.press(ASKED, false), refused(NEEDS_STEALTH));
    let me = rig.me;
    rig.stream(ME, me, &[(FIELD_UNIT_BYTES_1, 0x2 << 16)]);
    assert_eq!(rig.press(ASKED, false), cast(), "stealthed");
    // The ghost and untrackable bits of the same byte are not stealth.
    rig.stream(ME, me, &[(FIELD_UNIT_BYTES_1, 0x5 << 16)]);
    assert_eq!(rig.press(ASKED, false), refused(NEEDS_STEALTH));
    for (why, aura, flags) in idle_auras() {
        let mut rig = Rig::new(vec![(ASKED, gates(&d)), (WAIVER, aura)], 0);
        rig.aura(ME, 5, Some((WAIVER, flags)));
        assert_eq!(rig.press(ASKED, false), refused(NEEDS_STEALTH), "{why}");
    }
}

/// The attempt asks the form (`0x73a0f7`) before stealth (`0x73a13e`), and a form the send would
/// drop still reaches the stealth leg (`0x73a132`).
#[test]
fn the_stealth_leg_runs_after_the_form_leg_and_after_an_auto_unshift() {
    let both = SpellDisplay {
        attributes: ONLY_STEALTHED,
        stances: 1 << (STANCE_A - 1),
        ..asked()
    };
    let mut rig = Rig::new(vec![(ASKED, both)], STANCE_B);
    assert_eq!(rig.press(ASKED, false), refused(NEEDS_FORM));

    let shifted = SpellDisplay {
        attributes: ONLY_STEALTHED | 0x1_0000,
        ..asked()
    };
    let shape = SpellDisplay {
        shapeshift_form: Some(u32::from(BEAST)),
        ..Default::default()
    };
    let mut rig = Rig::new(vec![(ASKED, shifted), (OTHER, shape)], BEAST);
    rig.app.insert_resource(super::AutoPosture {
        stand: true,
        unshift: true,
    });
    rig.aura(ME, 0, Some((OTHER, 0x11)));
    assert_eq!(rig.press(ASKED, false), refused(NEEDS_STEALTH));
}

/// A waived refusal passes the whole form check (`0x73a0fe`, `0x80af73`), so with `autoUnshift`
/// on the cast keeps the form that the same press without the aura drops.
#[test]
fn a_waived_cast_keeps_the_form_auto_unshift_would_drop() {
    // A rig each: the first cast's cancel drops the form early (`0x721cf0`).
    let beast = |waived: bool| {
        let d = SpellDisplay {
            attributes: 0x1_0000,
            ..asked()
        };
        let shape = SpellDisplay {
            effect_apply_aura: [36, 0, 0],
            shapeshift_form: Some(u32::from(BEAST)),
            ..Default::default()
        };
        let rows = vec![(ASKED, d), (WAIVER, waiver()), (OTHER, shape)];
        let mut rig = Rig::new(rows, BEAST);
        rig.app.insert_resource(super::AutoPosture {
            stand: true,
            unshift: true,
        });
        // The form's own aura, cancelable (`0x10`).
        rig.aura(ME, 0, Some((OTHER, 0x11)));
        if waived {
            rig.aura(ME, 1, Some((WAIVER, APPLIED)));
        }
        rig
    };
    let drops = (vec![Sent::Cancel(OTHER), Sent::Cast(ASKED)], vec![]);
    assert_eq!(beast(false).press(ASKED, false), drops);
    assert_eq!(beast(false).click(ASKED, ME), drops);
    assert_eq!(beast(true).press(ASKED, false), cast());
    assert_eq!(beast(true).click(ASKED, ME), cast());
}

/// The send asks the form check again for a cursor's click (`0x80af6c`), with the waiver, and has
/// no stealth check.
#[test]
fn a_cursor_click_asks_the_form_check_and_no_stealth_check() {
    for (name, d, form, reason) in form_refusals() {
        let mut rig = Rig::new(vec![(ASKED, d), (WAIVER, waiver())], form);
        assert_eq!(rig.click(ASKED, ME), refused(reason), "{name}");
        rig.aura(ME, 5, Some((WAIVER, APPLIED)));
        assert_eq!(rig.click(ASKED, ME), cast(), "{name}: waived");
    }
    let stealth = SpellDisplay {
        attributes: ONLY_STEALTHED,
        ..asked()
    };
    let mut rig = Rig::new(vec![(ASKED, stealth)], 0);
    assert_eq!(rig.click(ASKED, ME), cast());
}

/// Both checks run on the casting unit (`0x73a0f5`, `0x73a13c`, `0x80b862`): the pet's aura waives
/// the pet's cast and its usable walk, the player's does not.
#[test]
fn a_pets_cast_reads_the_pets_auras_not_the_players() {
    let form = SpellDisplay {
        stances: 1 << (STANCE_A - 1),
        ..asked()
    };
    let stealth = SpellDisplay {
        attributes: ONLY_STEALTHED,
        ..asked()
    };
    for (d, reason) in [(form, NEEDS_FORM), (stealth, NEEDS_STEALTH)] {
        let mut rig = Rig::new(vec![(ASKED, d), (WAIVER, waiver())], 0);
        rig.pet(0);
        rig.aura(ME, 5, Some((WAIVER, APPLIED)));
        assert_eq!(rig.press(ASKED, true), refused(reason), "ours, not its");
        assert!(!rig.usable(ASKED, true) && rig.usable(ASKED, false));
        rig.aura(ME, 5, None);
        rig.aura(PET, 5, Some((WAIVER, APPLIED)));
        assert_eq!(rig.press(ASKED, true), cast(), "its own");
        assert!(rig.usable(ASKED, true) && !rig.usable(ASKED, false));
    }
}

/// The aura walk (`0x7283a0`) goes on past an aura of no known spell (`0x728430`), one that names
/// nothing, and an effect that misses (`0x7284a2`), to a later effect of a later aura.
#[test]
fn the_waiver_is_found_past_auras_and_effects_that_miss() {
    let d = SpellDisplay {
        stances: 1 << (STANCE_A - 1),
        ..asked()
    };
    let idle = SpellDisplay {
        effect_spell_class_mask: [[0; 3], [1 << 4, 0, 0], [0; 3]],
        ..waiver()
    };
    // Three effects of the type: the first misses, the second is not applied, the third names it.
    let late = SpellDisplay {
        effect_apply_aura: [275; 3],
        effect_spell_class_mask: [[1 << 4, 0, 0], [1 << 3, 0, 0], [1 << 3, 0, 0]],
        ..waiver()
    };
    let mut rig = Rig::new(vec![(ASKED, d), (WAIVER, idle), (OTHER, late)], 0);
    rig.aura(ME, 0, Some((77, 0b111)));
    rig.aura(ME, 1, Some((WAIVER, 0b111)));
    rig.aura(ME, 2, Some((OTHER, 0b001)));
    assert!(!rig.usable(ASKED, false), "no applied effect names it");
    rig.aura(ME, 2, Some((OTHER, 0b101)));
    assert!(rig.usable(ASKED, false), "the third effect does");
    assert_eq!(rig.press(ASKED, false), cast());
}

/// The mask test (`0x7fdf00`) pairs word with word over all three, each effect with its own words
/// (`0x7fde80`).
#[test]
fn the_class_mask_pairs_each_word_with_the_same_family_flag_word() {
    for effect in 0..3 {
        for word in 0..3 {
            for flag_word in 0..3u32 {
                let d = SpellDisplay {
                    stances: 1 << (STANCE_A - 1),
                    spell_family_flags: 1u128 << (32 * flag_word + 31),
                    ..asked()
                };
                let mut aura = SpellDisplay {
                    effect_apply_aura: [0; 3],
                    effect_spell_class_mask: [[0; 3]; 3],
                    ..waiver()
                };
                aura.effect_apply_aura[effect] = 275;
                aura.effect_spell_class_mask[effect][word] = 1 << 31;
                let mut rig = Rig::new(vec![(ASKED, d), (WAIVER, aura)], 0);
                rig.aura(ME, 0, Some((WAIVER, 1 << effect)));
                assert_eq!(
                    rig.usable(ASKED, false),
                    word == flag_word as usize,
                    "effect {effect}, mask word {word}, flag word {flag_word}"
                );
            }
        }
    }
}

/// A type-275 effect coming or going runs its own usable update (`0x724a20`, `0x71ea1e`) ahead of
/// the packet reader's (`0x72fbfb`), and an `ACTIONBAR_UPDATE_USABLE` listener already reads the
/// new answer.
#[test]
fn the_waiving_auras_packet_repaints_the_bar_as_it_comes_and_goes() {
    let d = SpellDisplay {
        stances: 1 << (STANCE_A - 1),
        ..asked()
    };
    let plain = SpellDisplay {
        effect_apply_aura: [0, 4, 0],
        ..waiver()
    };
    let mut rig = Rig::new(
        vec![(ASKED, d), (WAIVER, waiver()), (OTHER, plain)],
        STANCE_B,
    );
    let button = ActionButton {
        slot: 0,
        action: ASKED,
        kind: ACTION_KIND_SPELL,
    };
    let world = rig.app.world_mut();
    world
        .resource_mut::<crate::windows::action::ActionSlots>()
        .buttons
        .insert(0, button);
    let script = UiScript::new().expect("VM");
    script
        .run(
            "seen = '' \
             local f = CreateFrame('Frame') \
             f:RegisterEvent('ACTIONBAR_UPDATE_USABLE') \
             f:RegisterEvent('SPELL_UPDATE_USABLE') \
             f:SetScript('OnEvent', function(self, event) \
                 local bar = event == 'ACTIONBAR_UPDATE_USABLE' and 'bar' or 'spell' \
                 seen = seen .. bar .. (IsUsableAction(1) and '+' or '-') .. ' ' \
             end)",
        )
        .expect("the listener");
    world.insert_non_send_resource(script);
    let seen = |rig: &mut Rig| -> String {
        let script = rig.app.world().non_send_resource::<UiScript>();
        let seen: String = script.eval("return seen").expect("the record");
        script.run("seen = ''").expect("the reset");
        seen
    };
    rig.aura(ME, 5, Some((WAIVER, APPLIED)));
    assert_eq!(seen(&mut rig), "bar+ spell+ spell+ ");
    rig.aura(ME, 6, Some((OTHER, APPLIED)));
    assert_eq!(
        seen(&mut rig),
        "spell+ ",
        "another type has no update of its own"
    );
    rig.aura(ME, 5, None);
    assert_eq!(seen(&mut rig), "bar- spell- spell- ");
}

/// The tooltip's form line (`0x624c0d`) asks the waiver on the unit the tooltip is for: ours, or
/// the pet for a pet spell.
#[test]
fn the_tooltips_form_line_reads_its_own_units_auras() {
    let d = SpellDisplay {
        name: "Asked".into(),
        stances: 1 << (STANCE_A - 1),
        ..asked()
    };
    let mut rig = Rig::new(vec![(ASKED, d), (WAIVER, waiver())], 0);
    rig.pet(0);
    let met = |rig: &mut Rig, pet: bool| {
        with_world_view(rig.app.world_mut(), |l| {
            l.spell_tooltip(ASKED, pet, false, &|_| None)
        })
        .expect("the view")
        .form_met
    };
    assert!(!met(&mut rig, false) && !met(&mut rig, true));
    rig.aura(ME, 5, Some((WAIVER, APPLIED)));
    assert!(met(&mut rig, false) && !met(&mut rig, true), "ours");
    rig.aura(ME, 5, None);
    rig.aura(PET, 5, Some((WAIVER, APPLIED)));
    assert!(!met(&mut rig, false) && met(&mut rig, true), "the pet's");
}

/// On the real tables: Charge outside its stance under Warbringer, and Ambush out of stealth
/// under Shadow Dance.
#[test]
fn the_real_carriers_waive_the_real_spells() {
    const CHARGE: u32 = 100;
    const WARBRINGER: u32 = 57499;
    const AMBUSH: u32 = 8676;
    const SHADOW_DANCE: u32 = 51713;
    let Some(mut spells) = crate::windows::action::real_spells() else {
        return;
    };
    let applied = |id: u32| {
        let types = spells.catalog.get(id).expect("the aura").effect_apply_aura;
        1u8 << types
            .iter()
            .position(|&t| t == 275)
            .expect("its 275 effect")
    };
    let (warbringer, dance) = (applied(WARBRINGER), applied(SHADOW_DANCE));
    let ids = [CHARGE, AMBUSH, WARBRINGER, SHADOW_DANCE];
    let rows = ids.map(|id| (id, gates(spells.catalog.get(id).expect("the row"))));
    spells.catalog = SpellCatalog::from_displays(rows.into_iter().collect());
    let mut rig = Rig::with_spells(spells, STANCE_B);
    let both = |rig: &mut Rig| (rig.usable(CHARGE, false), rig.usable(AMBUSH, false));
    assert_eq!(both(&mut rig), (false, false));
    rig.aura(ME, 0, Some((WARBRINGER, warbringer)));
    assert_eq!(both(&mut rig), (true, false));
    rig.aura(ME, 0, Some((SHADOW_DANCE, dance)));
    assert_eq!(both(&mut rig), (false, true));
}
