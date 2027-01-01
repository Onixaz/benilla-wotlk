//! The bar's per-slot verbs read at the call: the slot resolves to its item (`0x5a8070`), else its
//! spell and whether the pet casts it (`0x5a8c30`), then each verb asks what 12340's asks. A macro
//! resolves through the item or the spell it is bound to, a pet-book spell cast by the pet
//! (`0x5a8a3d`), and carries the target guid its option groups named (`[rec+0x578]`): the usable
//! walk and the range test read the macro's unit when it has one, else the locked target.

use benilla_protocol::messages::{
    PetActionEntry, ACTION_KIND_ITEM, ACTION_KIND_MACRO, ACTION_KIND_SPELL,
};
use benilla_ui::script::SpellInfoSource;

use crate::ui_action::ACTION_KIND_PET;

use super::LiveView;

/// `Spell.dbc`'s auto-attack effect, `IsAttackAction`'s test (`0x5a96d0`).
const EFFECT_ATTACK: u32 = 78;

/// A bar slot as the resolvers read it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Resolved {
    /// The slot holds a word at all.
    occupied: bool,
    /// Its item (`0x5a8070`), 0 for none.
    item: u32,
    /// Its spell (`0x5a8c30`), 0 for none.
    spell: u32,
    /// The pet casts the spell.
    pet: bool,
    /// A macro slot's stored target guid (`[rec+0x578]`), 0 for none or another slot.
    macro_target: u64,
    /// A pet action slot's word, for the current test's mode and command arms.
    pet_word: Option<PetActionEntry>,
}

/// Pet action word kinds: a spell, a reaction, a command, and the spell kinds 8-17 (`0x5a8136`-`0x5a8141`).
const PET_KIND_SPELL: u8 = 1;
const PET_KIND_REACTION: u8 = 6;
const PET_KIND_COMMAND: u8 = 7;

fn pet_spell_kind(kind: u8) -> bool {
    kind == PET_KIND_SPELL || (8..=17).contains(&kind)
}

impl<'w, 's> LiveView<'w, 's> {
    /// `f` over the usable walk's reads (`0x80b5d0`) as the view holds them at the call.
    pub(super) fn usable_reads<R>(
        &self,
        f: impl FnOnce(&crate::ui_action::usable_cache::Reads<'_, 'w, 's>) -> R,
    ) -> Option<R> {
        let (objects, items, commands) = self.containers.as_ref()?.item_reads();
        let reads = crate::ui_action::usable_cache::Sources {
            spells: self.spells.as_deref(),
            actions: self.actions.as_deref(),
            slots: self.slots.as_deref(),
            bound: self.bound.as_deref(),
            pet_bar: self.pet_bar.as_deref(),
            cooldowns: self.cooldowns.as_deref(),
            me: self.me(),
            target_guid: self.selection.as_deref().and_then(|s| s.guid).unwrap_or(0),
            stores: &self.stores,
            objects,
            auras: &self.auras,
            place: self.place.as_deref(),
            pending: self.pending.as_deref(),
            world: &self.usable_world,
            factions: self.factions.as_deref(),
            reputations: self.reputations.as_deref(),
            mods: self.spell_mods.as_deref(),
            cvars: self.cvars.as_deref(),
            runes: self.runes.as_deref(),
            rune_costs: self.rune_costs.as_deref(),
            items: Some(items),
            commands: Some(commands),
            tool_categories: self.totem_categories.as_deref().map(|t| &t.0),
            sub_classes: self.sub_classes.as_deref().map(|s| &s.0),
        }
        .reads()?;
        Some(f(&reads))
    }

    /// `IsUsableItem` (`0x51c450`): a held copy (mask 0, `0x51c4dc`); not on hold under its first
    /// on-use spell (`0x80ac10`); in an arena, the arena leg the bar shares
    /// ([`crate::spell::usable::arena_refuses`], `0x51c538`-`0x51c5ae`); then the use spell's walk
    /// with no target and its power check, or usable with no spell row. The use spell is the
    /// template's, else a worn copy's use enchant's (`0x510ef0`).
    pub(super) fn item_usable_now(&self, item_id: u32) -> (bool, bool) {
        let (Some((_, me)), Some((objects, items, commands))) =
            (self.me(), self.containers.as_ref().map(|c| c.item_reads()))
        else {
            return (false, false);
        };
        if item_id == 0
            || crate::ui_items::count_of(
                &me.0,
                objects,
                item_id,
                crate::ui_items::InventoryScope::DEFAULT,
            ) == 0
        {
            return (false, false);
        }
        let template = items.template(item_id, 0, commands);
        let use_spell = template.and_then(|t| t.use_spell);
        if let (Some(u), Some(cooldowns)) = (use_spell, self.cooldowns.as_deref()) {
            let category = match u.category {
                0 => self
                    .spells
                    .as_deref()
                    .and_then(|s| s.catalog.get(u.spell_id))
                    .map_or(0, |d| d.category),
                c => c,
            };
            if cooldowns.has_on_hold_record(u.spell_id, item_id, category) {
                return (false, false);
            }
        }
        // A template with no on-use spell reads through a worn copy (`0x5a86b0`): its use enchant
        // in the arena leg (`0x51c548`-`0x51c573`) and for the spell (`0x510ef0`).
        let enchants = self.enchants.as_deref();
        let worn = crate::ui_items::worn_use_copy(&me.0, objects, items, enchants, item_id);
        if self.usable_world.in_arena()
            && template.is_some_and(|t| {
                crate::spell::usable::arena_refuses(
                    t,
                    worn,
                    enchants,
                    self.spells.as_deref().map(|s| &s.catalog),
                )
            })
        {
            return (false, false);
        }
        let spell = match use_spell {
            Some(u) => u.spell_id,
            None => worn.map_or(0, |f| {
                crate::items::object_use_spell(f, items.template_cached(item_id), enchants)
            }),
        };
        // No Spell row for it, or no spell at all, reads usable (`0x51c5de` -> `0x51c61d`).
        if !self
            .spells
            .as_deref()
            .is_some_and(|s| s.catalog.get(spell).is_some())
        {
            return (true, false);
        }
        self.usable_reads(|r| r.spell_usable(spell, false).pair())
            .unwrap_or_default()
    }

    /// The 0-based bar `slot` through the resolvers.
    pub(super) fn resolve_slot(&self, slot: u32) -> Option<Resolved> {
        let bar = self.slots.as_deref()?;
        let Some(button) = u8::try_from(slot).ok().and_then(|s| bar.buttons.get(&s)) else {
            return Some(Resolved::default());
        };
        let mut out = Resolved {
            occupied: true,
            ..Resolved::default()
        };
        match button.kind {
            ACTION_KIND_SPELL => out.spell = button.action,
            ACTION_KIND_ITEM => {
                out.item = button.action;
                out.spell = self.item_use_spell(button.action);
            }
            ACTION_KIND_MACRO => {
                use crate::ui_macro::BoundSpell;
                out.macro_target = self.bound.as_deref().map_or(0, |b| b.target(button.action));
                match self.bound.as_deref().and_then(|b| b.0.get(&button.action)) {
                    Some(BoundSpell::Spell(s)) => out.spell = *s,
                    // The macro's own pet flag, with no record test (`0x5a8a3d`).
                    Some(BoundSpell::PetSpell(s)) => {
                        out.spell = *s;
                        out.pet = true;
                    }
                    Some(&BoundSpell::Item(item)) => {
                        out.item = item;
                        out.spell = self.item_use_spell(item);
                    }
                    _ => {}
                }
            }
            k if k == ACTION_KIND_PET => {
                let bar = self.pet_bar.as_deref();
                let word = bar
                    .filter(|b| b.spells.pet_guid != 0)
                    .and_then(|b| b.spells.bar.get(button.action as usize).copied())
                    .filter(|w| !w.is_empty());
                out.pet_word = word;
                // `0x5a80e0`: a spell kind's id, else none; the pet casts it unless the record
                // says the player does (`0x5a8cf5`; no record, the pet).
                out.spell = word
                    .filter(|w| pet_spell_kind(w.kind()))
                    .map_or(0, |w| w.action());
                out.pet = !crate::spell::owner_casts(
                    self.spells
                        .as_deref()
                        .and_then(|s| s.catalog.get(out.spell)),
                );
            }
            _ => {}
        }
        Some(out)
    }

    /// An item's use spell (`0x5a89b0`), off its cached template, else the use spell of the worn
    /// copy's use enchant ([`Self::worn_use_spell`]).
    fn item_use_spell(&self, item_id: u32) -> u32 {
        let Some((_, items, commands)) = self.containers.as_ref().map(|c| c.item_reads()) else {
            return 0;
        };
        match items
            .template(item_id, 0, commands)
            .and_then(|t| t.use_spell)
        {
            Some(u) => u.spell_id,
            None => self.worn_use_spell(item_id).unwrap_or(0),
        }
    }

    /// For a template with no on-use spell, the worn copy's use spell (`0x5a86b0`, then
    /// `0x707c60`): its use enchant's, 0 with none or with no template cached. `None` with no
    /// copy worn, or no player.
    fn worn_use_spell(&self, item_id: u32) -> Option<u32> {
        let (objects, items, _) = self.containers.as_ref()?.item_reads();
        let (_, me) = self.me()?;
        let enchants = self.enchants.as_deref();
        let worn = crate::ui_items::worn_use_copy(&me.0, objects, items, enchants, item_id)?;
        Some(crate::items::object_use_spell(
            worn,
            items.template_cached(item_id),
            enchants,
        ))
    }

    /// The spell an item slot's history read takes (`0x5a8e40`), `None` when nothing is read. The
    /// template is looked up with no ask (`0x5a8e96`), and one not cached reads nothing
    /// (`0x5a8e9d`). One whose blocks name an on-use spell (`0x706b90`: trigger 0, any id but 0;
    /// then no worn copy is searched, `0x5a86c4`) reads its first such block with an id above 0,
    /// read signed (`0x809074`), and nothing when each is `-1` (`0x809086`). Otherwise a worn copy
    /// (`0x5a86b0`) reads by its own use spell (`0x8090c0`), its use enchant's or 0
    /// ([`Self::worn_use_spell`]); with none worn nothing is read (`0x809030`).
    fn item_history_spell(&self, item_id: u32) -> Option<u32> {
        let (_, items, _) = self.containers.as_ref()?.item_reads();
        let t = items.template_cached(item_id)?;
        if t.spells.iter().any(|s| s.trigger == 0 && s.spell_id != 0) {
            return t
                .spells
                .iter()
                .find(|s| s.trigger == 0 && i32::try_from(s.spell_id).is_ok_and(|id| id > 0))
                .map(|s| s.spell_id);
        }
        self.worn_use_spell(item_id)
    }

    /// Run `f` over the call's spell answers.
    fn answers<R>(&self, f: impl FnOnce(&dyn SpellInfoSource) -> R) -> Option<R> {
        let spells = self.spells.as_deref()?;
        Some(f(&crate::ui_spell_info::Answers {
            tables: crate::ui_spell_info::Tables {
                spells,
                skill_lines: self.skill_lines.as_deref().map(|l| &*l.catalog),
                talents: self.talents.as_deref().map(|t| &*t.catalog),
            },
            reads: self,
        }))
    }

    /// `IsAttackAction` (`0x5a96d0`): the spell's first effect is the auto-attack.
    pub(super) fn slot_attack(&self, r: Resolved) -> bool {
        self.spells
            .as_deref()
            .and_then(|s| s.catalog.get(r.spell))
            .is_some_and(|d| d.effects[0] == EFFECT_ATTACK)
    }

    /// `IsCurrentAction` (`0x5aa240`): an item asks the current-item test; the auto-attack our
    /// attack lock; a pet word its reaction against the pet mode (`0x5a7980`), its command against
    /// the mode word's upper bytes or Attack against the pet's attack latch, falling through to the
    /// spell test as the reference's command arm does; anything else the current-spell test.
    pub(super) fn slot_current(&self, r: Resolved) -> bool {
        if !r.occupied {
            return false;
        }
        if r.item != 0 {
            return self.answers(|a| a.is_current_item(r.item)) == Some(true);
        }
        if self.slot_attack(r) {
            return !self.engaged.is_empty();
        }
        if let Some(word) = r.pet_word {
            let Some(bar) = self.pet_bar.as_deref() else {
                return false;
            };
            let id = word.action();
            match word.kind() {
                PET_KIND_REACTION => {
                    let mode = if bar.spells.vehicle() {
                        benilla_protocol::messages::PET_REACT_PASSIVE
                    } else {
                        bar.spells.react_state()
                    };
                    return mode == id;
                }
                PET_KIND_COMMAND
                    if bar.spells.state >> 8 == id
                        || (id == benilla_protocol::messages::PET_COMMAND_ATTACK
                            && bar.attacking) =>
                {
                    return true;
                }
                PET_KIND_COMMAND => {}
                k if (8..=17).contains(&k) => {}
                _ => return false,
            }
        }
        r.spell != 0 && self.answers(|a| a.is_current_spell(r.spell)) == Some(true)
    }

    /// `IsAutoRepeatAction` (`0x5a9470`): a spell the player casts that is the auto-repeat cell's.
    pub(super) fn slot_auto_repeat(&self, r: Resolved) -> bool {
        r.spell != 0 && !r.pet && self.answers(|a| a.is_auto_repeat_spell(r.spell)) == Some(true)
    }

    /// `IsActionInRange` (`0x5a94c0`): at `target`, a macro's stored target when none named (`0x5a9521`-`0x5a954d`), 0 the locked target (`0x809620`).
    pub(super) fn slot_in_range(&self, r: Resolved, target: u64) -> Option<bool> {
        let target = if target != 0 { target } else { r.macro_target };
        let target = if target == 0 {
            self.selection.as_deref().and_then(|s| s.guid)?
        } else {
            target
        };
        self.answers(|a| a.spell_in_range(r.spell, r.pet, target))
            .flatten()
    }

    /// `ActionHasRange` (`0x5a95e0`).
    pub(super) fn slot_has_range(&self, r: Resolved) -> bool {
        self.answers(|a| a.spell_has_range(r.spell, r.pet)) == Some(true)
    }

    /// `IsEquippedAction` (`0x5a88b0`): an item worn, a copy with charges left first for a finite use spell (`0x5a8949`-`0x5a8990`).
    pub(super) fn slot_equipped(&self, r: Resolved) -> bool {
        let (Some((objects, items, commands)), Some((_, me))) =
            (self.containers.as_ref().map(|c| c.item_reads()), self.me())
        else {
            return false;
        };
        let Some(t) = items.template(r.item, 0, commands) else {
            return false;
        };
        if r.item == 0 || t.inventory_type == 0 {
            return false;
        }
        // The base charges of the first spell slot; a use enchant's are not built.
        let charges = t.spell_charges_0;
        let finite = charges != -1 && charges != 0;
        let find = |equipment_only, live_charges_only| {
            crate::ui_items::find_item(
                &me.0,
                objects,
                r.item,
                crate::ui_items::ItemSearch {
                    equipment_only,
                    live_charges_only,
                },
            )
            .is_some()
        };
        find(true, finite) || (finite && !find(false, true) && find(true, false))
    }

    /// `GetActionCooldown` (`0x5a8e40`): an item's history read by item, else the spell's from
    /// its caster's list; `(0, 0, false)` for a slot naming neither.
    pub(super) fn slot_cooldown(
        &self,
        r: Resolved,
        anchor: std::time::Instant,
        ui_now: f64,
    ) -> (i64, u32, bool) {
        const IDLE: (i64, u32, bool) = (0, 0, true);
        let now = std::time::Instant::now();
        let d = |spell| self.spells.as_deref().and_then(|s| s.catalog.get(spell));
        if r.item != 0 {
            // With nothing read the verb's enable stays at its 0 (`0x5a91fa`).
            let Some(spell) = self.item_history_spell(r.item) else {
                return (0, 0, false);
            };
            let Some(cooldowns) = self.cooldowns.as_deref() else {
                return IDLE;
            };
            return cooldowns
                .info(spell, r.item, d(spell), now)
                .ui_triple(anchor, ui_now)
                .unwrap_or(IDLE);
        }
        if r.spell == 0 {
            return (0, 0, false);
        }
        if r.pet {
            return self
                .pet_bar
                .as_deref()
                .and_then(|b| {
                    b.cooldowns
                        .info(r.spell, 0, d(r.spell), now)
                        .ui_triple(anchor, ui_now)
                })
                .unwrap_or(IDLE);
        }
        benilla_ui::script::LiveState::spell_cooldown(self, r.spell, anchor, ui_now).unwrap_or(IDLE)
    }

    /// The bar slot's word (`[0xc1e358 + slot * 4]`), 0 for an empty one.
    pub(super) fn slot_word(&self, slot: u32) -> Option<u32> {
        let bar = self.slots.as_deref()?;
        Some(
            u8::try_from(slot)
                .ok()
                .and_then(|s| bar.buttons.get(&s))
                .map_or(0, |b| (u32::from(b.kind) << 24) | b.action),
        )
    }

    /// `GetActionTexture`'s icon for a spell, item or pet-action slot (`0x5a97f0`): the spell's
    /// resolver ([`crate::ui_action::slots::spell_icon`]); an item's `Item.dbc` art; a pet action's spell icon or mode or order global.
    pub(super) fn slot_icon(&self, slot: u32) -> Option<Option<benilla_ui::script::ActionIcon>> {
        use benilla_ui::script::ActionIcon;
        let bar = self.slots.as_deref()?;
        let Some(button) = u8::try_from(slot).ok().and_then(|s| bar.buttons.get(&s)) else {
            return Some(None);
        };
        let containers = self.containers.as_ref()?;
        let (objects, items, commands) = containers.item_reads();
        let icon = match button.kind {
            ACTION_KIND_SPELL => self.spells.as_deref().and_then(|spells| {
                let d = spells.catalog.get(button.action)?;
                let me = self.me();
                crate::ui_action::slots::spell_icon(
                    d,
                    self.companions.is_active_spell(button.action, d),
                    spells,
                    me.map(|(_, s)| s),
                    objects,
                    items,
                    containers.icons(),
                    commands,
                )
                .map(ActionIcon::Path)
            }),
            // The `Item.dbc` row's display, else display 0 (`0x5a988e`): no template is read.
            ACTION_KIND_ITEM => Some(ActionIcon::Path(match containers.icons() {
                Some(icons) => icons.carried_icon(button.action),
                None => crate::ui_action::slots::MISSING_ITEM_ICON.to_string(),
            })),
            // A macro's slot shows the weapon faces its bound spell would (`0x5a97f0`); its own
            // icon is the VM's.
            ACTION_KIND_MACRO => self
                .resolve_slot(slot)
                .filter(|r| r.item == 0)
                .and_then(|r| self.spells.as_deref()?.catalog.get(r.spell))
                .and_then(|d| {
                    crate::ui_action::auto_attack_icon(
                        d,
                        self.me().map(|(_, s)| s),
                        &self.spells.as_deref()?.forms,
                        objects,
                        items,
                        containers.icons(),
                        commands,
                    )
                })
                .map(ActionIcon::Path),
            k if k == ACTION_KIND_PET => self.pet_bar.as_deref().and_then(|bar| {
                crate::ui_pet::temp_slot_icon(
                    bar,
                    button.action,
                    self.spells.as_deref().map(|s| &s.catalog),
                )
            }),
            _ => None,
        };
        Some(icon)
    }

    /// A macro's bound item's art (`0x566ac0`): the cached record's display, read with no callback,
    /// else display 0, through the art lookup; the question mark without the display table.
    fn item_art(&self, item: u32) -> Option<String> {
        let containers = self.containers.as_ref()?;
        let (_, items, _) = containers.item_reads();
        let display = items.template_cached(item).map_or(0, |t| t.display_info_id);
        Some(
            crate::ui_items::item_icon(containers.icons(), display)
                .unwrap_or_else(|| crate::ui_action::slots::MISSING_ITEM_ICON.to_string()),
        )
    }

    /// The icon a question-mark macro shows for what it is bound to (`0x566ac0`): the item's art,
    /// or the spell's icon, its `ActiveIconID` while its own aura with flag `0x10` is up on us, or on
    /// our pet for a pet's spell (`0x566be5` -> `0x566bf5`), by the macro's own walk (`0x566c38`,
    /// `0x566c48`); `Some(None)`, which leaves the question mark, for
    /// a macro bound to neither, to a spell with no record, or to an icon id with no row
    /// (`0x566c66` -> `0x566c93`).
    pub(super) fn bound_icon(&self, index: u32) -> Option<Option<String>> {
        use crate::ui_macro::BoundSpell;
        let bound = self.bound.as_deref()?.0.get(&index);
        Some(match bound {
            Some(&BoundSpell::Item(item)) => self.item_art(item),
            Some(&BoundSpell::Spell(spell) | &BoundSpell::PetSpell(spell)) => self
                .spells
                .as_deref()
                .and_then(|s| s.catalog.get(spell))
                .and_then(|d| {
                    let unit = match bound {
                        Some(BoundSpell::PetSpell(_)) => self.pet_bar.as_deref().and_then(|b| {
                            let index = self.index.as_deref()?;
                            index.0.get(&b.spells.pet_guid).copied()
                        }),
                        _ => self.me().map(|(e, _)| e),
                    };
                    let auras = unit.and_then(|e| self.auras.get(e).ok());
                    let active = crate::ui_action::toggle::macro_icon_active(spell, d, auras);
                    crate::ui_action::toggle::shown_icon(d, active)
                }),
            _ => None,
        })
    }

    /// `GetMacroSpell(macro)` (`0x567450`): `(name, rank)` of macro `index`'s bound spell from
    /// `Spell.dbc`, `Some(None)` when unbound or missing.
    pub(super) fn bound_spell_info(&self, index: u32) -> Option<Option<(String, String)>> {
        use crate::ui_macro::BoundSpell;
        let bound = self.bound.as_deref()?;
        let Some(&BoundSpell::Spell(spell) | &BoundSpell::PetSpell(spell)) = bound.0.get(&index)
        else {
            return Some(None);
        };
        let d = self.spells.as_deref().and_then(|s| s.catalog.get(spell));
        Some(d.map(|d| (d.name.clone(), d.rank.clone().unwrap_or_default())))
    }

    /// `GetMacroItem(macro)` (`0x567200`): `(name, link)` for macro `index`'s bound item — first
    /// matching carried instance in the player's bags (`0x754a20`), else the cached template.
    pub(super) fn bound_item_info(&self, index: u32) -> Option<Option<(String, String)>> {
        use crate::ui_macro::BoundSpell;
        let bound = self.bound.as_deref()?;
        let Some(&BoundSpell::Item(item_id)) = bound.0.get(&index) else {
            return Some(None);
        };
        let containers = self.containers.as_ref()?;
        let (objects, items, _) = containers.item_reads();
        let Some(template) = items.template_cached(item_id) else {
            return Some(None);
        };
        let props = containers.props();
        if let Some(me) = objects.player_object() {
            for guid in crate::ui_items::held_guids(me, objects) {
                let Some(fields) = objects.object(guid) else {
                    continue;
                };
                if fields.object_entry() != Some(item_id) {
                    continue;
                }
                let wrapped = fields.item_flags().unwrap_or(0) & 0x8 != 0;
                let roll = if wrapped {
                    0
                } else {
                    fields.item_random_properties_id() as i32
                };
                let name = crate::items::item_display_name(&template.name, roll, props);
                let link_fields = crate::ui_items::object_link_fields(fields, template.flags);
                let link =
                    crate::ui_items::item_link_full(item_id, &link_fields, &name, template.quality);
                return Some(Some((name, link)));
            }
        }
        let link = crate::ui_items::item_link(item_id, &template.name, template.quality);
        Some(Some((template.name.clone(), link)))
    }

    /// `SetMacroItem(macro, item[, target])` (`0x5670d0`).
    pub(super) fn set_macro_item_live(
        &mut self,
        index: u32,
        item: &str,
        target: u64,
    ) -> Option<(
        bool,
        bool,
        std::collections::HashMap<u32, benilla_ui::script::MacroBinding>,
    )> {
        let bound = self.bound.as_deref_mut()?;
        let held = self.containers.as_ref().and_then(|c| {
            let (objects, items, commands) = c.item_reads();
            Some(crate::ui_macro::Held {
                me: objects.player_object()?,
                objects,
                items,
                commands,
                props: c.props(),
            })
        });
        let (changed, resolved) = bound.set_item(index, item, target, held.as_ref());
        let vm = crate::ui_macro::vm_bindings(&bound.0);
        Some((changed, resolved, vm))
    }

    /// `SetMacroSpell(macro, spell[, target])` (`0x567320`).
    pub(super) fn set_macro_spell_live(
        &mut self,
        index: u32,
        spell: &str,
        target: u64,
    ) -> Option<(
        bool,
        bool,
        std::collections::HashMap<u32, benilla_ui::script::MacroBinding>,
    )> {
        let pet = self
            .pet_bar
            .as_deref()
            .zip(self.spells.as_deref())
            .map(|(bar, spells)| crate::ui_pet_book::named_slots(bar, spells));
        let book = self.book.as_deref()?;
        let bound = self.bound.as_deref_mut()?;
        let (changed, resolved) =
            bound.set_spell(index, spell, target, &book.live.book, pet.as_ref());
        let vm = crate::ui_macro::vm_bindings(&bound.0);
        Some((changed, resolved, vm))
    }

    /// A macro verb's table change: a body set parses, a delete shifts the VM's copy; the resolve follows (`0x5660c7`).
    pub(super) fn change_macros(
        &mut self,
        macros: &benilla_ui::script::MacroState,
        change: benilla_ui::script::MacroChange,
    ) -> Option<std::collections::HashMap<u32, benilla_ui::script::MacroBinding>> {
        let shifted = matches!(change, benilla_ui::script::MacroChange::Deleted(_));
        self.with_macros(|table, _book, _pet, _held, bound| {
            crate::ui_macro::apply_change(table, macros, bound, change);
        })?;
        if !shifted {
            return None;
        }
        Some(crate::ui_macro::vm_bindings(&self.bound.as_deref()?.0))
    }

    /// The leading `[...]` lines of macro `index`'s parse (`0x565114`).
    pub(super) fn option_lines(&self, index: u32) -> Option<Vec<String>> {
        self.bound.as_deref()?.option_lines(index)
    }

    /// Macro `index` resolved with the VM's option `pick` and `answer` (`0x5650c0`).
    pub(super) fn find_macro(
        &mut self,
        index: u32,
        pick: Option<&benilla_ui::script::MacroPick>,
        answer: Option<&str>,
    ) -> Option<benilla_ui::script::MacroResolve> {
        self.with_macros(|_table, book, pet, held, bound| {
            crate::ui_macro::resolve_lua(bound, index, pick, answer, book, pet, held)
        })
    }

    /// `f` over the macro records and what their resolve reads.
    fn with_macros<R>(
        &mut self,
        f: impl FnOnce(
            &crate::ui_chat::commands::SlashCommands,
            &benilla_ui::script::SpellBookState,
            Option<&benilla_ui::script::PetBookState>,
            Option<&crate::ui_macro::Held>,
            &mut crate::ui_macro::MacroBoundSpells,
        ) -> R,
    ) -> Option<R> {
        let pet = self
            .pet_bar
            .as_deref()
            .zip(self.spells.as_deref())
            .map(|(bar, spells)| crate::ui_pet_book::named_slots(bar, spells));
        let (table, book) = (self.macro_table.as_deref()?, self.book.as_deref()?);
        let bound = self.bound.as_deref_mut()?;
        let held = self.containers.as_ref().and_then(|c| {
            let (objects, items, commands) = c.item_reads();
            Some(crate::ui_macro::Held {
                me: objects.player_object()?,
                objects,
                items,
                commands,
                props: c.props(),
            })
        });
        Some(f(
            table,
            &book.live.book,
            pet.as_ref(),
            held.as_ref(),
            bound,
        ))
    }

    /// Whether macro `index` is dynamic and on no bar slot, so no frame resolves it.
    pub(super) fn macro_off_bar_dynamic(&self, index: u32) -> Option<bool> {
        let bar = self.slots.as_deref()?;
        Some(
            self.bound.as_deref()?.is_dynamic(index)
                && !bar
                    .buttons
                    .values()
                    .any(|b| b.kind == ACTION_KIND_MACRO && b.action == index),
        )
    }

    /// `GetActionCount` (`0x5a7d10`): an item's count (`0x5a8a60`), else a player spell's reagent
    /// uses (`0x801770`).
    pub(super) fn slot_count(&self, r: Resolved) -> u32 {
        let (Some((_, me)), Some((objects, items, commands))) =
            (self.me(), self.containers.as_ref().map(|c| c.item_reads()))
        else {
            return 0;
        };
        let spells = self.spells.as_deref();
        if r.item != 0 {
            return crate::ui_action::slots::item_count(
                me, objects, items, commands, spells, r.item,
            );
        }
        if r.spell == 0 || r.pet {
            return 0;
        }
        spells.and_then(|s| s.catalog.get(r.spell)).map_or(0, |d| {
            crate::ui_action::slots::reagent_uses(d, |id| {
                crate::ui_items::count_of(
                    &me.0,
                    objects,
                    id,
                    crate::ui_items::InventoryScope::DEFAULT,
                )
            })
        })
    }

    /// `IsConsumableAction` (`0x5a9360`): an item that is ammo, thrown or used up by its charges,
    /// else a player spell that takes reagents.
    pub(super) fn slot_consumable(&self, r: Resolved) -> bool {
        if r.item != 0 {
            let consumable = self
                .containers
                .as_ref()
                .map(|c| c.item_reads())
                .and_then(|(_, items, commands)| items.template(r.item, 0, commands))
                .is_some_and(|t| t.is_consumable());
            if consumable {
                return true;
            }
        }
        !r.pet
            && self
                .spells
                .as_deref()
                .and_then(|s| s.catalog.get(r.spell))
                .is_some_and(|d| d.reagents.iter().any(|&(id, n)| id != 0 && n > 0))
    }

    /// `IsStackableAction` (`0x5a8470`): an item whose template stacks past one.
    pub(super) fn slot_stackable(&self, r: Resolved) -> bool {
        r.item != 0
            && self
                .containers
                .as_ref()
                .map(|c| c.item_reads())
                .and_then(|(_, items, commands)| items.template(r.item, 0, commands))
                .is_some_and(|t| t.stackable > 1)
    }

    /// A pet-action slot's spell (`0x5a80e0`), `None` for a mode, an order or an empty action.
    pub(super) fn slot_pet_spell(&self, r: Resolved) -> Option<u32> {
        r.pet_word
            .filter(|w| !w.is_empty() && w.is_spell())
            .map(|w| w.action())
    }

    /// The bar's walk at a verb's site (`0x5aa470`), `sets_usable` as the verb reads it: whether a slot's bytes moved.
    pub(super) fn bar_update(&mut self, sets_usable: bool) -> Option<bool> {
        let mut caches = self.usable.as_deref()?.clone();
        caches.sets_usable = sets_usable;
        let changed = self.usable_reads(|r| {
            let mut out = Vec::new();
            crate::ui_action::usable_cache::bar_pass(r, &mut caches, &mut out);
            !out.is_empty()
        })?;
        *self.usable.as_deref_mut()? = caches;
        Some(changed)
    }

    /// The slot write (`0x5aae80`, `0x5aaa90` for 0): stored and sent, then the slot's usable bytes
    /// recomputed (`0x5aa390`); `Some(false)` on a locked bar.
    pub(super) fn write_slot_word(&mut self, slot: u32, word: u32) -> Option<bool> {
        let Ok(slot) = u8::try_from(slot) else {
            return Some(false);
        };
        if usize::from(slot) >= crate::ui_action::usable_cache::BAR_SLOTS {
            return Some(false);
        }
        let net = self.commands.as_deref()?;
        let written = self.slots.as_deref_mut()?.write_slot(slot, word, net);
        if written {
            let sets_usable = self.usable.as_deref().is_some_and(|c| c.sets_usable);
            if let Some(fresh) = self.usable_reads(|r| r.slot(slot, sets_usable)) {
                if let Some(caches) = self.usable.as_deref_mut() {
                    caches.slots[usize::from(slot)] = fresh;
                }
            }
        }
        Some(written)
    }
}
