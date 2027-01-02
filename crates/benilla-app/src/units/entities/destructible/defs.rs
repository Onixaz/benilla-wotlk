//! The map objects of a destructible building: a def for the model of each damage state, all made
//! when the template lands (`0x710be0`), the intact model's once more, and which of them is shown
//! and solid. A change of state swaps two flags of the defs (`0x70e01a`-`0x70e047`), so the floor
//! under a unit is the new state's in the frame the flags change, with nothing left to load.
//!
//! During a rise ([`Rise`]) more than one is solid: the state that climbs, the one it replaces
//! where that stays up (`0x70e58b`-`0x70e5a7`), and the intact model at rest, which stays hidden
//! (`0x70e5af`).
//!
//! A body at rest isn't tested against the ground, so a change that may take the floor from under
//! our mover queues it a fall ([`Player::try_fall`]).

use benilla_movement::math::{Bounds, Matrix};
use benilla_world::terrain_stream::{FacetMap, FacetWmoObject};
use bevy::prelude::*;

use super::{
    damage_state, state_displays, BuildingSets, DestructibleBuilding, DestructibleModel, Rise,
    DESTRUCTIBLE_STATES,
};
use crate::game_world::facet_objects::{hides, is_wmo, own_matrix, placed_matrix, WirePosition};
use crate::player::Player;
use crate::runtime::async_clock::AsyncClock;
use benilla_session::net::{Guid, NetEntity, ObjectStore};

/// The part of the intact model that is solid at rest while another state rises (`+0x68`), after
/// the states' own.
const BASE: u8 = DESTRUCTIBLE_STATES as u8;

/// A destructible building's defs, from its template's landing on.
#[derive(Component, Debug)]
pub(crate) struct BuildingDefs {
    /// In the order they join the map's list: the states', then the base. A state without a WMO
    /// has none.
    pub(crate) defs: Vec<FacetWmoObject>,
    /// The state shown and solid.
    state: usize,
    rise: Option<Climb>,
}

/// A rise in flight, on the defs.
#[derive(Clone, Copy, Debug)]
struct Climb {
    rise: Rise,
    /// The state left.
    from: usize,
    started: f32,
    /// The heights of the model that climbs and of the one it replaces.
    height: f32,
    from_height: f32,
}

impl Climb {
    /// How far the rise is at `now`, 1 and more once it is over.
    fn progress(&self, now: f32) -> f32 {
        let duration = self.rise.duration(self.height);
        if duration > 0.0 {
            (now - self.started) / duration
        } else {
            1.0
        }
    }
}

impl BuildingDefs {
    /// The defs of a building of these displays that stands at `rest`, in `state`. Each carries the
    /// object's guid as its faces' id (`0x710e19`), and none is a transport's.
    fn new(
        guid: u64,
        displays: [Option<u32>; DESTRUCTIBLE_STATES],
        has_row: bool,
        model_path: impl Fn(u32) -> Option<String>,
        state: usize,
        rest: Matrix,
        hidden: bool,
    ) -> Self {
        let base = displays[0].filter(|_| has_row);
        let defs = displays
            .into_iter()
            .chain([base])
            .zip(0u8..)
            .filter_map(|(display, part)| {
                let model = model_path(display?).filter(|m| is_wmo(m))?;
                Some(FacetWmoObject {
                    guid,
                    part,
                    model,
                    matrix: rest,
                    id: guid,
                    hidden: true,
                    solid: false,
                    moved: false,
                })
            })
            .collect();
        let mut out = Self {
            defs,
            state,
            rise: None,
        };
        out.write(rest, hidden, 0.0);
        out
    }

    /// Takes the building into `state` (`0x70dfa0`). A building without a row keeps the state it
    /// came in (`0x70e6a6`). A change into a state that rises starts the rise when the new model is
    /// read (`0x70e3af`); `model` answers a part's model box once it is.
    ///
    /// The part left, where the change may drop a body that stands on it: up into the damaged or
    /// the destroyed state (`0x70e059`-`0x70e06c`), never back down or into the rebuilt one.
    fn change(
        &mut self,
        state: usize,
        row: Option<&DestructibleModel>,
        model: impl Fn(u8) -> Option<Bounds>,
        now: f32,
    ) -> Option<u8> {
        let row = row.filter(|_| state != self.state)?;
        let height = |part| model(part).map(|b| b.max.z - b.min.z);
        let from = std::mem::replace(&mut self.state, state);
        self.rise = Rise::plan(row, state, None).and_then(|rise| {
            Some(Climb {
                rise,
                from,
                started: now,
                height: height(state as u8)?,
                from_height: height(from as u8).unwrap_or(0.0),
            })
        });
        (state > from && state < DESTRUCTIBLE_STATES - 1).then_some(from as u8)
    }

    /// Writes every def as the building stands at `now`, `rest` being where it was created; one the
    /// client `hidden` shows and holds nothing (`0x70b6e0`). Whether any of them changed.
    fn write(&mut self, rest: Matrix, hidden: bool, now: f32) -> bool {
        let climb = self.rise.map(|c| (c, c.progress(now)));
        let over = climb.filter(|(_, p)| *p >= 1.0).map(|(c, _)| c.from);
        let climb = climb.filter(|(_, p)| *p < 1.0);
        if over.is_some() {
            self.rise = None;
        }
        let mut changed = false;
        for o in &mut self.defs {
            let part = usize::from(o.part);
            let mut shown = part == self.state;
            let mut solid = shown;
            // How far under its rest the rise places it, for one the rise places.
            let mut depth = None;
            if let Some((c, p)) = &climb {
                let (new, old) = c.rise.depths(*p);
                if part == self.state {
                    depth = Some(new * c.height);
                } else if part == c.from && c.rise.keeps_old() {
                    (shown, solid) = (true, true);
                    depth = old.map(|sunk| sunk * c.from_height);
                } else if o.part == BASE {
                    solid = true;
                }
            }
            let mut matrix = rest;
            matrix.rows[3][2] -= depth.unwrap_or(0.0);
            // Its end places the state left at rest again (`0x70ebe5`), and nothing takes the mark
            // of a def placed after its creation away.
            let moved = o.moved || depth.is_some() || over == Some(part);
            let now = (matrix, !shown || hidden, solid && !hidden, moved);
            if (o.matrix, o.hidden, o.solid, o.moved) != now {
                (o.matrix, o.hidden, o.solid, o.moved) = now;
                changed = true;
            }
        }
        changed
    }
}

impl BuildingSets<'_> {
    /// The defs of a building once its template has landed.
    fn defs(
        &self,
        guid: u64,
        store: &ObjectStore,
        rest: Matrix,
        hidden: bool,
    ) -> Option<BuildingDefs> {
        let template = self.templates.as_deref()?.get(guid)?.destructible?;
        let catalog = &self.gameobjects.as_deref()?.catalog;
        let row = self.row(guid, store);
        Some(BuildingDefs::new(
            guid,
            state_displays(row, template.display_id, catalog),
            row.is_some(),
            |display| catalog.model_path(display).map(str::to_owned),
            damage_state(store.0.gameobject_flags()),
            rest,
            hidden,
        ))
    }
}

/// Makes each building's defs when its template lands, and hands the map the ones a change of
/// state, a rise, or the client's hiding it writes, ahead of the mover, as the packet's handler does
/// (`0x70e6a0` -> `0x70dfa0`), with the fall our mover then tries. One that stands costs nothing.
#[allow(clippy::type_complexity)] // one query's columns
pub(crate) fn tend_building_defs(
    mut commands: Commands,
    clock: AsyncClock,
    sets: BuildingSets,
    mut map: Option<ResMut<FacetMap>>,
    mut player: Option<ResMut<Player>>,
    mut buildings: Query<
        (
            Entity,
            &Guid,
            &NetEntity,
            Ref<ObjectStore>,
            Ref<WirePosition>,
            Option<Ref<Visibility>>,
            Option<&mut BuildingDefs>,
        ),
        With<DestructibleBuilding>,
    >,
) {
    let now = clock.frame().elapsed_secs();
    for (entity, guid, net, store, wire, shown, defs) in &mut buildings {
        let hidden = hides(shown.as_deref());
        let Some(mut defs) = defs else {
            if let Some(defs) = sets.defs(guid.0, &store, placed_matrix(&wire), hidden) {
                commands.entity(entity).insert(defs);
            }
            continue;
        };
        let stands = !store.is_changed()
            && !wire.is_changed()
            && !shown.is_some_and(|s| s.is_changed())
            && defs.rise.is_none();
        if stands {
            continue;
        }
        let building = defs.bypass_change_detection();
        let model = |part| map.as_deref()?.wmo_object_box(guid.0, part);
        let left = building.change(
            damage_state(store.0.gameobject_flags()),
            sets.row(guid.0, &store),
            model,
            now,
        );
        if let (Some(player), Some(floor)) = (&mut player, left.and_then(model)) {
            if player.stands_in(&own_matrix(&wire, &store, net.scale), &floor) {
                player.try_fall(clock.now());
            }
        }
        if building.write(placed_matrix(&wire), hidden, now) {
            defs.set_changed();
            // The shown ones first (`0x70e01a`, then `0x70e034`): what stood on the state left
            // links into the new one when the old one hides.
            if let Some(map) = &mut map {
                for hidden in [false, true] {
                    for o in defs.defs.iter().filter(|o| o.hidden == hidden) {
                        map.place_wmo_object(o);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
