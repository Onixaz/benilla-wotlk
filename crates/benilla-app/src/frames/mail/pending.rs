//! The mail arrival layer: the reference's next-mail time behind `HasNewMail()` and the three
//! recent senders behind `GetLatestThreeSenders()`. It outlives the mailbox window.

use benilla_protocol::messages::{MailSender, MAIL_RECENT_SENDERS};
use bevy::prelude::*;

/// The epsilon `HasNewMail()` (`0x56f350`) and the per-frame step (`0x56ded0`) compare `fabs`
/// against: `[0x9ea27c]`, 2^-22.
const MAIL_TIME_EPSILON: f32 = f32::from_bits(0x3480_0000);

/// The "no mail" stamp the world enter (`0x571530`) and the query sender (`0x56ff70`) write.
const MAIL_TIME_NO_MAIL: f32 = -1.0;

/// The reference's pending-mail state: the next-mail time `[0xace60c]`, the recent senders
/// `[0xbeafe8]` and the deferred re-query flag `[0xbeb1e8]`.
#[derive(Resource)]
pub(crate) struct MailPending {
    /// Seconds until mail is waiting; near 0 lights the icon.
    countdown: f32,
    /// Up to three senders, each with its own delivery countdown; an empty slot has no guid and
    /// no entry.
    senders: [Option<MailSender>; MAIL_RECENT_SENDERS],
    /// Re-ask the server when the mailbox closes.
    do_pending_query: bool,
}

impl Default for MailPending {
    /// No mail waiting and nothing deferred, as the world enter stamps.
    fn default() -> Self {
        Self {
            countdown: MAIL_TIME_NO_MAIL,
            senders: [None; MAIL_RECENT_SENDERS],
            do_pending_query: false,
        }
    }
}

fn near_zero(v: f32) -> bool {
    v.abs() < MAIL_TIME_EPSILON
}

/// The parts of the per-frame step: the recent senders, then the next-mail time.
pub(super) const STEP_PARTS: usize = MAIL_RECENT_SENDERS + 1;

impl MailPending {
    /// `HasNewMail()` (`0x56f350`): `|countdown| < ε`, false at equality and for NaN.
    pub(crate) fn has_new_mail(&self) -> bool {
        near_zero(self.countdown)
    }

    /// Whether any sender delivery delay or the next-mail countdown is ticking down this frame.
    pub(super) fn has_active_countdown(&self) -> bool {
        (self.countdown > 0.0 && !self.countdown.is_nan())
            || self
                .senders
                .iter()
                .flatten()
                .any(|s| (s.guid != 0 || s.entry != 0) && s.delay > 0.0)
    }

    /// Part `part` of the per-frame step (`0x56ded0`), the caller firing its signal before the next
    /// part runs: each named sender in turn, then the next-mail time, counts down while positive and
    /// floors at 0; whether it landed inside ε, which signals `UPDATE_PENDING_MAIL` (`0x56df1d`,
    /// `0x56df70`).
    pub(super) fn step(&mut self, part: usize, delta_secs: f32) -> bool {
        let Some(slot) = self.senders.get_mut(part) else {
            if self.countdown <= 0.0 || self.countdown.is_nan() {
                return false;
            }
            let diff = f64::from(self.countdown) - f64::from(delta_secs);
            self.countdown = if diff > 0.0 { diff as f32 } else { 0.0 };
            return self.has_new_mail();
        };
        let Some(s) = slot
            .as_mut()
            .filter(|s| (s.guid != 0 || s.entry != 0) && s.delay > 0.0)
        else {
            return false;
        };
        s.delay = (s.delay - delta_secs).max(0.0);
        near_zero(s.delay)
    }

    /// The `MSG_QUERY_NEXT_MAIL_TIME` reply (`0x56daf0`): the time and the first three senders as
    /// sent, every later slot cleared; its caller signals whether or not anything changed.
    pub(crate) fn apply_query_reply(&mut self, seconds: f32, senders: &[MailSender]) {
        self.countdown = seconds;
        for (i, slot) in self.senders.iter_mut().enumerate() {
            *slot = senders.get(i).copied();
        }
    }

    /// `QueryNextMailTime` (`0x56ff70`): the query goes out and the time stamps "no mail" with no
    /// signal, so the icon keeps its face until the reply; the deferred re-query is spent.
    pub(super) fn on_query_sent(&mut self) {
        self.countdown = MAIL_TIME_NO_MAIL;
        self.do_pending_query = false;
    }

    /// `ReceivedMail` (`0x5704d0`); `mailbox_open` is its test of the open mailbox. Answers whether
    /// the caller sends the query, which this has already stamped, and whether it then signals
    /// `UPDATE_PENDING_MAIL` (`0x570516`).
    pub(crate) fn received_mail(&mut self, delay: f32, mailbox_open: bool) -> Received {
        if mailbox_open {
            self.do_pending_query = true;
            return Received::default();
        }
        self.on_query_sent();
        let lit = near_zero(delay);
        if lit {
            self.countdown = 0.0;
        } else if self.countdown < 0.0 || self.countdown > delay {
            self.countdown = delay;
        }
        Received { query: true, lit }
    }

    /// The mark-read's tail (`0x56fed6`-`0x56ff3d`): a read arms the close-time re-query, and once
    /// every row is read a waiting icon goes dark; true when it did, which signals (`0x56ff23`).
    pub(super) fn on_mail_read(&mut self, all_read: bool) -> bool {
        let dark = near_zero(self.countdown) && all_read;
        if dark {
            self.countdown = MAIL_TIME_NO_MAIL;
        }
        self.do_pending_query = true;
        dark
    }

    /// The recent-senders update (`0x56de00`): a sender with no unread row left drops out; true
    /// when any dropped, which signals (`0x56debc`). `has_unread` answers for a `(guid, entry)`.
    pub(super) fn update_recent_senders(&mut self, has_unread: impl Fn(u64, u32) -> bool) -> bool {
        let mut changed = false;
        for slot in &mut self.senders {
            if let Some(s) = slot {
                if !has_unread(s.guid, s.entry) {
                    *slot = None;
                    changed = true;
                }
            }
        }
        changed
    }

    /// The senders `GetLatestThreeSenders` lists: named and delivered (`0x56f3cb`).
    pub(super) fn delivered_senders(&self) -> impl Iterator<Item = &MailSender> {
        self.senders
            .iter()
            .flatten()
            .filter(|s| (s.guid != 0 || s.entry != 0) && s.delay <= 0.0)
    }

    pub(super) fn take_do_pending_query(&mut self) -> bool {
        std::mem::take(&mut self.do_pending_query)
    }
}

/// What `ReceivedMail` did: the next-mail query to send, and the signal it raised.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Received {
    pub(crate) query: bool,
    pub(crate) lit: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending_at(countdown: f32) -> MailPending {
        MailPending {
            countdown,
            ..Default::default()
        }
    }

    /// The whole per-frame step; how many of its parts signal.
    fn step(p: &mut MailPending, delta_secs: f32) -> usize {
        (0..STEP_PARTS)
            .filter(|&part| p.step(part, delta_secs))
            .count()
    }

    fn sender(guid: u64, delay: f32) -> MailSender {
        MailSender {
            guid,
            entry: 0,
            message_type: 0,
            stationery: 41,
            delay,
        }
    }

    #[test]
    fn has_new_mail_is_near_zero_not_non_positive() {
        assert!(!MailPending::default().has_new_mail());
        assert!(pending_at(0.0).has_new_mail());
        assert!(!pending_at(-86400.0).has_new_mail());
        assert!(pending_at(MAIL_TIME_EPSILON / 2.0).has_new_mail());
        assert!(!pending_at(MAIL_TIME_EPSILON).has_new_mail());
        assert!(!pending_at(f32::NAN).has_new_mail());
        assert!(!pending_at(30.0).has_new_mail());
    }

    #[test]
    fn the_step_counts_down_and_signals_once_at_zero() {
        let mut none = pending_at(-86400.0);
        assert_eq!(step(&mut none, 1.0), 0);
        assert_eq!(none.countdown, -86400.0);

        let mut counting = pending_at(0.5);
        assert_eq!(step(&mut counting, 0.125), 0);
        assert_eq!(counting.countdown, 0.375);
        assert_eq!(step(&mut counting, 10.0), 1);
        assert!(counting.has_new_mail());
        assert_eq!(
            step(&mut counting, 1.0),
            0,
            "a reached zero does not re-signal"
        );
    }

    #[test]
    fn the_reply_keeps_three_senders_and_each_landing_signals() {
        let mut p = MailPending::default();
        p.apply_query_reply(0.0, &[sender(0xA, 0.0), sender(0xB, 30.0)]);
        assert!(p.has_new_mail());
        let listed: Vec<u64> = p.delivered_senders().map(|s| s.guid).collect();
        assert_eq!(listed, vec![0xA], "a sender still in transit is not listed");
        // Its countdown runs with the frame and signals on arrival, once for each that lands.
        p.apply_query_reply(30.0, &[sender(0xA, 0.0), sender(0xB, 30.0)]);
        assert_eq!(step(&mut p, 30.0), 2, "the sender and the next-mail time");
        assert_eq!(p.delivered_senders().count(), 2);
        // A later reply with fewer senders clears the rest.
        p.apply_query_reply(-86400.0, &[]);
        assert_eq!(p.delivered_senders().count(), 0);
    }

    #[test]
    fn received_mail_queries_first_then_keeps_the_delay() {
        // Mailbox open: only the deferred re-query.
        let mut busy = pending_at(-86400.0);
        assert_eq!(busy.received_mail(0.0, true), Received::default());
        assert_eq!(busy.countdown, -86400.0);
        assert!(busy.take_do_pending_query());

        // No delay: lit at once.
        let mut now = pending_at(-86400.0);
        assert_eq!(
            now.received_mail(0.0, false),
            Received {
                query: true,
                lit: true
            }
        );
        assert!(now.has_new_mail());

        // A delay: the query's stamp is negative, so the delay always takes.
        let mut later = pending_at(5.0);
        assert_eq!(
            later.received_mail(3600.0, false),
            Received {
                query: true,
                lit: false
            }
        );
        assert_eq!(later.countdown, 3600.0);
    }

    #[test]
    fn reading_the_last_unread_mail_darkens_the_icon() {
        let mut p = pending_at(0.0);
        assert!(!p.on_mail_read(false));
        assert!(p.has_new_mail(), "unread mail is left");
        assert!(p.take_do_pending_query());
        assert!(p.on_mail_read(true));
        assert!(!p.has_new_mail());
    }

    #[test]
    fn a_sender_with_nothing_unread_drops_out() {
        let mut p = MailPending::default();
        p.apply_query_reply(0.0, &[sender(0xA, 0.0), sender(0xB, 0.0)]);
        assert!(p.update_recent_senders(|guid, _| guid == 0xB));
        assert_eq!(
            p.delivered_senders().map(|s| s.guid).collect::<Vec<_>>(),
            vec![0xB]
        );
        assert!(
            !p.update_recent_senders(|guid, _| guid == 0xB),
            "none left to drop"
        );
    }

    /// Each landing signals before the next countdown runs (`0x56ded0`): with a sender and the
    /// next-mail time landing in one frame, the sender's listener reads no new mail yet, before
    /// any later system runs.
    #[test]
    fn a_senders_landing_signals_before_the_next_mail_time_lands() {
        let mut rig = crate::frames::lua_api::calls::raise_step_tests::RaiseRig::new(
            &["UPDATE_PENDING_MAIL"],
            "HasNewMail()",
        );
        let mut pending = MailPending::default();
        pending.apply_query_reply(5.0, &[sender(0xA, 5.0)]);
        rig.world().insert_resource(pending);
        rig.advance(6.0);
        assert_eq!(
            rig.frame(super::super::update_pending_mail),
            ["UPDATE_PENDING_MAIL nil 1", "UPDATE_PENDING_MAIL 1 1"]
        );
        assert!(rig.frame(super::super::update_pending_mail).is_empty());
    }

    #[test]
    fn has_active_countdown_matches_idle_and_active_timers() {
        let mut p = MailPending::default();
        assert!(!p.has_active_countdown(), "default no-mail state is idle");

        p.apply_query_reply(0.0, &[sender(0xA, 0.0)]);
        assert!(!p.has_active_countdown(), "delivered mail needs no tick");

        p.apply_query_reply(f32::NAN, &[]);
        assert!(!p.has_active_countdown(), "NaN countdown never ticks");

        p.apply_query_reply(3.0, &[]);
        assert!(p.has_active_countdown(), "positive countdown ticks");

        p.apply_query_reply(-1.0, &[sender(0xA, 2.0)]);
        assert!(p.has_active_countdown(), "pending sender delay ticks");

        p.apply_query_reply(-1.0, &[sender(0, 2.0)]);
        assert!(
            !p.has_active_countdown(),
            "unnamed sender slot does not tick"
        );
    }
}
