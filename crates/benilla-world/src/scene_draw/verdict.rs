//! Whether the scene draws an entity: the one place its hierarchy's hides ([`Visibility`]) and the
//! frame's culls ([`SceneKept`], [`SceneCast`]) are folded, up its chain. 12340 keeps the answer on
//! the model: the kept path sets its draw bits (`0x793188`, `0x7931ab`) and the left-out pass clears
//! them (`0x793535`-`0x793546`), and every reader tests those.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use bevy::ecs::query::QueryFilter;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::billboard::BillboardCard;
use crate::scene_list::{SceneCast, SceneKept};

/// What stands over an entity: whether its hierarchy shows it, and whether the frame's culls kept
/// it, or left it to the shadow maps alone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SceneVerdict {
    /// Nothing up the chain hides it.
    pub shown: bool,
    /// Nothing up the chain was left out by the frame's culls.
    pub kept: bool,
    /// Kept, or left out but reaching a shadow map ([`SceneCast`]).
    pub taken: bool,
}

impl SceneVerdict {
    /// Nothing stands over it.
    const OPEN: Self = Self {
        shown: true,
        kept: true,
        taken: true,
    };

    /// Whether a view draws it.
    pub fn drawn(self) -> bool {
        self.shown && self.kept
    }

    /// Whether a view or a shadow map draws it.
    pub fn posed(self) -> bool {
        self.shown && self.taken
    }

    fn bits(self) -> u32 {
        u32::from(self.shown) | u32::from(self.kept) << 1 | u32::from(self.taken) << 2
    }

    fn of_bits(bits: u32) -> Self {
        Self {
            shown: bits & 1 != 0,
            kept: bits & 2 != 0,
            taken: bits & 4 != 0,
        }
    }
}

/// Reads the scene's verdict on an entity off its live chain: its own [`Visibility`] and every
/// ancestor's it inherits from, and each node's cull. A hide written a moment ago counts; a cull's
/// answer read ahead of the culls is the last frame's, as 12340's hit test and name text read the
/// last frame's drawn models. `F` narrows the nodes read, to stay disjoint from a system's own
/// writes; a node it leaves out, or that is gone, hides nothing.
#[derive(SystemParam)]
pub struct SceneShown<'w, 's, F: QueryFilter + 'static = ()> {
    #[allow(clippy::type_complexity)]
    nodes: Query<
        'w,
        's,
        (
            Option<&'static Visibility>,
            Option<&'static ChildOf>,
            Option<&'static SceneKept>,
            Option<&'static SceneCast>,
        ),
        (Or<(With<Visibility>, With<SceneKept>)>, F),
    >,
}

impl<F: QueryFilter + 'static> SceneShown<'_, '_, F> {
    /// Whether `entity` is in the visibility tree.
    pub fn holds(&self, entity: Entity) -> bool {
        self.nodes.contains(entity)
    }

    /// Whether nothing up `entity`'s chain hides it, whatever the culls said.
    pub fn shown(&self, entity: Entity) -> bool {
        self.judge(entity).shown
    }

    /// Whether the scene draws `entity`.
    pub fn drawn(&self, entity: Entity) -> bool {
        self.judge(entity).drawn()
    }

    /// Whether a view or a shadow map draws `entity`, so its bones are worth posing.
    pub fn posed(&self, entity: Entity) -> bool {
        self.judge(entity).posed()
    }

    /// Whether the culls kept `entity`'s body, hidden or not.
    pub fn kept(&self, entity: Entity) -> bool {
        self.judge(entity).kept
    }

    /// The verdict on `entity`, folded from it up while the nodes inherit.
    pub fn judge(&self, entity: Entity) -> SceneVerdict {
        let mut verdict = SceneVerdict::OPEN;
        let mut at = Some(entity);
        while let Some(Ok((own, parent, kept, cast))) = at.map(|e| self.nodes.get(e)) {
            let kept = kept.is_none_or(|k| k.0);
            verdict.kept &= kept;
            verdict.taken &= kept || cast.is_some_and(|c| c.0);
            verdict.shown = own != Some(&Visibility::Hidden);
            let on = own == Some(&Visibility::Inherited);
            at = parent.filter(|_| on).map(ChildOf::parent);
        }
        verdict
    }

    /// The verdict on a model batch: its own, under the model's a card follows.
    pub(crate) fn batch(&self, batch: Entity, card: Option<&BillboardCard>) -> SceneVerdict {
        let own = self.judge(batch);
        match card.and_then(BillboardCard::follows) {
            Some(owner) if own.shown => {
                let over = self.judge(owner);
                SceneVerdict {
                    shown: over.shown,
                    kept: own.kept && over.kept,
                    taken: own.taken && over.taken,
                }
            }
            _ => own,
        }
    }

    /// Whether a batch is worth its mesh: neither it nor its hierarchy is hidden and its body is
    /// drawn or casts. Its own cull is left aside, and a card, a world root, goes by its own hide.
    pub(crate) fn batch_posed(&self, batch: Entity) -> bool {
        match self.nodes.get(batch) {
            Ok((Some(Visibility::Hidden), ..)) => false,
            Ok((Some(Visibility::Inherited), Some(parent), ..)) => self.posed(parent.parent()),
            Ok(_) | Err(_) => true,
        }
    }
}

/// The node a batch's verdict hangs on: the parent it is drawn under, or for a billboard card, which
/// is a world root, the model it follows.
pub(crate) fn body_of(card: Option<&BillboardCard>, parent: Option<&ChildOf>) -> Option<Entity> {
    card.and_then(BillboardCard::follows)
        .or(parent.map(ChildOf::parent))
}

/// The verdicts on the bodies one walk's batches hang under, each read once however many batches
/// ask: by entity index, the walk that read it over its bits. The table outlives the walk.
#[derive(Default)]
pub(crate) struct BodyVerdicts {
    walk: u32,
    slots: Vec<AtomicU32>,
    /// One past the highest index asked for that the table does not hold.
    wanted: AtomicUsize,
    read: AtomicUsize,
}

impl BodyVerdicts {
    /// Starts a walk with no body read, over a table that holds what the last one asked for.
    pub fn begin(&mut self) {
        // Three bits of a slot are the verdict's; walk zero is a slot never read.
        self.walk = ((self.walk + 1) & (u32::MAX >> 3)).max(1);
        *self.read.get_mut() = 0;
        let wanted = *self.wanted.get_mut();
        if self.slots.len() < wanted {
            self.slots
                .resize_with(wanted.next_power_of_two(), AtomicU32::default);
        }
    }

    /// The verdict on `body`, from `judge` on the walk's first ask. Two threads asking at once read
    /// the same chain to the same answer.
    pub fn of(&self, body: Entity, judge: impl FnOnce() -> SceneVerdict) -> SceneVerdict {
        let at = body.index_u32() as usize;
        let Some(slot) = self.slots.get(at) else {
            self.wanted.fetch_max(at + 1, Ordering::Relaxed);
            self.read.fetch_add(1, Ordering::Relaxed);
            return judge();
        };
        let held = slot.load(Ordering::Relaxed);
        if held >> 3 == self.walk {
            return SceneVerdict::of_bits(held);
        }
        let verdict = judge();
        self.read.fetch_add(1, Ordering::Relaxed);
        slot.store(self.walk << 3 | verdict.bits(), Ordering::Relaxed);
        verdict
    }

    /// The walk's number.
    pub fn walk(&self) -> u32 {
        self.walk
    }

    /// How many bodies the walk has read.
    pub fn read(&self) -> usize {
        self.read.load(Ordering::Relaxed)
    }
}
