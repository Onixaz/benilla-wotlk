//! 3.3.5a's vendor price discount (`0x7279a0`), which the client takes off the two prices it
//! computes from its own DBCs: the repair cost and the taxi map's fare. Purely reputation-based
//! when the vendor's faction has a reputation slot (`rep_index >= 0`): Friendly 5%, Honored 10%,
//! Revered 15%, Exalted 20%, and 0 otherwise; no PvP rank term exists in 3.3.5a.

use benilla_session::net::{ObjectStore, Reputations};

use super::{ring_reaction, Factions, GroupMembers};

/// The four f32 discount constants at `0x727a27`-`0x727a54` (`0x9f1958`, `0xa349f0`, `0x9f23d4`,
/// `0x9e8d84`).
fn price_discount(reaction: u8) -> f64 {
    match reaction {
        4 => f64::from(0.05f32),
        5 => f64::from(0.10f32),
        6 => f64::from(0.15f32),
        7 => f64::from(0.20f32),
        _ => 0.0,
    }
}

/// [`price_discount`] for `vendor` and `player` (`0x7279a0`): requires the vendor's
/// `FactionTemplate.dbc` row to point to a `Faction.dbc` row with a reputation slot
/// (`0x7279fe`-`0x727a0b`), then switches on the vendor's reaction toward the player (`0x7251c0`,
/// [`ring_reaction`]) less 4, unsigned, in `0..=3` (`0x727a18`-`0x727a20`), so a reaction above
/// Exalted, which only the party rung's uncapped leg can answer, earns 0.
pub(crate) fn vendor_price_discount(
    factions: Option<&Factions>,
    reputations: &Reputations,
    party: &dyn GroupMembers,
    vendor: &ObjectStore,
    player: &ObjectStore,
) -> f64 {
    let Some(catalog) = factions.map(Factions::catalog) else {
        return 0.0;
    };
    let Some(tpl_id) = vendor.0.unit_faction_template() else {
        return 0.0;
    };
    let Some(tpl) = catalog.template(tpl_id) else {
        return 0.0;
    };
    if catalog.reputation_faction(tpl.faction).is_none() {
        return 0.0;
    }
    price_discount(ring_reaction(
        factions,
        reputations,
        party,
        Some(vendor),
        Some(player),
    ))
}

/// A fixture off the install's `Faction.dbc`: the catalog, a `FactionTemplate` of Stormwind
/// (faction 72, which has a reputation slot) and a reputation table putting a human warrior
/// (`UNIT_FIELD_BYTES_0` = [`HUMAN_WARRIOR`]) at `total` standing with it.
#[cfg(test)]
pub(crate) fn stormwind_fixture(
    chain: &mut benilla_formats::Chain,
    total: i32,
) -> (Factions, u32, Reputations) {
    const STORMWIND: u32 = 72;
    let catalog = benilla_formats::load_faction_catalog(chain).expect("Faction.dbc");
    let template = (1u32..4096)
        .find(|&id| catalog.template(id).is_some_and(|t| t.faction == STORMWIND))
        .expect("a Stormwind template");
    let info = catalog
        .reputation_faction(STORMWIND)
        .expect("Stormwind has a reputation slot");
    let slot = usize::try_from(info.rep_index).expect("a slot index");
    let mut reps = Reputations(vec![(0u8, 0i32); slot + 1], Vec::new(), Default::default());
    // The base column as a human warrior's world entry writes it.
    reps.2 .0[slot] = (STORMWIND, info.base_for(1, 1));
    reps.0[slot].1 = total - reps.standing(info.rep_index);
    (Factions::from_catalog(catalog), template, reps)
}

/// `UNIT_FIELD_BYTES_0` of a human (race 1) warrior (class 1), for [`stormwind_fixture`].
#[cfg(test)]
pub(crate) const HUMAN_WARRIOR: u32 = 1 | (1 << 8);

/// A human warrior player as the reaction legs read one: [`HUMAN_WARRIOR`], the human template 1,
/// and `UNIT_FIELD_FLAGS` bit 3, which every player carries (`0x71f7cc`).
#[cfg(test)]
pub(crate) fn human_warrior_fields() -> [(u16, u32); 3] {
    [
        (benilla_protocol::field::FIELD_UNIT_BYTES_0, HUMAN_WARRIOR),
        (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
        (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::field::{FIELD_UNIT_FACTIONTEMPLATE, FIELD_UNIT_FLAGS};
    use benilla_protocol::ObjectFields;

    /// The five f32 constants `0x7279a0` loads widened to f64.
    const ZERO: u64 = 0;
    const D05: u64 = (0.05f32 as f64).to_bits();
    const D10: u64 = (0.10f32 as f64).to_bits();
    const D15: u64 = (0.15f32 as f64).to_bits();
    const D20: u64 = (0.20f32 as f64).to_bits();

    /// `0x7279a0`: Friendly 5%, Honored 10%, Revered 15%, Exalted 20%, Neutral or below 0.
    #[test]
    fn the_discount_scales_by_reputation_standing() {
        for (reaction, want) in [
            (0u8, ZERO),
            (3, ZERO),
            (4, D05),
            (5, D10),
            (6, D15),
            (7, D20),
            (8, ZERO),
        ] {
            let got = price_discount(reaction);
            assert_eq!(got.to_bits(), want, "reaction {reaction}: got {got:e}");
        }
    }

    const PLAYER_BYTES_3: u16 = benilla_protocol::field::FIELD_PLAYER_BYTES_3;
    const PLAYER_FIELD_BYTES: u16 = benilla_protocol::field::FIELD_PLAYER_FIELD_BYTES;
    const UNIT_FLAG_PVP: u32 = 0x1000;

    /// No player byte discounts in 3.3.5a (`0x7279a0`): without a faction catalog (or a vendor
    /// faction without a reputation slot) the discount is always 0.
    #[test]
    fn no_player_rank_byte_discounts() {
        let reps = Reputations::default();
        let store = |pairs: &[(u16, u32)]| ObjectStore(ObjectFields::from_pairs(pairs));
        let pvp_vendor = store(&[(FIELD_UNIT_FLAGS, UNIT_FLAG_PVP)]);
        let rank_8 = store(&[(PLAYER_BYTES_3, 8 << 24), (PLAYER_FIELD_BYTES, 8 << 24)]);
        let disc =
            vendor_price_discount(None, &reps, &crate::target::NoGroup, &pvp_vendor, &rank_8);
        assert_eq!(disc.to_bits(), ZERO);
    }

    /// The reputation discount (`0x7279a0`) reads the vendor's reaction to the player: Neutral (0)
    /// earns 0, Friendly (3000) 5%, Honored (9000) 10%, Revered (21000) 15%, Exalted (42000) 20%.
    #[test]
    fn the_reputation_term_is_the_vendors_reaction_to_the_player() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        for (total, want) in [
            (0, ZERO),
            (2999, ZERO),
            (3000, D05),
            (8999, D05),
            (9000, D10),
            (21000, D15),
            (42000, D20),
        ] {
            let (factions, template, reps) = stormwind_fixture(&mut chain, total);
            let vendor = ObjectStore(ObjectFields::from_pairs(&[(
                FIELD_UNIT_FACTIONTEMPLATE,
                template,
            )]));
            let me = ObjectStore(ObjectFields::from_pairs(&human_warrior_fields()));
            let got = vendor_price_discount(
                Some(&factions),
                &reps,
                &crate::target::NoGroup,
                &vendor,
                &me,
            );
            assert_eq!(got.to_bits(), want, "standing {total}: got {got:e}");
        }
    }

    /// The discount reads the vendor's reaction uncapped above Exalted: a grouped vendor whose
    /// faction the server forces to 9 answers 9 through the party leg (`0x725333`), which is past
    /// the switch (`0x727a1b`), so it earns 0, not Exalted's 20%.
    #[test]
    fn a_reaction_forced_above_exalted_earns_no_discount() {
        use benilla_protocol::field::{FIELD_OBJECT_GUID, FIELD_OBJECT_TYPE};

        struct Mate;
        impl GroupMembers for Mate {
            fn is_member(&self, guid: u64) -> bool {
                guid == 8
            }
        }

        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let (factions, template, mut reps) = stormwind_fixture(&mut chain, 42000);
        reps.1 = vec![(72, 9)];
        let vendor = ObjectStore(ObjectFields::from_pairs(&[
            (FIELD_OBJECT_GUID, 8),
            (FIELD_OBJECT_TYPE, 0x19),
            (FIELD_UNIT_FACTIONTEMPLATE, template),
            (FIELD_UNIT_FLAGS, 0x8),
        ]));
        let mut me = human_warrior_fields().to_vec();
        me.extend([(FIELD_OBJECT_GUID, 7), (FIELD_OBJECT_TYPE, 0x19)]);
        let me = ObjectStore(ObjectFields::from_pairs(&me));
        let got = vendor_price_discount(Some(&factions), &reps, &Mate, &vendor, &me);
        assert_eq!(got.to_bits(), ZERO, "got {got:e}");
    }
}
