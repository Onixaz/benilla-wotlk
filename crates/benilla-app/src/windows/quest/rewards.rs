//! The quest rewards 12340 computes client-side, for the quest frame (from the panel packet) and
//! the quest log (from the template): the XP a quest is worth at the player's level, the honor
//! its multiplier scales, the title's text, and the reputation lines with their spillover.

use benilla_ui::frames::quest::rewards::{
    quest_log_honor, quest_log_xp, reward_factions, title_text, AURA_MOD_XP_QUEST_PCT,
};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_formats::QuestRewardTables;
use benilla_protocol::messages::{
    ObjectFields, QuestExtraRewards, QuestReputationRewards, QuestTemplate,
};
use benilla_ui::script::QuestRewardExtras;

use crate::units::unit_auras::UnitAuras;
use crate::windows::action::Spells;
use benilla_session::net::SelfPlayer;

/// The quest reward tables; absent without client data, when every extra reads 0.
#[derive(Resource)]
pub(crate) struct QuestRewardTablesRes(pub(crate) QuestRewardTables);

/// Startup: reads the reward tables off the patch chain.
pub(crate) fn load_quest_reward_tables(
    mut commands: Commands,
    assets: Option<Res<benilla_assets::WorldAssets>>,
) {
    use benilla_assets::LockRecover;
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_quest_reward_tables(&mut chain)
    };
    match loaded {
        Ok(t) => commands.insert_resource(QuestRewardTablesRes(t)),
        Err(e) => warn!("ui_quest: quest reward tables failed to load: {e:#}"),
    }
}

/// What the reward extras read beside the template or panel.
#[derive(SystemParam)]
pub(crate) struct RewardInputs<'w, 's> {
    tables: Option<Res<'w, QuestRewardTablesRes>>,
    factions: Option<Res<'w, crate::target::Factions>>,
    reputations: Option<Res<'w, benilla_session::net::Reputations>>,
    auras: Query<'w, 's, Ref<'static, UnitAuras>, With<SelfPlayer>>,
}

impl RewardInputs<'_, '_> {
    /// A faction's raw standing, as the reference's reputation lookup (`0x5d05b0`) reads it: the
    /// wire slot plus the store's base, 0 without a slot.
    pub(crate) fn standing(&self, faction: u32) -> i32 {
        let Some(catalog) = self.factions.as_ref().map(|f| f.catalog()) else {
            return 0;
        };
        let Some(row) = catalog.faction_row(faction) else {
            return 0;
        };
        self.reputations
            .as_ref()
            .map_or(0, |r| r.standing(row.rep_index))
    }

    fn factions(&self, rep: &QuestReputationRewards, mask: u32) -> Vec<(u32, i32)> {
        match (self.tables.as_ref(), self.factions.as_ref()) {
            (Some(t), Some(f)) => {
                reward_factions(rep, mask, &t.0, f.catalog(), &|id| self.standing(id))
            }
            _ => Vec::new(),
        }
    }

    /// A reputation objective's leaderboard inputs (`0x5e1460`'s reputation arm): the faction's
    /// name, the player's rank and the needed rank (0..=7), and whether the standing meets the
    /// amount. `None` with no objective or no `Faction.dbc` row.
    pub(crate) fn rep_objective(&self, t: &QuestTemplate) -> Option<(String, u8, u8, bool)> {
        let faction = t.rep_objective_faction;
        if faction == 0 {
            return None;
        }
        let name = self
            .factions
            .as_ref()?
            .catalog()
            .faction_name_or_empty(faction)?
            .to_string();
        let amount = t.rep_objective_value as i32;
        let standing = self.standing(faction);
        Some((
            name,
            crate::windows::quest_log::standing_rank(standing),
            crate::windows::quest_log::standing_rank(amount),
            standing >= amount,
        ))
    }

    fn title(&self, store: &ObjectFields, id: u32, player_name: &str) -> Option<String> {
        let female = store.unit_gender() == Some(1);
        title_text(&self.tables.as_ref()?.0, id, female, player_name)
    }

    /// The quest-XP auras' multiplier (`0x7246a0`): one plus `(basePoints + 1)%` per effect.
    fn aura_bonus(&self, spells: Option<&Spells>) -> f32 {
        let (Ok(auras), Some(spells)) = (self.auras.single(), spells) else {
            return 1.0;
        };
        let mut bonus = 1.0;
        for a in auras.iter() {
            let Some(spell) = spells.catalog.get(a.spell_id) else {
                continue;
            };
            for e in 0..3 {
                if spell.effect_apply_aura[e] == AURA_MOD_XP_QUEST_PCT {
                    bonus += (spell.effect_base_points[e] + 1) as f32 * 0.01;
                }
            }
        }
        bonus
    }

    /// A quest-log row's extras from its template, at the player's level.
    pub(crate) fn for_template(
        &self,
        t: &QuestTemplate,
        store: &ObjectFields,
        player_name: &str,
        spells: Option<&Spells>,
    ) -> QuestRewardExtras {
        let level = store.unit_level().unwrap_or(0);
        let (xp, honor) = match self.tables.as_ref() {
            Some(tables) => (
                quest_log_xp(
                    &tables.0,
                    t.level,
                    t.xp_id,
                    level,
                    store.player_max_level(),
                    self.aura_bonus(spells),
                ),
                quest_log_honor(&tables.0, t.honor, t.honor_multiplier, level),
            ),
            None => (0, 0),
        };
        QuestRewardExtras {
            xp,
            honor,
            // A negative count reads 0 (`0x5df3a0`, `0x5df400`).
            talents: u32::try_from(t.reward_talents as i32).unwrap_or(0),
            arena_points: u32::try_from(t.reward_arena_points as i32).unwrap_or(0),
            title: self.title(store, t.reward_title, player_name),
            factions: self.factions(&t.reputation, t.rep_no_spillover),
        }
    }

    /// A quest panel's extras from its packet: the XP as sent below the level cap and 0 at it
    /// (`0x58de94`-`0x58deb9`), the honor a tenth of the wire value (`0x58c110`).
    pub(crate) fn for_panel(
        &self,
        e: &QuestExtraRewards,
        store: &ObjectFields,
        player_name: &str,
    ) -> QuestRewardExtras {
        let below_cap = matches!(
            (store.unit_level(), store.player_max_level()),
            (Some(level), Some(max)) if level < max
        );
        QuestRewardExtras {
            xp: if below_cap { e.xp } else { 0 },
            honor: e.honor / 10,
            talents: e.talents,
            arena_points: e.arena_points,
            title: self.title(store, e.title, player_name),
            factions: self.factions(&e.reputation, e.rep_no_spillover),
        }
    }
}
