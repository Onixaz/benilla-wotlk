//! The guild roster's order (`0x5ca490`): sorted, never filtered. With the show-offline word off,
//! offline members sink below online ones, so `GetNumGuildMembers`' online count addresses the
//! leading rows. 12340 sorts its roster in place at three steps only: a parsed roster (`0x5cc954`),
//! a moved show-offline word (`0x5ca89a`) and a sort verb (`0x5ca8b0`).

use std::cmp::Ordering;

use benilla_protocol::messages::GuildRosterMember;

/// A `SortGuildRoster` column, in the reference's key order: `rank` 0, `level` 1, `name` 2, `zone`
/// 3, `class` 4, `group` 5, `online` 6, `note` 7. The chain starts as `key[i] = i`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SortField {
    Rank,
    Level,
    Name,
    Zone,
    Class,
    /// A dead key: its jump-table slot (slot 5) is the loop's continue label, so it orders nothing.
    /// It stays so `"group"` does not parse as `name`.
    Group,
    Online,
    Note,
}

/// [`SortStack`]'s initial chain: the eight keys in order, all ascending.
const SORT_FIELDS: [SortField; 8] = [
    SortField::Rank,
    SortField::Level,
    SortField::Name,
    SortField::Zone,
    SortField::Class,
    SortField::Group,
    SortField::Online,
    SortField::Note,
];

impl SortField {
    /// The column `SortGuildRoster` passes (`0x5cb000`): its index on the chain.
    pub(super) fn from_column(column: u8) -> SortField {
        SORT_FIELDS
            .get(usize::from(column))
            .copied()
            .unwrap_or(SortField::Name)
    }

    /// Order two rows by this column alone; `Equal` is the reference arm's jump to the loop tail.
    fn compare(self, a: &RosterRow, b: &RosterRow) -> Ordering {
        match self {
            // Reversed: the higher rank id sorts first, so the guild master sorts last; every other
            // numeric column is plain a-vs-b.
            SortField::Rank => b.member.rank_id.cmp(&a.member.rank_id),
            SortField::Level => a.member.level.cmp(&b.member.level),
            SortField::Name => icmp(&a.member.name, &b.member.name),
            // By the localized DBC name, not the id; an id the DBC does not resolve ties with
            // another miss and sorts after a hit.
            SortField::Zone => misses_last(&a.zone, &b.zone),
            SortField::Class => misses_last(&a.class, &b.class),
            SortField::Group => Ordering::Equal,
            SortField::Online => match (a.member.is_online(), b.member.is_online()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                // Both offline: the more recently seen first, on the raw days float. Deviation: an
                // exact tie is `Equal` where the reference answers ±1, and a NaN has a place
                // (`total_cmp`), because Rust's sort requires a total order.
                (false, false) => a
                    .member
                    .last_online_days
                    .total_cmp(&b.member.last_online_days),
            },
            SortField::Note => icmp(&a.member.public_note, &b.member.public_note),
        }
    }
}

/// Case-insensitive ASCII order, as the reference's folds `A-Z` and compares bytes.
fn icmp(a: &str, b: &str) -> Ordering {
    a.bytes()
        .map(|c| c.to_ascii_lowercase())
        .cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
}

/// [`icmp`] with an empty value (the zone and class arms' DBC miss) after every name; two misses
/// tie. Deviation: the reference ties a miss with a hit, no total order.
fn misses_last(a: &str, b: &str) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => icmp(a, b),
    }
}

/// The reference's eight-slot `{key, direction}` chain, most recent first: a column click moves its
/// key to the front and the comparator walks the chain, so every column clicked before stays a
/// tie-break, and one returned to keeps the direction it was left at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SortStack([(SortField, bool); 8]);

impl Default for SortStack {
    fn default() -> Self {
        SortStack(SORT_FIELDS.map(|f| (f, false)))
    }
}

impl SortStack {
    /// `SortGuildRoster(field)`: a field already first flips its direction; any other moves to the
    /// front with the direction it was left.
    pub(super) fn select(&mut self, field: SortField) {
        let Some(at) = self.0.iter().position(|(f, _)| *f == field) else {
            return; // unreachable: the chain holds all eight, always
        };
        if at == 0 {
            self.0[0].1 = !self.0[0].1;
            return;
        }
        let moved = self.0[at];
        self.0.copy_within(0..at, 1);
        self.0[0] = moved;
    }

    /// The first column on the chain and whether it is descending.
    #[cfg(test)]
    fn primary(&self) -> (SortField, bool) {
        self.0[0]
    }

    /// Order two rows. With `show_offline` off, offline sinks below online before any key; then the
    /// first deciding key wins, in its own direction, not slot 0's.
    fn compare(&self, a: &RosterRow, b: &RosterRow, show_offline: bool) -> Ordering {
        if !show_offline {
            match (a.member.is_online(), b.member.is_online()) {
                (true, false) => return Ordering::Less,
                (false, true) => return Ordering::Greater,
                _ => {}
            }
        }
        for (field, descending) in self.0 {
            let ord = field.compare(a, b);
            if ord != Ordering::Equal {
                return if descending { ord.reverse() } else { ord };
            }
        }
        Ordering::Equal
    }

    /// Sort the roster in place, unstable like the reference's MSVC CRT `qsort`; each member's zone
    /// and class name resolved once for the comparator's DBC reads.
    pub(super) fn order(
        &self,
        members: &mut Vec<GuildRosterMember>,
        show_offline: bool,
        zone_of: impl Fn(u32) -> String,
        class_of: impl Fn(u8) -> String,
    ) {
        let mut rows: Vec<RosterRow> = members
            .drain(..)
            .map(|member| RosterRow {
                zone: zone_of(member.zone),
                class: class_of(member.class),
                member,
            })
            .collect();
        rows.sort_unstable_by(|a, b| self.compare(a, b, show_offline));
        members.extend(rows.into_iter().map(|r| r.member));
    }
}

/// One roster member with the zone and class names the comparator reads, `""` without a DBC row.
#[derive(Clone, Debug, Default)]
pub(super) struct RosterRow {
    member: GuildRosterMember,
    zone: String,
    class: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, online: bool, level: u8, rank_id: u32) -> RosterRow {
        RosterRow {
            member: GuildRosterMember {
                name: name.to_string(),
                rank_id,
                level,
                presence: u8::from(online),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn a_repeat_column_reverses_and_a_returned_one_keeps_its_direction() {
        let mut sort = SortStack::default();
        sort.select(SortField::Name);
        assert_eq!(sort.primary(), (SortField::Name, false), "first click");
        sort.select(SortField::Name);
        assert_eq!(sort.primary(), (SortField::Name, true), "reversed");

        sort.select(SortField::Level);
        assert_eq!(
            sort.primary(),
            (SortField::Level, false),
            "a column not clicked before starts ascending"
        );

        sort.select(SortField::Name);
        assert_eq!(
            sort.primary(),
            (SortField::Name, true),
            "and one returned to keeps the direction it was left at — NOT a reset to ascending"
        );
    }

    #[test]
    fn the_previous_column_breaks_the_new_ones_ties() {
        let mut sort = SortStack::default();
        sort.select(SortField::Name);
        sort.select(SortField::Level); // level first, name behind it
        let a = row("Alice", true, 10, 0);
        let b = row("Bob", true, 10, 0);
        assert_eq!(
            sort.compare(&a, &b, true),
            Ordering::Less,
            "same level → by name"
        );
        assert_eq!(
            sort.compare(&row("Zed", true, 5, 0), &a, true),
            Ordering::Less,
            "different level → by level, and the name is never consulted"
        );
    }

    #[test]
    fn the_columns_are_the_references_eight() {
        for (column, field) in [
            (0, SortField::Rank),
            (1, SortField::Level),
            (2, SortField::Name),
            (3, SortField::Zone),
            (4, SortField::Class),
            (5, SortField::Group),
            (6, SortField::Online),
            (7, SortField::Note),
        ] {
            assert_eq!(SortField::from_column(column), field, "{column}");
        }
    }

    #[test]
    fn the_group_key_is_dead() {
        let mut sort = SortStack::default();
        sort.select(SortField::Level);
        sort.select(SortField::Group);
        assert_eq!(sort.primary(), (SortField::Group, false));
        assert_eq!(
            sort.compare(&row("A", true, 5, 0), &row("B", true, 9, 0), true),
            Ordering::Less,
            "level, the key it was promoted over, still decides"
        );
    }

    #[test]
    fn rank_sorts_the_guild_master_last() {
        let mut sort = SortStack::default();
        sort.select(SortField::Rank);
        sort.select(SortField::Rank); // back to ascending: rank starts at slot 0
        let master = row("Tigole", true, 60, 0);
        let initiate = row("Kaplan", true, 60, 4);
        assert_eq!(sort.compare(&initiate, &master, true), Ordering::Less);
    }

    #[test]
    fn show_offline_sinks_rather_than_filters() {
        let mut sort = SortStack::default();
        sort.select(SortField::Name);
        let mut rows: Vec<GuildRosterMember> = [
            row("Alice", false, 60, 0),
            row("Bob", true, 60, 0),
            row("Carol", false, 60, 0),
            row("Dave", true, 60, 0),
        ]
        .into_iter()
        .map(|r| r.member)
        .collect();
        let none = |_| String::new();

        sort.order(&mut rows, false, none, |_| String::new());
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Bob", "Dave", "Alice", "Carol"], "online prefix");
        assert_eq!(rows.len(), 4, "nothing is removed, ever");

        sort.order(&mut rows, true, none, |_| String::new());
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Alice", "Bob", "Carol", "Dave"], "interleaved");
    }

    #[test]
    fn the_online_tiebreak_and_the_dbc_miss_order() {
        let mut sort = SortStack::default();
        sort.select(SortField::Online);
        let mut recent = row("Recent", false, 60, 0);
        recent.member.last_online_days = 0.5;
        let mut ancient = row("Ancient", false, 60, 0);
        ancient.member.last_online_days = 90.0;
        assert_eq!(sort.compare(&recent, &ancient, true), Ordering::Less);

        assert_eq!(misses_last("", "Ironforge"), Ordering::Greater);
        assert_eq!(misses_last("Ironforge", ""), Ordering::Less);
        assert_eq!(misses_last("", ""), Ordering::Equal);
        assert_eq!(misses_last("Elwynn", "Ironforge"), Ordering::Less);
        assert_eq!(icmp("alice", "Alice"), Ordering::Equal, "case-insensitive");
    }

    /// Mixed rows: resolved and empty zone and class, offline with a NaN and a repeat days value.
    fn mixed() -> Vec<RosterRow> {
        let zones = ["", "Elwynn", "Ironforge", "elwynn"];
        let classes = ["Mage", "", "Warrior"];
        let days = [0.5, f32::NAN, 90.0, 0.5];
        let mut rows = Vec::new();
        for i in 0..24usize {
            let mut r = row(&format!("P{i}"), i % 3 == 0, 60, 0);
            r.zone = zones[i % 4].to_string();
            r.class = classes[(i / 2) % 3].to_string();
            r.member.last_online_days = days[(i / 3) % 4];
            rows.push(r);
        }
        rows
    }

    #[test]
    fn every_key_is_a_total_order_over_mixed_rows() {
        let rows = mixed();
        for field in [SortField::Zone, SortField::Class, SortField::Online] {
            let le = |a: &RosterRow, b: &RosterRow| field.compare(a, b) != Ordering::Greater;
            for a in &rows {
                for b in &rows {
                    assert_eq!(
                        field.compare(a, b),
                        field.compare(b, a).reverse(),
                        "{field:?} antisymmetric"
                    );
                    for c in &rows {
                        if le(a, b) && le(b, c) {
                            assert!(le(a, c), "{field:?} transitive");
                        }
                        if field.compare(a, b) == Ordering::Equal
                            && field.compare(b, c) == Ordering::Equal
                        {
                            assert_eq!(
                                field.compare(a, c),
                                Ordering::Equal,
                                "{field:?} equivalence"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn sorting_a_mixed_roster_puts_misses_after_hits() {
        for (field, get) in [
            (
                SortField::Zone,
                (|r: &RosterRow| r.zone.clone()) as fn(&RosterRow) -> String,
            ),
            (SortField::Class, |r: &RosterRow| r.class.clone()),
        ] {
            let mut sort = SortStack::default();
            sort.select(field);
            let mut rows = mixed();
            rows.sort_unstable_by(|a, b| sort.compare(a, b, true));
            let first_miss = rows.iter().position(|r| get(r).is_empty()).unwrap();
            assert!(
                rows[first_miss..].iter().all(|r| get(r).is_empty()),
                "{field:?}"
            );
            assert!(first_miss > 0 && rows.len() > 20);
        }
        let mut sort = SortStack::default();
        sort.select(SortField::Online);
        let mut rows = mixed();
        rows.sort_unstable_by(|a, b| sort.compare(a, b, true));
    }
}
