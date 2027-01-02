//! The per-frame feeds into the VM: the container snapshots built from the player's descriptor,
//! and the item-tooltip views every window reads.

use bevy::prelude::*;

use benilla_protocol::ItemInfo;
use benilla_ui::script::ContainerSlot;

use crate::items::Items;
use crate::net::Objects;
use crate::units::entities::{ItemDisplays, FALLBACK_ITEM_ICON};
use benilla_session::net::{NetCommands, ObjectStore, SelfPlayer};

use super::BANK_BAGS;
use benilla_ui::frames::items::{BAGS, BAG_SLOT_FIRST, BANK_BAG_SLOT_FIRST};

/// A spell's `$`-substituted description, for item trigger and set-bonus lines. An empty one yields
/// `None` and the caller drops the whole line, prefix included: the item builder expands it, tests
/// the first byte and on zero skips the trigger block, so an undescribed spell such as a key's
/// `Opening` prints no line.
fn spell_desc_text(
    spells: Option<crate::windows::action::SpellsAt>,
    id: u32,
    // The player's spell level (`TokenContext::level`).
    level: &dyn Fn(&benilla_formats::SpellDisplay) -> u32,
    home_area: Option<&str>,
    // The active player's `UNIT_FIELD_BYTES_0` byte 2, the `$g`/`$G` branch's input.
    gender: &dyn Fn() -> u8,
    mods: Option<&crate::spell::SpellModifiers>,
    // The VM's strings for the keyed `$d`/`$s` tokens.
    global: &dyn Fn(&str) -> Option<String>,
    // The player's known spells, auras and fields, which `$?` and `${…}` read.
    caster: Option<&dyn benilla_formats::Caster>,
) -> Option<String> {
    let sp = spells?;
    let d = sp.catalog.get(id)?;
    match d.description.as_deref().filter(|t| !t.is_empty()) {
        // The builder tests the expanded text, which can be empty from a non-empty template.
        Some(desc) => {
            let ctx = benilla_formats::TokenContext {
                durations: &sp.durations,
                radii: &sp.radii,
                ranges: Some(&sp.ranges),
                variables: Some(sp.catalog.description_variables()),
                level,
                lookup: &|i| sp.catalog.get(sp.for_difficulty(i)),
                mods: mods.map(|m| m as &dyn benilla_formats::SpellMods),
                unmodified_points: false,
                gender,
                home_area: &|| home_area,
                caster,
                global,
                printf: &crate::ui_host::script::token_printf,
            };
            Some(benilla_formats::substitute(desc, d, &ctx)).filter(|t| !t.is_empty())
        }
        None => None,
    }
}

/// What the `$`-tokens read of the player beside the modifiers, the known set and the auras: the
/// skills the per-level terms scale by, the gender byte `$g`/`$G` branch on, and the expression
/// operands off its fields.
type TokenReads = (
    crate::spell::SkillSnapshot,
    u8,
    crate::spell::text_caster::Operands,
);

fn token_reads(me: Option<&ObjectStore>, items: &Items) -> TokenReads {
    let gender = me.and_then(|s| s.0.unit_gender()).unwrap_or(0);
    (
        crate::spell::skill_snapshot(me),
        gender,
        crate::spell::text_caster::Operands::of(me, items),
    )
}

/// The larger of a spell's recovery and category recovery in ms, each through spell modifier 11
/// (`0x62c101`-`0x62c147`).
fn row_cooldown_ms(
    d: &benilla_formats::SpellDisplay,
    mods: Option<&crate::spell::SpellModifiers>,
) -> u32 {
    let (recovery, category) = match mods {
        Some(m) => m.row_cooldowns(d),
        None => (d.recovery_ms, d.category_recovery_ms),
    };
    (recovery as i32).max(category as i32).max(0) as u32
}

/// The cooldown a template spell's "Use:" line ends with, 0 for none (`0x62c0e5`-`0x62c14b`): the
/// template's own when 0 or more; below 0, none when the category cooldown is 0 or more, else the
/// spell row's.
fn use_cooldown_ms(
    s: &benilla_protocol::messages::ItemSpellEntry,
    row: Option<&benilla_formats::SpellDisplay>,
    mods: Option<&crate::spell::SpellModifiers>,
) -> u32 {
    match u32::try_from(s.cooldown_ms) {
        Ok(ms) => ms,
        Err(_) if s.category_cooldown_ms >= 0 => 0,
        Err(_) => row.map_or(0, |d| row_cooldown_ms(d, mods)),
    }
}

/// A reputation rank (0..=7) to `FACTION_STANDING_LABEL{rank+1}`, the unsuffixed key the reference
/// builds, from the player's own `GlobalStrings.lua`.
fn standing_label(rank: u32, get: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    get(&format!("FACTION_STANDING_LABEL{}", rank.min(7) + 1))
}

/// The VM's strings and the caster the tooltip's lines read.
type TooltipStrings<'a> = (
    benilla_ui::script::GlobalStrings<'a>,
    Option<&'a dyn benilla_formats::Caster>,
);

/// An item template's tooltip view: the wire fields plus the strings only the app resolves, the
/// trigger-spell text and the skill, spell and reputation requirements.
fn template_view(
    t: &ItemInfo,
    spells: Option<crate::windows::action::SpellsAt>,
    mods: Option<&crate::spell::SpellModifiers>,
    level: &dyn Fn(&benilla_formats::SpellDisplay) -> u32,
    skill_lines: Option<&benilla_formats::SkillLineCatalog>,
    home_area: Option<&str>,
    // The active player's gender byte, the trigger text's `$g`/`$G` branch.
    gender: &dyn Fn() -> u8,
    factions: Option<&benilla_formats::FactionCatalog>,
    sub_classes: Option<&benilla_formats::ItemSubClassCatalog>,
    classes: Option<&benilla_formats::ItemClassCatalog>,
    icons: Option<&ItemDisplays>,
    // The tooltip's lines, read only for it: the VM's own `GlobalStrings.lua`, for the
    // reputation-requirement line and the `$`-engine's keyed tokens, and the caster they read.
    tooltip: Option<TooltipStrings<'_>>,
    // The socket bonus's name.
    enchants: Option<&crate::items::Enchants>,
    // `GetItemUniqueness`'s quantity.
    limits: Option<&crate::windows::trade::ItemLimitCategories>,
) -> benilla_ui::script::ItemTemplateView {
    let spell_name = |id: u32| -> Option<String> {
        spells
            .as_ref()
            .and_then(|s| s.catalog.get(id))
            .map(|sd| sd.name.clone())
    };
    let spell_text = |id: u32, (get, caster): TooltipStrings<'_>| {
        spell_desc_text(spells, id, level, home_area, gender, mods, get, caster)
    };
    benilla_ui::script::ItemTemplateView {
        name: t.name.clone(),
        quality: t.quality,
        class: t.class,
        subclass: t.subclass,
        inventory_type: t.inventory_type,
        proficiency_alt: sub_classes.and_then(|c| c.proficiency_alt(t.class, t.subclass)),
        hide_subclass: sub_classes.is_some_and(|c| c.hides_name(t.class, t.subclass)),
        // `GetItemInfo`'s type pair: the subclass is `name()`, verbose name first, so a one-handed
        // sword is "One-Handed Swords" to an addon and "Sword" on the tooltip.
        item_type: classes.and_then(|c| c.name(t.class)).map(str::to_string),
        item_sub_type: sub_classes
            .and_then(|c| c.name(t.class, t.subclass))
            .map(str::to_string),
        // The tooltip's spelling: the display name alone.
        sub_class_display: sub_classes
            .and_then(|c| c.display_name(t.class, t.subclass))
            .map(str::to_string),
        // A scaling armor piece's alternate names, leather (2) and mail (3) (`0x628930`).
        scaling_armor_names: if t.scaling_stat_value != 0 && t.class == 4 {
            [2, 3].map(|sub| {
                sub_classes
                    .and_then(|c| c.display_name(4, sub))
                    .map(str::to_string)
            })
        } else {
            Default::default()
        },
        flags: t.flags,
        bonding: t.bonding,
        max_count: t.max_count,
        // The stack size, `GetItemInfo`'s `itemStackCount`; `max_count` is the unique cap.
        stackable: t.stackable,
        // `GetItemInfo`'s `itemTexture`, the bag slots' `ItemDisplayInfo.dbc` icon.
        icon: crate::windows::items::item_icon(icons, t.display_info_id),
        start_quest: t.start_quest,
        container_slots: t.container_slots,
        stats: t.stats.clone(),
        damages: t.damages.iter().map(|d| (d.min, d.max, d.school)).collect(),
        delay_ms: t.delay_ms,
        armor: t.armor,
        block: t.block,
        resistances: t.resistances,
        max_durability: t.max_durability,
        required_level: t.required_level,
        item_level: t.item_level,
        allowable_class: t.allowable_class,
        allowable_race: t.allowable_race,
        required_skill: t.required_skill,
        required_skill_rank: t.required_skill_rank,
        required_skill_name: (t.required_skill != 0)
            .then(|| {
                skill_lines
                    .and_then(|sl| sl.line(t.required_skill))
                    .map(|l| l.name.clone())
            })
            .flatten(),
        required_spell: t.required_spell,
        required_spell_name: (t.required_spell != 0)
            .then(|| spell_name(t.required_spell))
            .flatten(),
        required_honor_rank: t.required_honor_rank,
        required_city_rank: t.required_city_rank,
        // `ITEM_REQ_REPUTATION`, the reference's key for this line: faction, then standing; an
        // install missing a key shows no line.
        required_rep_line: tooltip
            .filter(|_| t.required_rep_faction != 0)
            .and_then(|(get, _)| {
                let faction = factions.and_then(|c| c.faction_name(t.required_rep_faction))?;
                let standing = standing_label(t.required_rep_rank, get)?;
                Some(benilla_ui::strings::fill(
                    &get("ITEM_REQ_REPUTATION")?,
                    &[
                        benilla_ui::strings::Arg::S(faction),
                        benilla_ui::strings::Arg::S(&standing),
                    ],
                ))
            }),
        required_rep_faction: t.required_rep_faction,
        required_rep_rank: t.required_rep_rank,
        lock_id: t.lock_id,
        spell_lines: tooltip.map_or_else(Vec::new, |strings| {
            t.spells
                .iter()
                .filter(|s| s.spell_id != 0)
                .filter_map(|s| {
                    let text = spell_text(s.spell_id, strings)?;
                    let row = spells.as_ref().and_then(|sp| sp.catalog.get(s.spell_id));
                    Some(benilla_ui::script::ItemSpellLine {
                        trigger: s.trigger,
                        spell: s.spell_id,
                        text,
                        index: s.index,
                        charges: s.charges,
                        // Only a "Use:" line names one.
                        cooldown_ms: if s.trigger == 0 {
                            use_cooldown_ms(s, row, mods)
                        } else {
                            0
                        },
                    })
                })
                .collect()
        }),
        description: t.description.clone(),
        page_text: t.page_text,
        sell_price: t.sell_price,
        item_set: t.item_set,
        random_property: t.random_property,
        random_suffix: t.random_suffix,
        recipe_creates: recipe_creates(t, spells.as_deref()),
        taught: taught_spell(t, spells.as_deref()),
        item_spells: t
            .spells
            .iter()
            .filter(|s| s.spell_id != 0)
            .map(|s| benilla_ui::script::ItemSpellView {
                spell: s.spell_id,
                trigger: s.trigger,
                charges: s.charges,
            })
            .collect(),
        bag_family: t.bag_family,
        area: t.area,
        map: t.map,
        duration: t.duration,
        holiday: t.holiday,
        scaling_distribution: t.scaling_stat_distribution,
        scaling_value: t.scaling_stat_value,
        armor_damage_modifier: t.armor_damage_modifier,
        item_limit: limits
            .and_then(|l| l.0.get(t.item_limit_category))
            .map(|c| benilla_ui::script::ItemLimitView {
                category: c.id,
                name: c.name.clone(),
                quantity: c.quantity,
                flags: c.flags,
            }),
        socket_colors: t.socket_colors,
        socket_bonus: t.socket_bonus,
        socket_bonus_name: (t.socket_bonus != 0)
            .then(|| enchants.and_then(|e| e.0.name(t.socket_bonus)))
            .flatten()
            .map(str::to_string),
        gem_properties: t.gem_properties,
        gem: enchants
            .and_then(|e| e.1.gem(t.gem_properties))
            .map(|(enchant, gem_type)| benilla_ui::script::GemView {
                gem_type,
                enchant,
                enchant_name: enchants.and_then(|e| e.0.name(enchant)).map(str::to_string),
                condition: enchants
                    .and_then(|e| e.0.condition(enchant))
                    .map(crate::items::condition_view),
                requirement: enchants
                    .and_then(|e| e.0.requirement(enchant))
                    .map(crate::items::requirement_view),
            }),
    }
}

/// The item a recipe teaches to make (`IsDressableItem` `0x517530`): a trigger spell whose first
/// effect is learn-spell (36), teaching its trigger spell, or else the item's own learn-trigger
/// (6) spell, whose first effect creates (24) an item.
pub(crate) fn recipe_creates(t: &ItemInfo, spells: Option<&crate::windows::action::Spells>) -> u32 {
    let Some(catalog) = spells.map(|s| &s.catalog) else {
        return 0;
    };
    t.spells
        .iter()
        .filter_map(|s| catalog.get(s.spell_id))
        .filter(|sd| sd.effects[0] == 36)
        .find_map(|sd| {
            let taught = match sd.effect_trigger_spell[0] {
                0 => t.spells.iter().find(|s| s.trigger == 6)?.spell_id,
                id => id,
            };
            let taught = catalog.get(taught).filter(|l| l.effects[0] == 24)?;
            Some(taught.effect_item_type[0]).filter(|&id| id != 0)
        })
        .unwrap_or(0)
}

/// The spell a learn item teaches and whether its pet learns it (`0x62b3f9`..`0x62b491`): block 0's
/// spell must learn (36), teaching its first trigger spell, else the first learn-trigger (6)
/// block's spell; a first target of 5 (the pet) makes the pet the learner.
pub(crate) fn taught_spell(
    t: &ItemInfo,
    spells: Option<&crate::windows::action::Spells>,
) -> Option<(u32, bool)> {
    let block0 = t.spells.iter().find(|s| s.index == 0)?;
    let sd = spells?
        .catalog
        .get(block0.spell_id)
        .filter(|sd| sd.effects[0] == 36)?;
    let taught = match sd.effect_trigger_spell[0] {
        0 => t
            .spells
            .iter()
            .find(|s| s.trigger == 6)
            .map_or(0, |s| s.spell_id),
        id => id,
    };
    let pet = sd.effect_implicit_target_a[0] == 5 || sd.effect_implicit_target_b[0] == 5;
    Some((taught, pet))
}

/// What an item set's tooltip block reads at the call: `ItemSet.dbc`, the pieces' names and slot types from the set block's own cache (`0x62ba33`), and the bonuses' `$`-token inputs.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ItemSetLive<'w, 's> {
    sets: Res<'w, super::ItemSets>,
    names: Res<'w, crate::items::item_names::ItemNames>,
    commands: Res<'w, NetCommands>,
    items: Res<'w, Items>,
    spell_mods: Res<'w, crate::spell::SpellModifiers>,
    skill_lines: Option<Res<'w, crate::windows::spellbook::SkillLines>>,
    auras: Query<'w, 's, &'static crate::units::unit_auras::UnitAuras, With<SelfPlayer>>,
    difficulty: crate::windows::party::SpellDifficulty<'w>,
}

impl ItemSetLive<'_, '_> {
    /// The set block for `set_id` from its row, each unanswered member's name asked (`0x62ba3e`) and listed as pending; `None` for no row.
    pub(crate) fn view(
        &self,
        set_id: u32,
        me: Option<&ObjectStore>,
        spells: Option<&crate::windows::action::Spells>,
        known: &std::collections::BTreeSet<u32>,
        global: &dyn Fn(&str) -> Option<String>,
        cost_ctx: &crate::spell::usable::PowerCostCtx,
    ) -> Option<benilla_ui::script::ItemSetView> {
        let row = self.sets.0.set(set_id)?;
        let (_, gender, operands) = token_reads(me, &self.items);
        let skill_catalog = self.skill_lines.as_deref().map(|s| &*s.catalog);
        let level = |d: &benilla_formats::SpellDisplay| {
            let catalog = spells.map(|s| &s.catalog);
            let items = Some(&*self.items);
            crate::spell::player_spell_level(d, d.id, me, skill_catalog, catalog, items)
        };
        let mods = &*self.spell_mods;
        let cost = |d: &benilla_formats::SpellDisplay| {
            me.map_or(-1, |s| {
                crate::spell::usable::power_cost(d, s, mods, cost_ctx) as i32
            })
        };
        let cost_second = |d: &benilla_formats::SpellDisplay| {
            me.map_or(0, |_| {
                crate::spell::usable::power_cost_per_second_at(d, level(d), mods)
            })
        };
        let auras = self.auras.single().ok();
        let catalog = spells.map(|s| &s.catalog);
        let text_caster = me.map(|store| {
            crate::spell::text_caster::untracked(
                store,
                (known, auras),
                catalog,
                &operands,
                &cost,
                &cost_second,
            )
        });
        let caster = text_caster
            .as_ref()
            .map(|c| c as &dyn benilla_formats::Caster);
        let spells = spells.map(|s| s.at(self.difficulty.index()));
        let mut pending = Vec::new();
        let members = row
            .items
            .iter()
            .map(|&id| {
                let n = self.names.get_or_ask(id, &self.commands);
                if !self.names.answered(id) {
                    pending.push(id);
                }
                benilla_ui::script::ItemSetMember {
                    id,
                    name: n.map(|n| n.name.clone()),
                    inventory_type: n.map_or(0, |n| n.inventory_type),
                }
            })
            .collect();
        Some(benilla_ui::script::ItemSetView {
            name: row.name.clone(),
            bonuses: row
                .bonuses
                .iter()
                .filter_map(|&(n, spell)| {
                    spell_desc_text(
                        spells,
                        spell,
                        &level,
                        None,
                        &|| gender,
                        Some(mods),
                        global,
                        caster,
                    )
                    .map(|desc| (n, desc))
                })
                .collect(),
            required_skill: row.required_skill,
            required_skill_rank: row.required_skill_rank,
            required_skill_name: (row.required_skill != 0)
                .then(|| {
                    skill_catalog
                        .and_then(|sl| sl.line(row.required_skill))
                        .map(|l| l.name.clone())
                })
                .flatten(),
            members,
            pending,
        })
    }
}

/// The client's loaded item tables in the shape the verbs read, built at load and read in place through the lent view at each call, as the reference reads its loaded stores.
#[derive(Resource, Default)]
pub(crate) struct ItemTablesLive {
    pub(crate) tables: benilla_ui::script::ItemTables,
}

/// Builds [`ItemTablesLive`] once the catalogs load: the roll tables need the enchant catalog (without it every row would build empty), the scaling, race and class tables stand alone.
pub(super) fn build_item_tables(
    mut commands: Commands,
    props: Option<Res<crate::items::RandomProperties>>,
    enchants: Option<Res<crate::items::Enchants>>,
    scaling: Option<Res<super::ScalingStats>>,
    create: Option<Res<crate::units::entities::CharCreate>>,
    classes: Option<Res<crate::host::chr_classes::ChrClassTable>>,
) {
    let mut tables = benilla_ui::script::ItemTables::default();
    build_chr_rows(
        &mut tables,
        create.as_ref().map(|c| &c.0),
        classes.as_ref().map(|c| &c.0),
    );
    if let (Some(props), Some(enchants)) = (props, enchants) {
        build_random_properties(&mut tables, &props, &enchants);
    }
    if let Some(scaling) = scaling {
        tables.scaling = scaling_tables(&scaling);
    }
    commands.insert_resource(ItemTablesLive { tables });
}

/// `ChrRaces` and `ChrClasses` in record order, as the tooltip's race and class lines walk them.
fn build_chr_rows(
    out: &mut benilla_ui::script::ItemTables,
    races: Option<&benilla_formats::CharCreateCatalog>,
    classes: Option<&benilla_formats::ChrClasses>,
) {
    out.races = races
        .map_or(&[][..], |c| c.race_rows())
        .iter()
        .map(|r| benilla_ui::script::ChrRaceRow {
            id: r.id.into(),
            flags: r.flags,
            name: r.name.clone(),
        })
        .collect();
    out.classes = classes
        .map_or(&[][..], |c| c.names())
        .iter()
        .map(|c| benilla_ui::script::ChrClassRow {
            id: c.id,
            name: c.name.clone(),
        })
        .collect();
}

fn build_random_properties(
    out: &mut benilla_ui::script::ItemTables,
    props: &crate::items::RandomProperties,
    enchants: &crate::items::Enchants,
) {
    let rows = crate::items::random_property_views(props, Some(enchants));
    let with_lines = rows.values().filter(|v| !v.enchants.is_empty()).count();
    info!(
        "random-property table: {} rows, {with_lines} with enchant lines",
        rows.len()
    );
    out.random_properties = rows;
    out.random_suffixes = props
        .0
        .iter_suffixes()
        .map(|(id, r)| {
            (
                id,
                benilla_ui::script::RandomSuffixView {
                    name: r.name.clone(),
                    enchants: r.enchants,
                    allocation: r.allocation,
                },
            )
        })
        .collect();
    out.rand_prop_points = props
        .0
        .iter_rand_prop_points()
        .map(|(id, r)| {
            (
                id,
                benilla_ui::script::RandPropPointsView {
                    epic: r.epic,
                    superior: r.superior,
                    good: r.good,
                },
            )
        })
        .collect();
    out.enchant_rows = crate::items::enchant_rows(enchants);
}

fn scaling_tables(tables: &super::ScalingStats) -> benilla_ui::script::ScalingTables {
    benilla_ui::script::ScalingTables {
        distributions: tables
            .0
            .distributions
            .iter()
            .map(|(&id, d)| {
                (
                    id,
                    benilla_ui::script::ScalingDistributionView {
                        stat_ids: d.stat_ids,
                        bonuses: d.bonuses,
                        max_level: d.max_level,
                    },
                )
            })
            .collect(),
        values: tables
            .0
            .values
            .iter()
            .map(|&row| benilla_ui::script::ScalingValuesView(row))
            .collect(),
    }
}

/// What an item record read at the call resolves through (`0x67ca30`): the item cache, the catalogs its names come from, and what its trigger spells' `$`-tokens read of us.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ItemRecordLive<'w, 's> {
    items: Res<'w, Items>,
    spell_mods: Option<Res<'w, crate::spell::SpellModifiers>>,
    skill_lines: Option<Res<'w, crate::windows::spellbook::SkillLines>>,
    // The `$z` token and `GetBindLocation`: the bind point's area as `0x6cef10` reads it, named through `AreaTable`.
    home_bind: Option<Res<'w, benilla_session::net::HomeBind>>,
    area_names: Option<Res<'w, crate::windows::quest_log::QuestHeaderNamesRes>>,
    factions: Option<Res<'w, crate::target::Factions>>,
    sub_classes: Option<Res<'w, super::ItemSubClasses>>,
    // `GetItemInfo`'s `itemType`.
    classes: Option<Res<'w, super::ItemClasses>>,
    // The icons, the socket bonus's name and the limit category's quantity.
    icons: Option<Res<'w, ItemDisplays>>,
    enchants: Option<Res<'w, crate::items::Enchants>>,
    limits: Option<Res<'w, crate::windows::trade::ItemLimitCategories>>,
    auras: Query<'w, 's, &'static crate::units::unit_auras::UnitAuras, With<SelfPlayer>>,
    difficulty: crate::windows::party::SpellDifficulty<'w>,
}

impl ItemRecordLive<'_, '_> {
    /// The bind point's `AreaTable.dbc` name at the call (`0x6cef10`), `None` with no row.
    pub(crate) fn bind_location(&self) -> Option<&str> {
        let id = self.home_bind.as_deref()?.0?;
        self.area_names.as_deref()?.0.resolve(id as i32)
    }

    /// Item `id`'s record from the cache, `None` for a miss; `tooltip`, the VM's strings, adds the trigger spells' `$`-text and the reputation line, which only the tooltip prints.
    #[allow(clippy::too_many_arguments)] // the `$`-token cost's context adds to the read's inputs
    pub(crate) fn view(
        &self,
        id: u32,
        me: Option<&ObjectStore>,
        spells: Option<&crate::windows::action::Spells>,
        known: &std::collections::BTreeSet<u32>,
        tooltip: Option<benilla_ui::script::GlobalStrings<'_>>,
        cost_ctx: &crate::spell::usable::PowerCostCtx,
    ) -> Option<benilla_ui::script::ItemTemplateView> {
        let t = self.items.template_cached(id)?;
        let tooltip_read = tooltip.is_some();
        let build = |reads: Reads<'_>| {
            template_view(
                t,
                spells.map(|s| s.at(self.difficulty.index())),
                reads.mods,
                reads.level,
                reads.skill_catalog,
                reads.home_area,
                &|| reads.gender,
                self.factions.as_deref().map(|f| f.catalog()),
                self.sub_classes.as_deref().map(|s| &s.0),
                self.classes.as_deref().map(|c| &c.0),
                self.icons.as_deref(),
                tooltip.map(|get| (get, reads.caster)),
                self.enchants.as_deref(),
                self.limits.as_deref(),
            )
        };
        Some(self.with_reads(me, spells, known, tooltip_read, cost_ctx, build))
    }

    /// A use enchant's spell as its "Use:" line reads it: the expanded description, `None` for no
    /// row or an empty one, and the row's own cooldown (`0x62c68e`-`0x62c733`).
    pub(crate) fn use_line(
        &self,
        spell_id: u32,
        me: Option<&ObjectStore>,
        spells: Option<&crate::windows::action::Spells>,
        known: &std::collections::BTreeSet<u32>,
        strings: benilla_ui::script::GlobalStrings<'_>,
        cost_ctx: &crate::spell::usable::PowerCostCtx,
    ) -> Option<benilla_ui::script::ItemUseLine> {
        let row = spells?.catalog.get(spell_id)?;
        self.with_reads(me, spells, known, true, cost_ctx, |reads| {
            let text = spell_desc_text(
                spells.map(|s| s.at(self.difficulty.index())),
                spell_id,
                reads.level,
                reads.home_area,
                &|| reads.gender,
                reads.mods,
                strings,
                reads.caster,
            )?;
            Some(benilla_ui::script::ItemUseLine {
                text,
                cooldown_ms: row_cooldown_ms(row, reads.mods),
            })
        })
    }

    /// Run `f` with what a spell's text reads of us; the caster only for a `tooltip` read.
    fn with_reads<R>(
        &self,
        me: Option<&ObjectStore>,
        spells: Option<&crate::windows::action::Spells>,
        known: &std::collections::BTreeSet<u32>,
        tooltip: bool,
        cost_ctx: &crate::spell::usable::PowerCostCtx,
        f: impl FnOnce(Reads<'_>) -> R,
    ) -> R {
        let skill_catalog = self.skill_lines.as_deref().map(|s| &*s.catalog);
        let level = |d: &benilla_formats::SpellDisplay| {
            let catalog = spells.map(|s| &s.catalog);
            let items = Some(&*self.items);
            crate::spell::player_spell_level(d, d.id, me, skill_catalog, catalog, items)
        };
        let mods = self.spell_mods.as_deref();
        let reads = Reads {
            level: &level,
            mods,
            skill_catalog,
            home_area: self.bind_location(),
            gender: me.and_then(|s| s.0.unit_gender()).unwrap_or(0),
            caster: None,
        };
        let (true, Some(store), Some(mods)) = (tooltip, me, mods) else {
            return f(reads);
        };
        // The tooltip's `$`-tokens read our fields, known spells and auras now.
        let operands = crate::spell::text_caster::Operands::of(me, &self.items);
        let cost = |d: &benilla_formats::SpellDisplay| {
            crate::spell::usable::power_cost(d, store, mods, cost_ctx) as i32
        };
        let cost_second = |d: &benilla_formats::SpellDisplay| {
            crate::spell::usable::power_cost_per_second_at(d, level(d), mods)
        };
        let auras = self.auras.single().ok();
        let caster = crate::spell::text_caster::untracked(
            store,
            (known, auras),
            spells.map(|s| &s.catalog),
            &operands,
            &cost,
            &cost_second,
        );
        f(Reads {
            caster: Some(&caster),
            ..reads
        })
    }
}

/// What a spell's text and cooldown read of us, as [`ItemRecordLive`] lends it.
struct Reads<'a> {
    level: &'a dyn Fn(&benilla_formats::SpellDisplay) -> u32,
    mods: Option<&'a crate::spell::SpellModifiers>,
    skill_catalog: Option<&'a benilla_formats::SkillLineCatalog>,
    home_area: Option<&'a str>,
    gender: u8,
    caster: Option<&'a dyn benilla_formats::Caster>,
}

/// What the item use's requirement check reads at the use (`0x6dc3f0`): the record off the cache and
/// our player's fields, skills, proficiencies, standings and book, as the lent view reads them.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct UseReqs<'w, 's> {
    records: Option<ItemRecordLive<'w, 's>>,
    me: Query<'w, 's, &'static ObjectStore, With<SelfPlayer>>,
    classes: Option<Res<'w, crate::host::chr_classes::ChrClassTable>>,
    proficiencies: Option<Res<'w, benilla_session::net::Proficiencies>>,
    reputations: Option<Res<'w, benilla_session::net::Reputations>>,
    factions: Option<Res<'w, crate::target::Factions>>,
    actions: Option<Res<'w, crate::windows::action::PlayerActions>>,
    spells: Option<Res<'w, crate::windows::action::Spells>>,
    skill_lines: Option<Res<'w, crate::windows::spellbook::SkillLines>>,
}

/// Our player's requirement fields over [`UseReqs`], each read at the call.
struct ReqsOf<'a, 'w, 's>(&'a UseReqs<'w, 's>, &'a benilla_protocol::ObjectFields);

impl benilla_ui::script::ReqFields for ReqsOf<'_, '_, '_> {
    fn level(&self) -> u32 {
        self.1.unit_level().unwrap_or(0)
    }
    fn class_id(&self) -> u32 {
        u32::from(self.1.unit_class().unwrap_or(0))
    }
    fn race_id(&self) -> u32 {
        u32::from(self.1.unit_race().unwrap_or(0))
    }
    fn skill(&self, skill: u32) -> Option<u32> {
        player_skill(self.1, skill)
    }
    fn proficiency(&self, class: u32) -> Option<u32> {
        self.0.proficiencies.as_deref()?.0.get(&class).copied()
    }
    fn rep_rank(&self, faction: u32) -> u8 {
        player_rep_rank(
            self.0.reputations.as_deref(),
            self.0.factions.as_deref(),
            faction,
        )
    }
    fn can_dual_wield(&self) -> bool {
        can_dual_wield(self.0.actions.as_deref(), self.0.spells.as_deref())
    }
    fn equip_bypass(&self, class: u32, subclass: u32, slot: u32) -> bool {
        equip_bypass_allows(
            self.0.actions.as_deref(),
            self.0.spells.as_deref(),
            class,
            subclass,
            slot,
        )
    }
    fn honor_rank(&self) -> u8 {
        self.1.player_honor_rank().unwrap_or(0)
    }
    fn pvp_medals(&self) -> u32 {
        self.1.player_pvp_medals().unwrap_or(0)
    }
    fn class_flags(&self) -> u32 {
        player_fields(self.1, self.0.classes.as_deref()).class_flags
    }
}

impl UseReqs<'_, '_> {
    /// The known bits, else the higher-rank walk over our race and class's chains (`0x726160`).
    fn known_or_higher(&self, me: &benilla_protocol::ObjectFields, spell_id: u32) -> bool {
        let Some(actions) = self.actions.as_deref() else {
            return false;
        };
        actions.spells.contains(&spell_id)
            || self.skill_lines.as_deref().is_some_and(|lines| {
                lines.catalog.higher_rank_known(
                    spell_id,
                    me.unit_race().unwrap_or(0),
                    me.unit_class().unwrap_or(0),
                    &actions.spells,
                )
            })
    }
}

impl benilla_ui::frames::items::UseRefusal for UseReqs<'_, '_> {
    /// Item `entry`'s refusal key (`0x6dc3f0`); entry 0, a record not yet cached and no player
    /// refuse nothing.
    fn refusal(&self, entry: u32) -> Option<&'static str> {
        if entry == 0 {
            return None;
        }
        let store = self.me.iter().next()?;
        static NONE: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
        let known = self.actions.as_deref().map_or(&NONE, |a| &a.spells);
        let v = self.records.as_ref()?.view(
            entry,
            Some(store),
            self.spells.as_deref(),
            known,
            None,
            &crate::spell::usable::PowerCostCtx::NONE,
        )?;
        let me = &store.0;
        benilla_ui::script::item_use_refusal(&v, &ReqsOf(self, me), |id| {
            self.known_or_higher(me, id)
        })
    }

    /// Our value in `skill`, 0 for a skill not held; `None` with no player or an unpushed level.
    fn skill_value(&self, skill: u32) -> Option<u32> {
        let me = &self.me.iter().next()?.0;
        (me.unit_level().unwrap_or(0) != 0).then(|| player_skill(me, skill).unwrap_or(0))
    }
}

/// The player's value plus permanent bonus in `skill`, never the temporary bonus (`0x51a250`); `None` for a skill not held.
pub(crate) fn player_skill(me: &benilla_protocol::ObjectFields, skill: u32) -> Option<u32> {
    (0..benilla_protocol::messages::PLAYER_SKILL_SLOTS)
        .filter_map(|slot| me.player_skill(slot))
        .find(|s| s.skill_id != 0 && u32::from(s.skill_id) == skill)
        .map(|s| u32::from(s.value).saturating_add_signed(i32::from(s.perm_bonus)))
}

/// The player's reputation rank with `faction`: the store's base plus the standing; 0 for a faction with no reputation row.
pub(crate) fn player_rep_rank(
    reputations: Option<&benilla_session::net::Reputations>,
    factions: Option<&crate::target::Factions>,
    faction: u32,
) -> u8 {
    let Some(info) = factions.and_then(|f| f.catalog().reputation_faction(faction)) else {
        return 0;
    };
    let standing = reputations.map_or(0, |r| r.standing(info.rep_index));
    benilla_formats::reputation_rank(standing)
}

/// The dual-wield test: a known spell whose Effect[0] is 40 (`SPELL_EFFECT_DUAL_WIELD`).
pub(crate) fn can_dual_wield(
    actions: Option<&crate::windows::action::PlayerActions>,
    spells: Option<&crate::windows::action::Spells>,
) -> bool {
    spells.zip(actions).is_some_and(|(s, actions)| {
        actions
            .spells
            .iter()
            .any(|&id| s.catalog.get(id).is_some_and(|sd| sd.effects[0] == 40))
    })
}

/// Whether a known spell with first effect 155 opens 0-based `slot` to `class`/`subclass` (`0x7083f7`-`0x708485`).
pub(crate) fn equip_bypass_allows(
    actions: Option<&crate::windows::action::PlayerActions>,
    spells: Option<&crate::windows::action::Spells>,
    class: u32,
    subclass: u32,
    slot: u32,
) -> bool {
    spells.zip(actions).is_some_and(|(s, actions)| {
        actions.spells.iter().any(|&id| {
            s.catalog.get(id).is_some_and(|sd| {
                sd.effects[0] == 155
                    && benilla_ui::script::equip_bypass_matches(
                        benilla_ui::script::EquipBypass {
                            item_class: sd.equipped_item_class,
                            subclass_mask: sd.equipped_item_subclass_mask,
                            inventory_type_mask: sd.equipped_item_inventory_type_mask,
                        },
                        class,
                        subclass,
                        slot,
                    )
            })
        })
    })
}

/// The player's fields a gate reads without a table walk: level, class, race, honor rank, medals and the class flags (`0x6288f5`).
pub(crate) fn player_fields(
    me: &benilla_protocol::ObjectFields,
    classes: Option<&crate::host::chr_classes::ChrClassTable>,
) -> benilla_ui::script::PlayerFields {
    let class = me.unit_class().unwrap_or(0);
    benilla_ui::script::PlayerFields {
        level: me.unit_level().unwrap_or(0),
        class_id: u32::from(class),
        race_id: u32::from(me.unit_race().unwrap_or(0)),
        honor_rank: me.player_honor_rank().unwrap_or(0),
        pvp_medals: me.player_pvp_medals().unwrap_or(0),
        class_flags: classes.map_or(0, |c| c.0.flags(u32::from(class))),
    }
}

/// The sale check's charge test (`0x59d13c`-`0x59d154`): block 0 of the template has a spell,
/// whatever its trigger, and the item's first charge field differs from that block's count.
fn used_charges(t: &ItemInfo, fields: &benilla_protocol::ObjectFields) -> bool {
    // An unset update field reads 0.
    t.spells.iter().any(|s| s.index == 0)
        && fields.item_spell_charges(0).unwrap_or(0) != t.spell_charges_0
}

/// One bag slot from its item guid: instance, template, icon and use-spell cooldown. `None` is an
/// empty slot; an occupied one not yet resolved is `Some` with empty fields.
pub(super) fn resolve_slot(
    guid: u64,
    objects: &Objects,
    items: &Items,
    icons: Option<&ItemDisplays>,
    rolls: crate::items::RollCatalogs,
    commands: &NetCommands,
    cooldowns: Option<&crate::spell::Cooldowns>,
    spells: Option<&benilla_formats::SpellCatalog>,
    names: &crate::units::names::NameCache,
    // Reading a charter's record is what queries it.
    petitions: Option<&crate::windows::petition::PetitionState>,
    now: std::time::Instant,
    ui_now: f64,
) -> Option<ContainerSlot> {
    if guid == 0 {
        return None;
    }
    // The enchant and lifetime (`SMSG_ITEM_TIME_UPDATE`) countdowns, in whole seconds.
    let countdowns = objects.countdowns(guid);
    let enchant_ms: [Option<u64>; crate::items::ENCHANT_SLOTS] =
        std::array::from_fn(|s| countdowns.and_then(|c| c.enchant_remaining_display_ms(s as u32)));
    let duration_ms = countdowns.and_then(|c| c.lifetime_remaining_display_ms());
    let gems = objects
        .object(guid)
        .map_or([0; 3], |f| crate::items::gems(f, rolls.enchants));
    let (entry, count, durability, readable, creator, flags, already_bound, roll, enchant_lines) =
        match objects.object(guid) {
            Some(fields) => (
                fields.object_entry().unwrap_or(0),
                fields.item_stack_count().unwrap_or(1),
                // Max 0 is indestructible: no line.
                fields
                    .item_durability()
                    .zip(fields.item_max_durability())
                    .filter(|&(_, max)| max > 0),
                // Letter text on the instance, which the hover magnifier keys off; a template
                // `PageText` book does not set it.
                fields.item_has_text(),
                // The creator's name for "<Made by %s>" and "Written by %s", `None` until the
                // name query answers.
                fields
                    .item_creator()
                    .filter(|&g| g != 0)
                    .and_then(|g| names.resolve(g, commands).map(str::to_string)),
                // The tooltip's unlocked (0x4) and wrapped (0x8) bits.
                fields.item_flags().unwrap_or(0),
                // Soulbound, or carrying a binding enchant, off the raw descriptor.
                crate::items::already_bound(fields, rolls.enchants),
                // The roll behind the name's suffix; its enchants are already in slots 7..11.
                fields.item_random_properties_id(),
                // All twelve enchant slots with charges and countdowns: our own items stream whole,
                // where others' carry two slots.
                crate::items::enchant_lines(
                    (0..crate::items::ENCHANT_SLOTS as u8).map(|s| {
                        (
                            s,
                            fields.item_enchant(s).unwrap_or(0),
                            fields.item_enchant_charges(s),
                            enchant_ms[usize::from(s)],
                        )
                    }),
                    rolls.enchants,
                ),
            ),
            // A guid whose create has not landed: occupied, unresolved.
            None => {
                return Some(ContainerSlot {
                    guid,
                    texture: Some(FALLBACK_ITEM_ICON.to_string()),
                    ..Default::default()
                })
            }
        };
    if entry == 0 {
        return Some(ContainerSlot {
            guid,
            texture: Some(FALLBACK_ITEM_ICON.to_string()),
            ..Default::default()
        });
    }
    // The bag icon needs no template (`0x5d7b18`).
    let icon = icons.map(|i| i.carried_icon(entry));
    let template: Option<ItemInfo> = items.template(entry, guid, commands).cloned();
    let Some(t) = template else {
        // Asked (or a cached negative); show the slot occupied while the answer is in flight.
        return Some(ContainerSlot {
            guid,
            gems,
            durability: None,
            texture: icon.or_else(|| Some(FALLBACK_ITEM_ICON.to_string())),
            item_id: entry,
            count,
            readable,
            creator,
            flags,
            already_bound,
            enchants: enchant_lines,
            duration_ms,
            ..Default::default()
        });
    };
    let link_fields = objects.object(guid).map_or_else(Default::default, |o| {
        benilla_ui::frames::items::object_link_fields(o, t.flags)
    });
    Some(ContainerSlot {
        guid,
        gems,
        used_charges: objects.object(guid).is_some_and(|f| used_charges(&t, f)),
        // `GetContainerItemQuestInfo`: bonding 4 is the quest-item border, `StartQuest` the bang.
        quest_item: t.bonding == 4,
        start_quest: t.start_quest,
        // A charter's guild name and master, keyed by the petition id the server puts in
        // enchantment slot 0 (`PetitionsHandler.cpp:126`), where the reference reads it and its
        // enchant lines skip it. The first hover sends the query.
        petition: (t.flags & benilla_protocol::messages::ITEM_FLAG_CHARTER != 0)
            .then(|| {
                let id = objects
                    .object(guid)
                    .and_then(|f| f.item_enchant(0))
                    .unwrap_or(0);
                petitions?.tooltip_view(id as u32, guid, names, commands)
            })
            .flatten(),
        texture: icon,
        count,
        durability,
        quality: Some(t.quality),
        item_id: entry,
        // The link carries the roll in `randomPropertyId` and in the suffixed name; the tooltip
        // reads its name back off it.
        link: Some(benilla_ui::frames::items::item_link_full(
            entry,
            &link_fields,
            &rolls.name(&t.name, roll),
            t.quality,
        )),
        locked: false,
        readable,
        creator,
        flags,
        already_bound,
        enchants: enchant_lines,
        duration_ms,
        equip: benilla_ui::frames::items::equip_facts(
            Some(t.flags),
            icons.and_then(|i| i.item_dbc.get(&entry)),
        )
        .container_with_items(
            objects
                .object(guid)
                .is_some_and(benilla_ui::frames::items::container_has_items),
        ),
        bar_placeable: t.placeable_on_action_bar(),
        // The slot item's own use spell (`0x8090c0` -> `0x707c60`): the template's first on-use
        // spell, else its use enchant's; with neither the read answers cold.
        cooldown: objects
            .object(guid)
            .map(|f| crate::items::object_use_spell(f, Some(&t), rolls.enchants))
            .filter(|&spell| spell != 0)
            .and_then(|spell| {
                let sd = spells.and_then(|s| s.get(spell));
                cooldowns?
                    .info(spell, entry, sd, now)
                    .ui_triple(now, ui_now)
            }),
    })
}

/// Reason 16's `%s`, the target bag's `BagFamily` name ("Only Arrows can be placed in that."), or
/// `None` to keep the generic line. `bag_slot` is the bag's player-array slot, and the reference's
/// names nothing for 255 (the player's own array) or for a slot at or past `[player+0x1d38]`, 113
/// for the local player, so equipped bags (19..22) and bank bags (67..73) both resolve. It reads
/// the bag family, not the subclass the errorId's name suggests.
pub(super) fn bag_family_name(
    player: Option<&ObjectStore>,
    bag_slot: u8,
    objects: &Objects,
    items: &Items,
    families: Option<&benilla_formats::ItemBagFamilyCatalog>,
    commands: &NetCommands,
) -> Option<String> {
    let store = player?;
    let families = families?;
    let guid = match bag_slot {
        s if (BAG_SLOT_FIRST..BAG_SLOT_FIRST + BAGS).contains(&s) => store.0.player_inv_slot(s),
        s if (BANK_BAG_SLOT_FIRST..BANK_BAG_SLOT_FIRST + BANK_BAGS).contains(&s) => {
            store.0.player_bank_bag_slot(s - BANK_BAG_SLOT_FIRST)
        }
        // 255, the player's own array, names no bag.
        _ => None,
    }
    .filter(|&g| g != 0)?;
    let entry = objects.object(guid)?.object_entry().filter(|&e| e != 0)?;
    let family = items.template(entry, guid, commands)?.bag_family;
    families.name(family).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::{build_chr_rows, use_cooldown_ms};
    use crate::windows::action::real_spells;
    use benilla_protocol::messages::ItemSpellEntry;

    fn slot(spell_id: u32, charges: i32) -> ItemSpellEntry {
        ItemSpellEntry {
            index: 0,
            spell_id,
            trigger: 0,
            charges,
            cooldown_ms: -1,
            category: 0,
            category_cooldown_ms: -1,
        }
    }

    fn cooled(cooldown_ms: i32, category_cooldown_ms: i32) -> ItemSpellEntry {
        ItemSpellEntry {
            index: 0,
            spell_id: 8690,
            trigger: 0,
            charges: 0,
            cooldown_ms,
            category: 0,
            category_cooldown_ms,
        }
    }

    /// The template's cooldown when 0 or more; below 0, the spell row's larger recovery, unless
    /// the template names a category cooldown of its own (`0x62c0e5`-`0x62c14b`).
    #[test]
    fn a_use_lines_cooldown_is_the_templates_else_the_spell_rows() {
        let row = benilla_formats::SpellDisplay {
            recovery_ms: 10_000,
            category_recovery_ms: 1_800_000,
            ..Default::default()
        };
        let cd = |s: ItemSpellEntry| use_cooldown_ms(&s, Some(&row), None);
        assert_eq!(cd(cooled(120_000, -1)), 120_000);
        assert_eq!(cd(cooled(0, -1)), 0);
        assert_eq!(cd(cooled(-1, -1)), 1_800_000);
        assert_eq!(cd(cooled(-1, 0)), 0);
        assert_eq!(cd(cooled(-1, 60_000)), 0);
        assert_eq!(use_cooldown_ms(&cooled(-1, -1), None, None), 0);
    }

    /// On the real Spell.dbc, an undescribed spell such as a key's `Opening` builds no trigger
    /// line, and a described one does.
    #[test]
    fn an_undescribed_spell_prints_no_trigger_line_on_real_data() {
        let Some(spells) = real_spells() else { return };

        // No string table: Fireball's description reaches no keyed token.
        let no_strings = |_: &str| None;

        // The lock chain's Opening and Closing spells, none with a description.
        for id in [3365u32, 3366, 6246, 6247, 6477, 21651] {
            let d = spells.catalog.get(id).expect("a real Spell.dbc row");
            assert!(
                !d.name.is_empty(),
                "spell {id} has a name — which is exactly what must NOT leak into the tooltip"
            );
            assert_eq!(
                super::spell_desc_text(
                    Some(spells.at(None)),
                    id,
                    &|_| 0,
                    None,
                    &|| 0,
                    None,
                    &no_strings,
                    None
                ),
                None,
                "spell {id} ({:?}) has no description, so the reference prints no trigger line",
                d.name
            );
        }

        // The control: Fireball (133), described, still yields its line.
        let fireball = super::spell_desc_text(
            Some(spells.at(None)),
            133,
            &|_| 0,
            None,
            &|| 0,
            None,
            &no_strings,
            None,
        )
        .expect("a described spell still yields its line");
        assert!(
            fireball.contains("damage"),
            "expected the substituted Fireball description, got {fireball:?}"
        );
    }

    /// The trigger text's `$g` branch reads the gender handed in: Conjure Food 587's "providing the
    /// mage and `$ghis:her;` allies" takes "her" on 1, "his" on 0.
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn a_trigger_texts_gender_branch_follows_the_player() {
        let Some(spells) = real_spells() else { return };
        let no_strings = |_: &str| None;
        let line = |gender: u8| {
            super::spell_desc_text(
                Some(spells.at(None)),
                587,
                &|_| 0,
                None,
                &move || gender,
                None,
                &no_strings,
                None,
            )
            .expect("a described spell")
        };
        assert!(line(1).contains("the mage and her allies"), "{}", line(1));
        assert!(line(0).contains("the mage and his allies"), "{}", line(0));
    }

    /// What the `$`-tokens read of us moves with the gender byte `$g`/`$G` branch on, and no other
    /// byte of `UNIT_FIELD_BYTES_0`.
    #[test]
    fn the_token_reads_move_with_the_gender_byte_alone() {
        let store = |bytes: u32| {
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_BYTES_0,
                bytes,
            )]))
        };
        let items = crate::items::Items::default();
        let male = super::token_reads(Some(&store(4 | 1 << 8)), &items);
        assert_ne!(
            super::token_reads(Some(&store(4 | 1 << 8 | 1 << 16)), &items),
            male
        );
        assert_eq!(
            super::token_reads(Some(&store(1 | 2 << 8 | 1 << 24)), &items),
            male
        );
    }

    /// A player holding one item in the backpack's first slot, its template's block `index`
    /// casting with `charges`, read through the live view a sale reads.
    fn used_charges_of(spells: &[(u8, u32, u32, i32)], item: Option<i32>) -> bool {
        use benilla_protocol::field::{
            FIELD_ITEM_SPELL_CHARGES, FIELD_OBJECT_ENTRY, FIELD_PLAYER_PACK_SLOT_1,
        };
        use benilla_protocol::ObjectFields;
        use benilla_session::net::{Guid, GuidIndex, NetCommands, ObjectStore, SelfPlayer};
        use bevy::prelude::*;

        const ME: u64 = 0x10;
        const ITEM: u64 = 0x4000_0000_0000_0001;
        const ENTRY: u32 = 4_376;

        let mut template = crate::items::test_template("Wand");
        for &(index, spell_id, trigger, charges) in spells {
            if index == 0 {
                template.spell_charges_0 = charges;
            }
            template.spells.push(ItemSpellEntry {
                index,
                trigger,
                ..slot(spell_id, charges)
            });
        }
        let mut world = World::new();
        let (tx, _rx) = crossbeam_channel::unbounded();
        world.init_resource::<crate::items::Items>();
        world.init_resource::<GuidIndex>();
        world.init_resource::<crate::units::names::NameCache>();
        world.insert_resource(NetCommands(tx));
        world
            .resource_mut::<crate::items::Items>()
            .insert_template(ENTRY, Some(template));
        let me = ObjectFields::from_pairs(&[
            (FIELD_PLAYER_PACK_SLOT_1, ITEM as u32),
            (FIELD_PLAYER_PACK_SLOT_1 + 1, (ITEM >> 32) as u32),
        ]);
        let me = world.spawn((Guid(ME), SelfPlayer, ObjectStore(me))).id();
        world.resource_mut::<GuidIndex>().0.insert(ME, me);
        let mut pairs = vec![(FIELD_OBJECT_ENTRY, ENTRY)];
        pairs.extend(item.map(|n| (FIELD_ITEM_SPELL_CHARGES, n as u32)));
        crate::items::test_spawn_item(&mut world, ITEM, ObjectFields::from_pairs(&pairs), false);
        world
            .run_system_cached(|live: crate::windows::items::ContainerLive| {
                let lent = crate::windows::items::ContainerLent {
                    cooldowns: None,
                    pending: None,
                    petitions: None,
                    banker: false,
                };
                let clock = (std::time::Instant::now(), 0.0);
                live.slot(&lent, 0, 1, crate::windows::items::BagRead::Held, clock)
                    .flatten()
                    .expect("the item")
                    .used_charges
            })
            .unwrap()
    }

    /// `0x59d13c`-`0x59d154`: block 0 alone, whatever its trigger, its raw values compared.
    #[test]
    fn an_item_is_used_when_its_first_charge_field_differs_from_block_0s() {
        // A charge spent from a use-up pool and from a kept one.
        assert!(used_charges_of(&[(0, 433, 0, -5)], Some(-4)));
        assert!(used_charges_of(&[(0, 433, 0, 3)], Some(2)));
        // Spent to 0, which the server leaves out of the fields.
        assert!(used_charges_of(&[(0, 433, 0, 3)], None));
        assert!(used_charges_of(&[(0, 433, 1, 3)], Some(2)), "any trigger");
        // All charges, and a spell that has none to spend.
        assert!(!used_charges_of(&[(0, 433, 0, -5)], Some(-5)));
        assert!(!used_charges_of(&[(0, 433, 0, 0)], None));
        // No first spell: a later block's charges are not read.
        assert!(!used_charges_of(&[], Some(2)));
        assert!(!used_charges_of(&[(1, 433, 0, 3)], Some(2)));
    }

    /// The install's rows under the race and class lines: the races with flag bit `0x1` clear are
    /// 1 to 8, Blood Elf and Draenei, and `ChrClasses` holds 1 to 9 and 11.
    #[test]
    fn the_installs_chr_rows_reach_the_item_tables() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let races = benilla_formats::CharCreateCatalog::load(&mut chain).expect("ChrRaces.dbc");
        let classes = benilla_formats::load_chr_classes(&mut chain).expect("ChrClasses.dbc");
        let mut tables = benilla_ui::script::ItemTables::default();
        build_chr_rows(&mut tables, Some(&races), Some(&classes));
        let listed: Vec<u32> = tables
            .races
            .iter()
            .filter(|r| r.flags & 0x1 == 0)
            .map(|r| r.id)
            .collect();
        assert_eq!(listed, [1, 2, 3, 4, 5, 6, 7, 8, 10, 11]);
        assert!(tables.races.iter().any(|r| r.name == "Blood Elf"));
        let ids: Vec<u32> = tables.classes.iter().map(|c| c.id).collect();
        assert_eq!(ids, [1, 2, 3, 4, 5, 6, 7, 8, 9, 11]);
        assert_eq!(tables.classes[5].name, "Death Knight");
    }
}
