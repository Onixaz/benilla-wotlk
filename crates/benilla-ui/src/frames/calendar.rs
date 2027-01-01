//! The calendar's wire forms: each message as the event the script store takes, each of its requests as
//! the packet it sends.

use crate::script::{
    CalendarCommandResultView, CalendarEventRowView, CalendarEventUpdateView, CalendarEventView,
    CalendarHolidayRowView, CalendarInviteAddedView, CalendarInviteAlertView,
    CalendarInviteRefView, CalendarInviteeView, CalendarLockoutView, CalendarRequest,
    CalendarResetView, CalendarSnapshotView, CalendarStatusView, CalendarWire,
};
use benilla_protocol::messages::{
    CalendarCommand, CalendarEventFields, CalendarNewInvite, CalendarPacket,
};

/// A side by its faction group mask: 0 Horde, 1 Alliance, -1 neither (`0x6d6e90`).
pub fn side(mask: u32) -> i32 {
    if mask & 0x4 != 0 {
        0
    } else if mask & 0x2 != 0 {
        1
    } else {
        -1
    }
}

/// A request as its send; `None` for the mailbox re-query.
pub fn command(request: CalendarRequest) -> Option<CalendarCommand> {
    use CalendarCommand as C;
    use CalendarRequest as R;
    Some(match request {
        R::GetCalendar => C::GetCalendar,
        R::GetNumPending => C::GetNumPending,
        R::GetEvent { event_id } => C::GetEvent { event_id },
        R::GuildFilter {
            min_level,
            max_level,
            min_rank,
        } => C::GuildFilter {
            min_level,
            max_level,
            min_rank,
        },
        R::ArenaTeam { team_id } => C::ArenaTeam { team_id },
        R::AddEvent {
            title,
            description,
            event_type,
            repeat,
            max_size,
            texture,
            date,
            lockout_date,
            flags,
            invites,
        } => C::AddEvent {
            event: CalendarEventFields {
                title,
                description,
                event_type,
                repeat,
                max_size,
                texture,
                date,
                lockout_date,
                flags,
            },
            invites: invites.map(|list| {
                list.into_iter()
                    .map(|i| CalendarNewInvite {
                        guid: i.guid,
                        status: i.status,
                        moderator: i.moderator,
                    })
                    .collect()
            }),
        },
        R::UpdateEvent {
            event_id,
            moderator_invite,
            title,
            description,
            event_type,
            repeat,
            max_size,
            texture,
            date,
            lockout_date,
            flags,
        } => C::UpdateEvent {
            event_id,
            moderator_invite,
            event: CalendarEventFields {
                title,
                description,
                event_type,
                repeat,
                max_size,
                texture,
                date,
                lockout_date,
                flags,
            },
        },
        R::RemoveEvent {
            event_id,
            moderator_invite,
            guild,
        } => C::RemoveEvent {
            event_id,
            moderator_invite,
            guild,
        },
        R::RemoveDayEvent {
            event_id,
            invite_id,
            flags,
        } => C::RemoveDayEvent {
            event_id,
            invite_id,
            flags,
        },
        R::CopyEvent {
            event_id,
            invite_id,
            date,
        } => C::CopyEvent {
            event_id,
            invite_id,
            date,
        },
        R::Invite {
            event_id,
            moderator_invite,
            name,
            pre_invite,
            guild_event,
        } => C::Invite {
            event_id,
            moderator_invite,
            name,
            pre_invite,
            guild_event,
        },
        R::Rsvp {
            event_id,
            invite_id,
            status,
        } => C::Rsvp {
            event_id,
            invite_id,
            status,
        },
        R::RemoveInvite {
            guid,
            invite_id,
            moderator_invite,
            event_id,
        } => C::RemoveInvite {
            guid,
            invite_id,
            moderator_invite,
            event_id,
        },
        R::SetStatus {
            guid,
            event_id,
            invite_id,
            moderator_invite,
            status,
        } => C::SetStatus {
            guid,
            event_id,
            invite_id,
            moderator_invite,
            status,
        },
        R::SetModerator {
            guid,
            event_id,
            invite_id,
            moderator_invite,
            status,
        } => C::SetModerator {
            guid,
            event_id,
            invite_id,
            moderator_invite,
            status,
        },
        R::Complain {
            creator,
            event_id,
            invite_id,
        } => C::Complain {
            creator,
            event_id,
            invite_id,
        },
        R::SignUp {
            event_id,
            tentative,
        } => C::SignUp {
            event_id,
            tentative,
        },
        R::ReceivedMail | R::AskName(_) => return None,
    })
}

/// A message as the engine takes it.
pub fn wire(packet: CalendarPacket) -> CalendarWire {
    use CalendarPacket as P;
    use CalendarWire as W;
    let lockout = |l: benilla_protocol::messages::CalendarLockout| CalendarLockoutView {
        map: l.map,
        difficulty: l.difficulty,
        reset: l.reset,
        instance_id: l.instance_id,
    };
    match packet {
        P::SendCalendar(s) => W::SendCalendar(Box::new(CalendarSnapshotView {
            invites: s
                .invites
                .into_iter()
                .map(|i| CalendarInviteRefView {
                    event_id: i.event_id,
                    invite_id: i.invite_id,
                    status: i.status,
                    rank: i.rank,
                    invite_type: i.invite_type,
                    inviter: i.inviter,
                })
                .collect(),
            events: s
                .events
                .into_iter()
                .map(|e| CalendarEventRowView {
                    event_id: e.event_id,
                    title: e.title,
                    event_type: e.event_type,
                    start: e.start,
                    flags: e.flags,
                    texture: e.texture,
                    creator: e.creator,
                })
                .collect(),
            server_now: s.server_now,
            server_date: s.server_date,
            lockouts: s.lockouts.into_iter().map(lockout).collect(),
            reset_base: s.reset_base,
            resets: s
                .resets
                .into_iter()
                .map(|r| CalendarResetView {
                    map: r.map,
                    period: r.period,
                    offset: r.offset,
                })
                .collect(),
            holidays: s
                .holidays
                .into_iter()
                .map(|h| CalendarHolidayRowView {
                    id: h.id,
                    region: h.region,
                    looping: h.looping,
                    priority: h.priority,
                    filter_type: h.filter_type,
                    dates: h.dates,
                    durations: h.durations,
                    flags: h.flags,
                    texture: h.texture,
                })
                .collect(),
        })),
        P::SendEvent(e) => W::SendEvent(Box::new(CalendarEventView {
            send_type: e.send_type,
            creator: e.creator,
            event_id: e.event_id,
            title: e.title,
            description: e.description,
            event_type: e.event_type,
            repeat: e.repeat,
            max_size: e.max_size,
            texture: e.texture,
            flags: e.flags,
            date: e.date,
            lockout_date: e.lockout_date,
            guild_id: e.guild_id,
            invites: e
                .invites
                .into_iter()
                .map(|i| CalendarInviteeView {
                    guid: i.guid,
                    level: i.level,
                    status: i.status,
                    moderator: i.moderator,
                    invite_type: i.invite_type,
                    invite_id: i.invite_id,
                    response_time: i.response_time,
                    notes: i.notes,
                })
                .collect(),
        })),
        P::InitialInvites(list) => W::InitialInvites(list),
        P::Invite(i) => W::Invite(CalendarInviteAddedView {
            guid: i.guid,
            event_id: i.event_id,
            invite_id: i.invite_id,
            level: i.level,
            status: i.status,
            invite_type: i.invite_type,
            response_time: i.response_time,
            clear_pending: i.clear_pending,
        }),
        P::InviteRemoved {
            guid,
            event_id,
            flags,
            clear_pending,
        } => W::InviteRemoved {
            guid,
            event_id,
            flags,
            clear_pending,
        },
        P::Status(s) => W::Status(CalendarStatusView {
            guid: s.guid,
            event_id: s.event_id,
            date: s.date,
            flags: s.flags,
            status: s.status,
            clear_pending: s.clear_pending,
            response_time: s.response_time,
        }),
        P::CommandResult(r) => W::CommandResult(CalendarCommandResultView {
            command: r.command,
            event_name: r.event_name,
            name: r.name,
            result: r.result,
        }),
        P::LockoutAdded { date, lockout: l } => W::LockoutAdded {
            date,
            lockout: lockout(l),
        },
        P::LockoutRemoved { map, lockout: l } => W::LockoutRemoved {
            map,
            lockout: l.map(lockout),
        },
        P::LockoutUpdated {
            date,
            map,
            difficulty,
            old_reset,
            new_reset,
        } => W::LockoutUpdated {
            date,
            map,
            difficulty,
            old_reset,
            new_reset,
        },
        P::InviteAlert(a) => W::InviteAlert(CalendarInviteAlertView {
            event_id: a.event_id,
            title: a.title,
            start: a.start,
            flags: a.flags,
            event_type: a.event_type,
            texture: a.texture,
            invite_id: a.invite_id,
            status: a.status,
            rank: a.rank,
            creator: a.creator,
            inviter: a.inviter,
        }),
        P::InviteRemovedAlert {
            event_id,
            date,
            flags,
            status,
        } => W::InviteRemovedAlert {
            event_id,
            date,
            flags,
            status,
        },
        P::InviteStatusAlert {
            event_id,
            date,
            flags,
            status,
        } => W::InviteStatusAlert {
            event_id,
            date,
            flags,
            status,
        },
        P::EventRemovedAlert {
            clear_pending,
            event_id,
            date,
        } => W::EventRemovedAlert {
            clear_pending,
            event_id,
            date,
        },
        P::EventUpdatedAlert(u) => W::EventUpdatedAlert(Box::new(CalendarEventUpdateView {
            clear_pending: u.clear_pending,
            event_id: u.event_id,
            old_date: u.old_date,
            flags: u.flags,
            date: u.date,
            event_type: u.event_type,
            texture: u.texture,
            title: u.title,
            description: u.description,
            repeat: u.repeat,
            max_size: u.max_size,
            lockout_date: u.lockout_date,
        })),
        P::ModeratorStatusAlert {
            guid,
            event_id,
            status,
            clear_pending,
        } => W::ModeratorStatusAlert {
            guid,
            event_id,
            status,
            clear_pending,
        },
        P::NumPending(n) => W::NumPending(n),
        P::InviteNotes {
            guid,
            event_id,
            notes,
            clear_pending,
        } => W::InviteNotes {
            guid,
            event_id,
            notes,
            clear_pending,
        },
        P::InviteNotesAlert { event_id, notes } => W::InviteNotesAlert { event_id, notes },
        P::ClearPendingAction => W::ClearPendingAction,
    }
}
