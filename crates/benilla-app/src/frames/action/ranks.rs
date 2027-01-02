//! Keeps each spell slot on the highest rank of its chain the book holds, and sends each move. A
//! chain is `SkillLineAbility.dbc`'s `forward_spellid`, the column the server's supersede reads;
//! caster ranks are unchained, so a deliberate down-rank is never moved. Deviation: this runs on
//! every book or bar change, where the reference re-points slots in memory only on
//! `SMSG_SUPERCEDED_SPELL`, because vmangos never rewrites stored slots on a rank-up
//! (`Player::AddSpell`), drops superseded ranks from the book (`Player.cpp:3463`) and sends no
//! supersede while loading (`Player.cpp:3704`), so a stored slot can name a spell the character no
//! longer knows.

use bevy::prelude::*;

use benilla_protocol::messages::ACTION_KIND_SPELL;

use super::{ActionSlots, PlayerActions};
use crate::frames::spellbook::SkillLines;
use benilla_session::net::{ClientCommand, NetCommands};

/// Re-points each spell slot at the highest known rank of its chain and sends the move, so the
/// server's stored copy is fixed too; each slot signals before the next is written, as the
/// supersede's walk does (`0x5aafd0`). Runs on `dirty`.
pub(super) fn normalize_action_ranks(world: &mut World) {
    let fixes = crate::ui_host::script_calls::step_ran(world.run_system_cached(rank_fixes));
    for fix in fixes.unwrap_or_default() {
        if move_slot(world, fix) {
            super::slots::slot_changed(world, fix.slot);
            crate::ui_host::script::live::fire_handler_events(world);
        }
    }
}

/// One slot's move up or down its chain.
#[derive(Clone, Copy)]
struct RankFix {
    slot: u8,
    was: u32,
    top: u32,
}

/// The moves the bar owes in slot order, `dirty` spent. An empty book yields none, so a bar arriving first is
/// harmless.
fn rank_fixes(
    mut actions: ResMut<PlayerActions>,
    mut bar: ResMut<ActionSlots>,
    skill_lines: Option<Res<SkillLines>>,
) -> Vec<RankFix> {
    let Some(skill_lines) = skill_lines else {
        return Vec::new();
    };
    if !actions.dirty && !bar.dirty {
        return Vec::new();
    }
    actions.dirty = false;
    bar.dirty = false;
    let mut fixes: Vec<_> = bar
        .buttons
        .values()
        .filter(|b| b.kind == ACTION_KIND_SPELL)
        .filter_map(|b| {
            let top = skill_lines
                .catalog
                .highest_known_rank(b.action, &actions.spells)?;
            (top != b.action).then_some(RankFix {
                slot: b.slot,
                was: b.action,
                top,
            })
        })
        .collect();
    fixes.sort_unstable_by_key(|fix| fix.slot);
    fixes
}

/// Write and send one move; false where an earlier slot's listener has since changed the slot,
/// whose own write asks for another pass.
fn move_slot(world: &mut World, RankFix { slot, was, top }: RankFix) -> bool {
    let mut bar = world.resource_mut::<ActionSlots>();
    let Some(button) = bar
        .buttons
        .get_mut(&slot)
        .filter(|b| b.kind == ACTION_KIND_SPELL && b.action == was)
    else {
        return false;
    };
    button.action = top;
    let packed = top | (u32::from(button.kind) << 24);
    info!("ui_action: bar slot {slot} rank-normalized {was} -> {top}");
    let _ = world
        .resource::<NetCommands>()
        .0
        .send(ClientCommand::SetActionButton {
            button: slot,
            packed,
        });
    true
}

#[cfg(test)]
mod tests {
    use benilla_protocol::messages::{ActionButton, ACTION_KIND_ITEM, ACTION_KIND_MACRO};
    use crossbeam_channel::Receiver;

    use super::*;

    /// Sinister Strike's chain, ranks 1 to 8.
    const SS: [u32; 8] = [1752, 1757, 1758, 1759, 1760, 8621, 11293, 11294];

    /// These run against the real `SkillLineAbility.dbc`: the chain is what is under test.
    fn client_data() -> Option<std::path::PathBuf> {
        let data = benilla_formats::wow_data_or_skip!(None);
        Some(data)
    }

    fn spell_button(slot: u8, action: u32) -> ActionButton {
        ActionButton {
            slot,
            action,
            kind: ACTION_KIND_SPELL,
        }
    }

    /// Runs the pass once; returns the store and the `(button, packed)` pairs sent.
    fn normalize(
        data: &std::path::Path,
        buttons: &[ActionButton],
        spells: &[u32],
    ) -> (ActionSlots, Vec<(u8, u32)>) {
        let mut chain = benilla_formats::open_chain(data).expect("open chain");
        let catalog = benilla_formats::load_skill_line_catalog(&mut chain).expect("skill lines");

        let (tx, rx): (_, Receiver<ClientCommand>) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.insert_resource(PlayerActions {
            spells: spells.iter().copied().collect(),
            dirty: true,
            ..Default::default()
        })
        .insert_resource(ActionSlots {
            buttons: buttons.iter().map(|b| (b.slot, *b)).collect(),
            ..Default::default()
        })
        .insert_resource(SkillLines {
            catalog: catalog.into(),
        })
        .insert_resource(NetCommands(tx))
        .add_systems(Update, normalize_action_ranks);
        app.update();

        let sent = rx
            .try_iter()
            .map(|c| match c {
                ClientCommand::SetActionButton { button, packed } => (button, packed),
                _ => panic!("the rank pass sends nothing but SetActionButton"),
            })
            .collect();
        let store = app.world_mut().remove_resource::<ActionSlots>().unwrap();
        (store, sent)
    }

    #[test]
    fn a_stale_rank_1_slot_moves_to_the_known_rank_and_persists() {
        let Some(data) = client_data() else { return };
        let (store, sent) = normalize(&data, &[spell_button(0, 1752)], &[11294]);
        assert_eq!(store.buttons[&0].action, 11294, "slot 1 holds rank 8");
        assert_eq!(sent, vec![(0, 11294)]);
    }

    #[test]
    fn every_wrong_rank_converges_and_the_right_one_stays_put() {
        let Some(data) = client_data() else { return };
        let buttons: Vec<ActionButton> = SS
            .iter()
            .enumerate()
            .map(|(i, &id)| spell_button(i as u8, id))
            .collect();
        // Rank 4 (spell 1759) known: ranks 1-3 move up to it, ranks 5-8 down.
        let (store, sent) = normalize(&data, &buttons, &[1759]);
        for slot in 0..8u8 {
            assert_eq!(store.buttons[&slot].action, 1759, "slot {slot}");
        }
        assert_eq!(sent.len(), 7, "one send per moved slot (slot 3 was right)");
        assert!(!sent.iter().any(|(b, _)| *b == 3));
    }

    /// Fireball's ranks 1 and 2 (133, 143) carry no `forward_spellid`.
    #[test]
    fn an_unchained_caster_rank_is_left_alone() {
        let Some(data) = client_data() else { return };
        let (store, sent) = normalize(&data, &[spell_button(0, 133)], &[133, 143]);
        assert_eq!(store.buttons[&0].action, 133);
        assert!(sent.is_empty(), "nothing to persist");
    }

    #[test]
    fn an_unknown_chain_leaves_the_slot_untouched() {
        let Some(data) = client_data() else { return };
        let (store, sent) = normalize(&data, &[spell_button(0, 1752)], &[]);
        assert_eq!(store.buttons[&0].action, 1752);
        assert!(sent.is_empty());
    }

    #[test]
    fn macro_and_item_slots_are_never_walked() {
        let Some(data) = client_data() else { return };
        let buttons = [
            ActionButton {
                slot: 0,
                action: 1752,
                kind: ACTION_KIND_MACRO,
            },
            ActionButton {
                slot: 1,
                action: 1752,
                kind: ACTION_KIND_ITEM,
            },
        ];
        let (store, sent) = normalize(&data, &buttons, &[11294]);
        assert_eq!(store.buttons[&0].action, 1752);
        assert_eq!(store.buttons[&1].action, 1752);
        assert!(sent.is_empty());
    }

    #[test]
    fn a_correct_bar_sends_nothing() {
        let Some(data) = client_data() else { return };
        // Rank 8 on the bar, plus the auto-attack (no `SkillLineAbility` row at all).
        let buttons = [
            spell_button(0, 11294),
            spell_button(1, super::super::SPELL_ATTACK),
        ];
        let (_, sent) = normalize(&data, &buttons, &[11294, super::super::SPELL_ATTACK]);
        assert!(sent.is_empty());
    }

    use crate::frames::lua_api::calls::raise_step_tests::RaiseRig;

    /// Two chains, 101 to 102 and 201 to 202, whose top ranks alone are known, their first ranks on
    /// slots 0 and 1; each event's listener reads both slots' spells.
    fn two_stale_slots() -> (RaiseRig, Receiver<ClientCommand>) {
        let row = |forward_spell_id| benilla_formats::SlaInfo {
            skill_id: 1,
            req_skill_value: 0,
            forward_spell_id,
            trivial_low: 0,
            trivial_high: 0,
        };
        let mut rig = RaiseRig::new(
            &["ACTIONBAR_SLOT_CHANGED"],
            "(...), (select(4, GetActionInfo(1))), (select(4, GetActionInfo(2)))",
        );
        let (tx, rx) = crossbeam_channel::unbounded();
        let world = rig.world();
        world.insert_resource(NetCommands(tx));
        world.insert_resource(SkillLines {
            catalog: benilla_formats::SkillLineCatalog::from_abilities([
                (101, row(102)),
                (102, row(0)),
                (201, row(202)),
                (202, row(0)),
            ])
            .into(),
        });
        let mut actions = world.resource_mut::<PlayerActions>();
        actions.spells = [102, 202].into();
        actions.dirty = true;
        world.resource_mut::<ActionSlots>().buttons = [(0, 101), (1, 201)]
            .map(|(slot, spell)| (slot, spell_button(slot, spell)))
            .into();
        (rig, rx)
    }

    fn sent(rx: &Receiver<ClientCommand>) -> Vec<(u8, u32)> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::SetActionButton { button, packed } => Some((button, packed)),
                _ => None,
            })
            .collect()
    }

    /// Each slot signals before the next is written, in slot order, as the supersede's walk does
    /// (`0x5aafd0`), and before any later system runs.
    #[test]
    fn each_moved_slot_signals_before_the_next_moves() {
        let (mut rig, rx) = two_stale_slots();
        assert_eq!(
            rig.frame(normalize_action_ranks),
            [
                "ACTIONBAR_SLOT_CHANGED 1 102 201 1",
                "ACTIONBAR_SLOT_CHANGED 2 102 202 1"
            ]
        );
        assert_eq!(sent(&rx), [(0, 102), (1, 202)]);
    }

    /// A slot an earlier slot's listener emptied stays empty: the walk reads it as it reaches it.
    #[test]
    fn a_slot_a_listener_emptied_is_not_filled_again() {
        let (mut rig, rx) = two_stale_slots();
        rig.lua("function REACT(_, slot) if slot == 1 then PickupAction(2) end end");
        rig.frame(normalize_action_ranks);
        assert!(!rig
            .world()
            .resource::<ActionSlots>()
            .buttons
            .contains_key(&1));
        assert_eq!(sent(&rx), [(0, 102), (1, 0)]);
    }
}
