//! The host's state lent into a call into Lua with no `unsafe`: [`lend`] wraps the host's `&mut`
//! in an mlua scoped userdata for the length of one closure, and a verb (or the host itself, between
//! its own calls) reaches it through [`with_lent`], a runtime-checked borrow that cannot outlive
//! the closure. A borrow held across a raise makes the listener's borrow fail, which panics: never
//! two `&mut` to one state. The VM's handler guard turns that panic into a script error, so a debug
//! build panics again where the outermost loan ends. A step that holds the loan and raises lends its
//! own reborrow again, so a listener's nested press runs inside the raise, as 12340 re-enters the
//! cast entry from a `UNIT_SPELLCAST_SENT` listener (`0x80b556` before the GCD arm `0x80b583`).

use std::cell::RefCell;
use std::collections::HashMap;

use mlua::{AnyUserData, Lua};

use super::LiveState;

/// One loan live on this thread: a host's state lent for one closure as a scoped userdata (once
/// its scope ends mlua has destructed it, so a handle left behind only ever fails to borrow), and
/// the view builder over it; `None` takes the host's own ([`set_live_access`]).
struct Loan(AnyUserData, Option<LiveAccess>);

/// The loans live on this thread, innermost last, and the first borrow that failed under them.
#[derive(Default)]
struct Loans {
    live: Vec<Loan>,
    /// A borrow held across a raise, failed inside a listener whose guard may swallow the panic.
    held_across: Option<String>,
}

thread_local! {
    static LOANS: RefCell<Loans> = RefCell::new(Loans::default());
    /// The host's view builder: turns the innermost loan into the verbs' [`LiveState`].
    static LIVE_ACCESS: RefCell<Option<LiveAccess>> = const { RefCell::new(None) };
    /// The host's faction-list access over its own loan ([`set_reputation_access`]).
    static REPUTATION_ACCESS: RefCell<Option<ReputationAccess>> = const { RefCell::new(None) };
}

/// A host step that holds the lent state for its whole run (a one-shot system, an applier): the
/// loan depth it holds at and where it began. It calls no Lua: what it raises goes on the host's
/// own handler queue and fires as the step returns, with the state lent again.
struct Hold(usize, &'static std::panic::Location<'static>);

thread_local! {
    /// The host steps open on this thread, innermost last.
    static HOLDS: RefCell<Vec<Hold>> = const { RefCell::new(Vec::new()) };
}

/// Ends the hold on return and on unwind.
struct Release;

impl Drop for Release {
    fn drop(&mut self) {
        HOLDS.with_borrow_mut(|h| {
            h.pop();
        });
    }
}

/// Run `f`, a host step that holds the lent state: a raise or a call into Lua made inside it at
/// the same loan depth fails a debug build ([`assert_not_held`]); a loan the step makes itself
/// (its own reborrow lent at a raise) lifts the hold for that loan. The shipped build keeps no hold.
#[track_caller]
pub fn hold<R>(f: impl FnOnce() -> R) -> R {
    if !cfg!(debug_assertions) {
        return f();
    }
    let at = std::panic::Location::caller();
    HOLDS.with_borrow_mut(|h| h.push(Hold(depth(), at)));
    let _release = Release;
    f()
}

/// Fail a debug build when the VM is about to raise or run Lua inside a host step that holds the
/// lent state ([`hold`]): a listener's verb would find the state borrowed, or nothing lent.
pub(crate) fn assert_not_held() {
    if cfg!(debug_assertions) {
        let depth = depth();
        let at = HOLDS.with_borrow(|h| h.last().filter(|hold| hold.0 == depth).map(|hold| hold.1));
        if let Some(at) = at {
            panic!(
                "the VM raised inside a host step that holds the lent state ({at}): raise on the handler queue, or lend the `World` at the raise"
            );
        }
    }
}

/// Builds the live view over the innermost loan and runs the closure on it; `false` when nothing
/// of the host's type is lent.
pub type LiveAccess = fn(&mut dyn FnMut(&mut dyn LiveState)) -> bool;

/// Name the host's view builder, read by [`super::read_live`] and [`super::write_live`] over a
/// loan made by [`lend`].
pub fn set_live_access(access: LiveAccess) {
    LIVE_ACCESS.with_borrow_mut(|a| *a = Some(access));
}

/// Runs the closure on the host's faction list and faction table over the innermost loan; `false`
/// when nothing of the host's type is lent.
pub type ReputationAccess =
    fn(&mut dyn FnMut(&mut super::FactionList, &mut dyn super::FactionTable)) -> bool;

/// Name the host's faction-list access: the list and the reputation store it writes are read by
/// the host's other views, so the host lends them apart from its view builder.
pub fn set_reputation_access(access: ReputationAccess) {
    REPUTATION_ACCESS.with_borrow_mut(|a| *a = Some(access));
}

/// `f` over the faction list and table of the innermost loan: the host's own access over a host
/// loan, the lent view's [`LiveState::reputation`] over a view; `false` with neither.
pub(crate) fn reputation(
    f: &mut dyn FnMut(&mut super::FactionList, &mut dyn super::FactionTable),
) -> bool {
    let Some(access) = LOANS.with_borrow(|l| l.live.last().map(|Loan(_, access)| *access)) else {
        return false;
    };
    if access.is_none() {
        if let Some(host) = REPUTATION_ACCESS.with_borrow(|a| *a) {
            return host(f);
        }
    }
    live(|l| l.reputation(f)).unwrap_or(false)
}

/// Pops the loan on return and on unwind.
struct Pop;

impl Drop for Pop {
    fn drop(&mut self) {
        forget_reads();
        LOANS.with_borrow_mut(|l| {
            l.live.pop();
            // A panic leaving the outermost loan carries the record itself; the next loan starts clean.
            if l.live.is_empty() && std::thread::panicking() {
                l.held_across = None;
            }
        });
    }
}

/// Run `f` with `host` lent to every [`with_lent`] it reaches; the loan ends before this returns.
pub fn lend<W: 'static, R>(lua: &Lua, host: &mut W, f: impl FnOnce() -> R) -> R {
    lend_with(lua, host, None, f)
}

/// Run `f` with `view` lent as the verbs' live view; the loan ends before this returns.
pub fn lend_live<V: LiveState + 'static, R>(lua: &Lua, view: &mut V, f: impl FnOnce() -> R) -> R {
    lend_with(lua, view, Some(view_access::<V>), f)
}

/// The view builder over a lent [`LiveState`] `V`: the view itself.
fn view_access<V: LiveState + 'static>(f: &mut dyn FnMut(&mut dyn LiveState)) -> bool {
    with_lent::<V, _>(|v| f(v)).is_some()
}

/// [`lend`], with `access` as the view builder over the loan.
fn lend_with<W: 'static, R>(
    lua: &Lua,
    host: &mut W,
    access: Option<LiveAccess>,
    f: impl FnOnce() -> R,
) -> R {
    let mut f = Some(f);
    let mut out = None;
    lua.scope(|scope| {
        let ud = scope.create_any_userdata_ref_mut(host)?;
        forget_reads();
        LOANS.with_borrow_mut(|l| l.live.push(Loan(ud, access)));
        let _pop = Pop;
        out = f.take().map(|f| f());
        Ok(())
    })
    .expect("a scoped loan is made");
    if !lent() {
        // A handler guard may have swallowed the panic as a script error: a debug build fails here.
        if let Some(held) = LOANS.with_borrow_mut(|l| l.held_across.take()) {
            debug_assert!(false, "{held}");
        }
    }
    out.expect("the loan ran its closure")
}

/// `f` over the innermost loan of a `W`, `None` with none lent (or the innermost lends another
/// type). A borrow of a loan already borrowed panics: the caller holds it across a raise.
pub fn with_lent<W: 'static, R>(f: impl FnOnce(&mut W) -> R) -> Option<R> {
    if !READING.get() {
        forget_reads();
    }
    let ud = LOANS.with_borrow(|l| l.live.last().map(|Loan(ud, _)| ud.clone()))?;
    match ud.borrow_mut_scoped::<W, R>(f) {
        Ok(r) => Some(r),
        Err(mlua::Error::UserDataBorrowMutError | mlua::Error::UserDataBorrowError) => {
            held_across(std::any::type_name::<W>())
        }
        Err(_) => None,
    }
}

/// A lent state borrowed while a borrow of it is held: recorded for the loan's end, then a panic.
fn held_across(name: &str) -> ! {
    let held = format!(
        "the lent {name} is borrowed across a raise: drop the borrow before calling into Lua, or \
         lend the reborrow again"
    );
    LOANS.with_borrow_mut(|l| l.held_across.get_or_insert_with(|| held.clone()).len());
    panic!("{held}")
}

/// Whether a loan lives on this thread.
pub fn lent() -> bool {
    depth() != 0
}

/// How many loans live on this thread, each lent inside the one before it.
pub fn depth() -> usize {
    LOANS.with_borrow(|l| l.live.len())
}

/// [`super::write_live`]'s way to the view through the innermost loan.
pub(crate) fn live<R>(f: impl FnOnce(&mut dyn LiveState) -> R) -> Option<R> {
    let access = LOANS.with_borrow(|l| l.live.last().map(|Loan(_, access)| *access))?;
    let access = access.or_else(|| LIVE_ACCESS.with_borrow(|a| *a))?;
    let mut f = Some(f);
    let mut out = None;
    access(&mut |l| out = f.take().map(|f| f(l)));
    out
}

/// [`super::read_live`]'s way to the view. The read's own borrow of the loan keeps the cached
/// reads: it writes nothing.
pub(crate) fn live_ref<R>(f: impl FnOnce(&dyn LiveState) -> R) -> Option<R> {
    let _reading = Reading::enter();
    live(|l| f(l))
}

// ── Cached reads ──────────────────────────────────────────────────────────────────────────────
// 12340 resolves a unit on every call (0x60c2a0: the token at 0x60abf0, the object at 0x4d4db0);
// each read here builds the host's view over the `World` instead. Within one loan the state only
// moves through a borrow of the loan, so a read's answer is kept until the next borrow that is not
// a read's own, or the loan's start or end: a kept answer is the one the read would give.

thread_local! {
    /// Whether a read's own borrow of the loan is under way.
    static READING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static READS: RefCell<Reads> = RefCell::new(Reads::default());
}

/// Whether the active borrow of the loan is a read-only [`super::read_live`] call.
pub fn is_reading() -> bool {
    READING.get()
}

/// Marks a read's borrow for its length, unwinds included.
struct Reading(bool);

impl Reading {
    fn enter() -> Reading {
        Reading(READING.replace(true))
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        READING.set(self.0);
    }
}

/// The view's answers to a unit's hop walks, by the hop text, each as the view gave it.
type HopAnswers = HashMap<Vec<u8>, Option<Option<u64>>>;

/// The answers of the reads made since the loan last moved, each as the view gave it; a read no
/// view answered is not kept.
#[derive(Default)]
struct Reads {
    /// By base and focus, then by the hop text, so a hit looks up a borrowed slice: no allocation.
    tokens: HashMap<(super::UnitBase, u64), HopAnswers>,
    hops: HashMap<u64, HopAnswers>,
    units: HashMap<u64, Option<Option<super::UnitState>>>,
    bases: HashMap<super::UnitBase, Option<u64>>,
    names: HashMap<u64, Option<Option<String>>>,
    casts: HashMap<(u64, bool), Option<super::UnitCast>>,
    player_level: HashMap<(), Option<u32>>,
    /// Whether any map holds an answer, so a forget with none kept touches no map.
    any: bool,
}

fn forget_reads() {
    READS.with_borrow_mut(|r| {
        if r.any {
            *r = Reads::default();
        }
    });
}

/// `read` through `map`'s answer for `key`, kept until the loan moves.
fn cached<K, V>(
    map: fn(&mut Reads) -> &mut HashMap<K, V>,
    key: K,
    read: impl FnOnce() -> Option<V>,
) -> Option<V>
where
    K: std::hash::Hash + Eq,
    V: Clone,
{
    if let Some(hit) = READS.with_borrow_mut(|r| map(r).get(&key).cloned()) {
        return Some(hit);
    }
    let answer = read()?;
    READS.with_borrow_mut(|r| {
        r.any = true;
        map(r).insert(key, answer.clone());
    });
    Some(answer)
}

/// `read` through the answer kept for `text` in the inner map `map` picks, as [`cached`] does.
fn cached_by_text<V: Clone>(
    map: impl Fn(&mut Reads) -> &mut HashMap<Vec<u8>, V>,
    text: &[u8],
    read: impl FnOnce() -> Option<V>,
) -> Option<V> {
    if let Some(hit) = READS.with_borrow_mut(|r| map(r).get(text).cloned()) {
        return Some(hit);
    }
    let answer = read()?;
    READS.with_borrow_mut(|r| {
        r.any = true;
        map(r).insert(text.to_vec(), answer.clone());
    });
    Some(answer)
}

/// [`super::read_live`] of `LiveState::unit_token`, kept until the loan moves.
pub(crate) fn read_unit_token(
    base: super::UnitBase,
    hops: super::Hops<'_>,
    focus: u64,
) -> Option<Option<Option<u64>>> {
    cached_by_text(
        |r| r.tokens.entry((base, focus)).or_default(),
        hops.text(),
        || super::read_live(|l| l.unit_token(base, hops, focus)),
    )
}

/// [`super::read_live`] of `LiveState::unit_hops`, kept until the loan moves.
pub(crate) fn read_unit_hops(guid: u64, hops: super::Hops<'_>) -> Option<Option<Option<u64>>> {
    cached_by_text(
        |r| r.hops.entry(guid).or_default(),
        hops.text(),
        || super::read_live(|l| l.unit_hops(guid, hops)),
    )
}

/// [`super::read_live`] of `LiveState::unit_state`, kept until the loan moves.
pub(crate) fn read_unit_state(guid: u64) -> Option<Option<Option<super::UnitState>>> {
    cached(
        |r| &mut r.units,
        guid,
        || super::read_live(|l| l.unit_state(guid)),
    )
}

/// [`super::read_live`] of `LiveState::unit_base`, kept until the loan moves: `"player"` and
/// `"target"` read it in every pair getter.
pub(crate) fn read_unit_base(base: super::UnitBase) -> Option<Option<u64>> {
    cached(
        |r| &mut r.bases,
        base,
        || super::read_live(|l| l.unit_base(base)),
    )
}

/// [`super::read_live`] of `LiveState::unit_name`, kept until the loan moves.
pub(crate) fn read_unit_name(guid: u64) -> Option<Option<Option<String>>> {
    cached(
        |r| &mut r.names,
        guid,
        || super::read_live(|l| l.unit_name(guid)),
    )
}

/// [`super::read_live`] of `LiveState::unit_cast`, kept until the loan moves.
pub(crate) fn read_unit_cast(guid: u64, channel: bool) -> Option<Option<super::UnitCast>> {
    cached(
        |r| &mut r.casts,
        (guid, channel),
        || super::read_live(|l| l.unit_cast(guid, channel)),
    )
}

/// [`super::read_live`] of `LiveState::player_level`, kept until the loan moves.
pub(crate) fn read_player_level() -> Option<Option<u32>> {
    cached(
        |r| &mut r.player_level,
        (),
        || super::read_live(|l| l.player_level()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The loan reaches a Lua-called function, ends with its closure, and a borrow held across a
    /// call into Lua makes the inner borrow panic, where a re-lent reborrow reaches it.
    #[test]
    fn a_loan_is_scoped_runtime_checked_and_relendable() {
        let lua = Lua::new();
        let bump = lua
            .create_function(|_, ()| Ok(with_lent::<u32, _>(|n| *n += 1).is_some()))
            .unwrap();
        lua.globals().set("Bump", bump).unwrap();
        let mut n = 0u32;
        lend(&lua, &mut n, || {
            lua.load("assert(Bump())").exec().unwrap();
            // The host's own short borrow between calls.
            assert_eq!(with_lent::<u32, _>(|n| *n), Some(1));
            // Lent again from inside a borrow: the listener reaches the reborrow.
            with_lent::<u32, _>(|n| lend(&lua, n, || lua.load("Bump()").exec().unwrap()));
        });
        assert_eq!(n, 2);
        assert!(!lent());
        // The chunk's error is dropped, as a handler guard drops it: the loan's end still fails.
        let held = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            lend(&lua, &mut n, || {
                let swallowed = with_lent::<u32, _>(|_| lua.load("Bump()").exec().is_err());
                assert_eq!(
                    swallowed,
                    Some(true),
                    "the chunk returns the panic as its error"
                );
            })
        }));
        let message = held
            .err()
            .and_then(|e| e.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        assert!(message.contains("borrowed across a raise"), "{message}");
        assert!(!lent(), "the loan is popped on unwind");
        assert!(!lua.load("return Bump()").eval::<bool>().unwrap());
        // A held borrow whose panic propagates out of the loan leaves the next loan clean.
        let propagated = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            lend(&lua, &mut n, || {
                with_lent::<u32, _>(|_| with_lent::<u32, _>(|_| ()));
            })
        }));
        assert!(propagated.is_err());
        lend(&lua, &mut n, || lua.load("assert(Bump())").exec().unwrap());
    }

    /// A host step that holds the lent state fails a debug build when the VM raises inside it,
    /// and a loan the step makes itself lifts the hold for its length.
    #[test]
    #[cfg(debug_assertions)]
    fn a_raise_inside_a_host_step_fails_and_its_own_loan_lifts_the_hold() {
        let lua = Lua::new();
        let mut n = 0u32;
        assert_not_held();
        let held = std::panic::catch_unwind(|| hold(assert_not_held));
        assert!(held.is_err(), "a raise inside the step fails");
        assert_not_held();
        hold(|| lend(&lua, &mut n, assert_not_held));
        lend(&lua, &mut n, || {
            let held = std::panic::catch_unwind(|| hold(assert_not_held));
            assert!(held.is_err(), "a step inside a loan holds at its depth");
        });
    }
}
