//! Who each unit portrait shows, as `SetPortraitTexture` resolves its unit: read off the game every
//! frame for the booths that bake them ([`crate::ui_host::portrait`]).

use benilla_protocol::EntityKind;
use benilla_session::net::{GuidIndex, NetEntity, ObjectStore, SelfPlayer};
use benilla_ui::script::UiScript;
use bevy::prelude::*;

use super::loot::LootState;
use super::party::GroupState;
use super::quest::QuestGiver;
use super::session::InteractTarget;
use crate::target::Selection;
use crate::ui_host::portrait::{
    creature_temporary_portrait, player_temporary_portrait, BoothPanes, PaneFeed, PortraitSubject,
    PortraitSubjects, SLOTS, TEMPORARY_PORTRAIT,
};
use crate::units::names::NameCache;

pub(crate) fn plugin(app: &mut App) {
    // The portraits draw in the UI render (`0x495410`).
    app.add_systems(
        PostUpdate,
        feed_portrait_subjects
            .in_set(PaneFeed)
            .in_set(crate::game_loop::RenderStep::UiRender),
    );
}

/// Resolve every slot's token to its unit, or to what stands in for a unit not held. The name cache
/// is the only race and sex for a member we hold no object for.
fn feed_portrait_subjects(
    mut subjects: ResMut<PortraitSubjects>,
    selection: Res<Selection>,
    self_q: Query<(Entity, Option<&crate::units::vehicle::Passenger>), With<SelfPlayer>>,
    ent_q: Query<&NetEntity>,
    stores_q: Query<&ObjectStore>,
    (interact, quest_giver, loot): (
        Res<InteractTarget>,
        Option<NonSend<QuestGiver>>,
        // The open loot, whose source `SetLootPortrait` bakes.
        Option<Res<LootState>>,
    ),
    (roster, index, names): (Res<GroupState>, Res<GuidIndex>, Res<NameCache>),
    // What the UI drew last frame.
    panes: Res<BoothPanes>,
    // The VM, whose focus `"focus"` bakes; absent in a UI-less harness.
    vm: Option<NonSend<UiScript>>,
) {
    for token in SLOTS {
        // A unit the object manager does not hold draws the 2D stand-in; `unseen` carries that art.
        let mut unseen: Option<String> = None;
        let mut occupant: Option<u64> = None;
        let unit: Option<Entity> = match token {
            "player" => self_q.single().ok().map(|(e, _)| e),
            "target" => {
                if selection.target.is_none() {
                    // A group member or pet selected by guid alone.
                    (occupant, unseen) = selection
                        .guid
                        .map_or((None, None), |g| unheld_subject(g, &names, &roster));
                }
                selection.target
            }
            // Gated on the UI drawing the slot: its frame ships hidden (`SHOW_TARGET_OF_TARGET`
            // defaults to `"0"`), and ungated it would re-bake on every target switch.
            "targettarget" => panes
                .0
                .contains_key("targettarget")
                .then(|| {
                    selection
                        .target
                        .and_then(|e| stores_q.get(e).ok())
                        .and_then(|s| s.0.unit_target())
                        .filter(|g| *g != 0)
                        .and_then(|g| index.0.get(&g).copied())
                })
                .flatten(),
            "pet" => {
                // The token's unit: our charm, else our summon (`0x60acc3`-`0x60acd3`).
                let guid = self_q
                    .iter()
                    .next()
                    .and_then(|(e, _)| stores_q.get(e).ok())
                    .and_then(|s| s.0.unit_pet_guid())
                    .unwrap_or(0);
                let entity = (guid != 0).then(|| index.0.get(&guid)).flatten().copied();
                if entity.is_none() && guid != 0 {
                    unseen = Some(creature_temporary_portrait());
                }
                entity
            }
            // The interaction NPC, and the quest window's giver (`0x6081b0`), which
            // `QuestFrame_SetPortrait` binds. Only a unit bakes: the binding clears the texture
            // for a held GameObject or item, and draws an unheld player's stand-in (`0x6113e0`).
            "npc" | "questnpc" => {
                let guid = if token == "npc" {
                    interact.0
                } else {
                    quest_giver.as_deref().and_then(QuestGiver::quest_npc)
                };
                match guid
                    .filter(|g| *g != 0)
                    .map(|g| (g, index.0.get(&g).copied()))
                {
                    Some((_, Some(e))) => Some(e).filter(|e| {
                        ent_q
                            .get(*e)
                            .is_ok_and(|n| matches!(n.kind, EntityKind::Player | EntityKind::Unit))
                    }),
                    Some((g, None)) => {
                        (occupant, unseen) = unheld_subject(g, &names, &roster);
                        None
                    }
                    None => None,
                }
            }
            // The seated player's transport (`0x60ac87`) and the focus `[0xbd07d0]`, each gated on
            // the UI drawing it: the stock vehicle art and the focus frame ship hidden.
            "vehicle" | "focus" => {
                let (entity, key, stand_in) = drawn_unit_subject(
                    panes.0.contains_key(token),
                    if token == "vehicle" {
                        super::unit::tokens::seated_vehicle(
                            self_q.iter().next().and_then(|(_, p)| p.copied()),
                        )
                    } else {
                        vm.as_deref().map(benilla_ui::script::UiScript::focus_guid)
                    },
                    |g| index.0.get(&g).copied(),
                    &names,
                    &roster,
                );
                (occupant, unseen) = (key, stand_in);
                entity
            }
            // Gated on the UI drawing it, as `"targettarget"`: no stock file binds it.
            benilla_ui::script::LOOT_PORTRAIT_UNIT => panes
                .0
                .contains_key(token)
                .then(|| {
                    loot.as_ref()
                        .and_then(|l| l.source())
                        .and_then(|g| index.0.get(&g).copied())
                })
                .flatten(),
            // A party member's pet, gated on the UI drawing it as `"targettarget"` is: a slot's
            // frame ships hidden, and an undrawn one would bake for nothing.
            tok if tok.starts_with("partypet") => {
                let (entity, stand_in) = party_pet_subject(
                    &roster,
                    tok,
                    panes.0.contains_key(tok),
                    |g| index.0.get(&g).copied(),
                    |g| index.0.get(&g).and_then(|e| stores_q.get(*e).ok()),
                );
                unseen = stand_in.or(unseen);
                entity
            }
            // Out of range, the stand-in's race and sex come from the name cache.
            tok => {
                let member = tok
                    .strip_prefix("party")
                    .and_then(|n| n.parse::<usize>().ok())
                    .and_then(|n| roster.party_slots().nth(n - 1));
                // The key the handover files under and the cache probe uses.
                occupant = member.map(|m| m.guid);
                let entity = member.and_then(|m| index.0.get(&m.guid)).copied();
                if entity.is_none() {
                    unseen = member.and_then(|m| unheld_subject(m.guid, &names, &roster).1);
                }
                entity
            }
        };
        subjects.set(
            token,
            PortraitSubject {
                unit,
                occupant,
                stand_in: unseen,
            },
        );
    }
}

/// What `SetPortraitTexture` draws for a guid the object manager does not hold (`0x61152f`), as
/// the bake-cache key and the stand-in file: a player guid reads its name-cache record, the cached
/// bake else the race and sex stand-in, and no record draws blank; any other guid is a group pet,
/// whose record takes the pet stand-in.
fn unheld_subject(
    guid: u64,
    names: &NameCache,
    roster: &GroupState,
) -> (Option<u64>, Option<String>) {
    if benilla_protocol::guid::is_player(guid) {
        return match names.player_traits(guid) {
            Some((race, _, sex)) => (
                Some(guid),
                Some(player_temporary_portrait(Some(race), Some(sex))),
            ),
            None => (None, None),
        };
    }
    (
        None,
        roster.pet_record(guid).map(|_| pet_temporary_portrait()),
    )
}

/// `"vehicle"`'s or `"focus"`'s subject, by the token's resolved guid, as the entity to bake, the
/// bake-cache key and the stand-in file: nothing while the UI is not drawing the slot, the held
/// entity, else what `SetPortraitTexture` draws for a guid the object manager does not hold
/// ([`unheld_subject`]). A focus naming nobody names no unit, so it draws blank.
fn drawn_unit_subject(
    drawn: bool,
    guid: Option<u64>,
    held: impl Fn(u64) -> Option<Entity>,
    names: &NameCache,
    roster: &GroupState,
) -> (Option<Entity>, Option<u64>, Option<String>) {
    let Some(guid) = guid.filter(|&g| drawn && g != 0 && g != benilla_ui::script::focus::NOBODY)
    else {
        return (None, None, None);
    };
    match held(guid) {
        Some(e) => (Some(e), None, None),
        None => {
            let (key, stand_in) = unheld_subject(guid, names, roster);
            (None, key, stand_in)
        }
    }
}

/// What `"partypetN"`'s portrait shows, as the entity to bake and the stand-in file: the pet the
/// roster names for that party slot while the UI draws the slot. A pet the client does not hold
/// takes the roster pet's stand-in, and one with no pet record, blank, so neither.
///
/// Deviation: the reference probes a bake cache keyed by the record's display id before the
/// stand-in, so a pet out of view keeps its face. benilla holds no such cache, and
/// [`crate::ui_host::portrait::PortraitBakes`] is keyed by guid for the party slots alone: the
/// stand-in shows.
fn party_pet_subject<'a>(
    roster: &GroupState,
    token: &str,
    drawn: bool,
    entity_of: impl Fn(u64) -> Option<Entity>,
    store_of: impl Fn(u64) -> Option<&'a ObjectStore>,
) -> (Option<Entity>, Option<String>) {
    if !drawn {
        return (None, None);
    }
    let Some(member) = token
        .strip_prefix("partypet")
        .and_then(|n| n.parse::<usize>().ok())
        .and_then(|n| n.checked_sub(1))
        .and_then(|n| roster.party_slots().nth(n))
    else {
        return (None, None);
    };
    let Some(pet) = roster.party_pet_guid(member.guid, store_of(member.guid).map(|s| &s.0)) else {
        return (None, None);
    };
    match entity_of(pet) {
        Some(entity) => (Some(entity), None),
        None => (
            None,
            roster.pet_record(pet).map(|_| pet_temporary_portrait()),
        ),
    }
}

/// A roster pet with no object and no bake under its display id: the reference's creature stand-in,
/// its only.
fn pet_temporary_portrait() -> String {
    format!("{TEMPORARY_PORTRAIT}-Pet.blp")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_party_pet_token_has_a_portrait_slot() {
        for token in super::super::party::PARTY_PET_TOKENS {
            assert!(SLOTS.contains(&token), "{token} has no slot");
        }
    }

    /// The vehicle's and the focus's portrait: the held unit's bake; for a unit not held, a named
    /// player's race and sex stand-in under its guid and blank for a creature, as `0x61152f`; and
    /// nothing while undrawn, unseated, unfocused or focused on nobody.
    #[test]
    fn a_drawn_vehicle_or_focus_bakes_its_unit_else_the_unheld_stand_in() {
        const CART: u64 = 0xF150_0000_0000_0007;
        const FAR: u64 = 0x0000_0000_0000_0042;
        let mut world = World::new();
        let held = world.spawn_empty().id();
        let index = |g: u64| (g == CART).then_some(held);
        let mut names = NameCache::default();
        names.insert_player(FAR, "Brisca".into(), Some((10, 2, 1)));
        let group = GroupState::default();
        let subject = |drawn, guid| drawn_unit_subject(drawn, guid, index, &names, &group);
        assert_eq!(subject(true, Some(CART)), (Some(held), None, None));
        assert_eq!(subject(true, Some(CART + 1)), (None, None, None));
        assert_eq!(
            subject(true, Some(FAR)),
            (
                None,
                Some(FAR),
                Some("Interface\\CharacterFrame\\TemporaryPortrait-Female-BloodElf.blp".into())
            )
        );
        assert_eq!(subject(false, Some(CART)), (None, None, None));
        assert_eq!(subject(true, None), (None, None, None));
        assert_eq!(subject(true, Some(0)), (None, None, None));
        assert_eq!(
            subject(true, Some(benilla_ui::script::focus::NOBODY)),
            (None, None, None)
        );
    }

    /// The party pet's portrait, by what the client holds: the pet's own model while it is held,
    /// the roster pet's stand-in while only its owner's record names it, blank with no record, and
    /// nothing while the UI is not drawing the slot.
    #[test]
    fn a_party_pets_portrait_is_its_bake_else_the_roster_pets_stand_in() {
        use benilla_protocol::messages::{
            member_status, GroupMemberEntry, ObjectFields, PartyMemberStatsInfo,
        };
        const MEMBER: u64 = 0x1001;
        const PET: u64 = 0xF140_0000_0000_0001;
        let mut world = World::new();
        let held = world.spawn_empty().id();
        let summon = |guid: u64| {
            ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_SUMMON, guid as u32),
                (
                    benilla_protocol::field::FIELD_UNIT_SUMMON + 1,
                    (guid >> 32) as u32,
                ),
            ]))
        };
        let group = |status: u8| {
            let mut g = GroupState::default();
            g.apply_list(
                0,
                0,
                vec![GroupMemberEntry {
                    name: "Brisca".into(),
                    guid: MEMBER,
                    status,
                    flags: 0,
                    roles: 0,
                }],
                MEMBER,
                None,
                None,
            );
            g.stats.insert(
                MEMBER,
                PartyMemberStatsInfo {
                    status: Some(status.into()),
                    pet_guid: Some(PET),
                    ..Default::default()
                },
            );
            g
        };
        let subject = |g: &GroupState, drawn: bool, pet_held: bool, owner: Option<&ObjectStore>| {
            party_pet_subject(
                g,
                "partypet1",
                drawn,
                |guid| (pet_held && guid == PET).then_some(held),
                |guid| owner.filter(|_| guid == MEMBER),
            )
        };
        let online = group(member_status::ONLINE);
        let stand_in = Some(pet_temporary_portrait());
        assert!(stand_in
            .as_deref()
            .is_some_and(|f| f.ends_with("TemporaryPortrait-Pet.blp")));

        assert_eq!(
            subject(&online, false, true, None),
            (None, None),
            "not drawn"
        );
        assert_eq!(
            subject(&online, true, true, None),
            (Some(held), None),
            "held"
        );
        assert_eq!(
            subject(&online, true, false, None),
            (None, stand_in.clone()),
            "the record"
        );
        // A held owner names its pet off its descriptor, whatever the record holds.
        let owner = summon(PET);
        assert_eq!(
            subject(&online, true, false, Some(&owner)),
            (None, stand_in)
        );
        let mut no_record = group(member_status::ONLINE);
        no_record.stats.clear();
        assert_eq!(
            subject(&no_record, true, false, Some(&owner)),
            (None, None),
            "a pet with no record is blank"
        );
        let offline = group(member_status::OFFLINE);
        assert_eq!(
            subject(&offline, true, true, None),
            (None, None),
            "an offline owner's pet"
        );
        assert_eq!(
            party_pet_subject(&online, "partypet2", true, |_| Some(held), |_| None),
            (None, None),
            "a slot with no member"
        );
    }

    /// A target the object manager does not hold, a group member or pet selected by guid alone,
    /// draws as `SetPortraitTexture` draws any unheld guid (`0x61152f`): a player off its name
    /// record (the bake key, then the race and sex stand-in), blank with no record; a pet off its
    /// owner's record, the pet stand-in; a stranger's creature guid, blank.
    #[test]
    fn an_unheld_target_draws_its_record_stand_in() {
        use benilla_protocol::messages::{member_status, GroupMemberEntry, PartyMemberStatsInfo};
        const MEMBER: u64 = 0x1001;
        const PET: u64 = 0xF140_0000_0000_0001;
        const MOB: u64 = 0xF130_0000_0000_0002;
        let mut names = NameCache::default();
        let mut group = GroupState::default();
        group.apply_list(
            0,
            0,
            vec![GroupMemberEntry {
                name: "Brisca".into(),
                guid: MEMBER,
                status: member_status::ONLINE,
                flags: 0,
                roles: 0,
            }],
            MEMBER,
            None,
            None,
        );
        group.stats.insert(
            MEMBER,
            PartyMemberStatsInfo {
                status: Some(member_status::ONLINE.into()),
                pet_guid: Some(PET),
                ..Default::default()
            },
        );
        assert_eq!(
            unheld_subject(MEMBER, &names, &group),
            (None, None),
            "no record"
        );
        names.insert_player(MEMBER, "Brisca".into(), Some((10, 2, 1)));
        assert_eq!(
            unheld_subject(MEMBER, &names, &group),
            (
                Some(MEMBER),
                Some("Interface\\CharacterFrame\\TemporaryPortrait-Female-BloodElf.blp".into())
            )
        );
        assert_eq!(
            unheld_subject(PET, &names, &group),
            (None, Some(pet_temporary_portrait()))
        );
        assert_eq!(unheld_subject(MOB, &names, &group), (None, None));
    }
}
