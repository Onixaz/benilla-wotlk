//! The criteria and statistic text (`0x5b0ea0`), the money strings it formats with (the coin
//! texture string `0x7e7e10`, the short coin text `0x7e7ee0`), and the `|Hachievement:` link
//! (`0x61bff0`).

use mlua::Lua;

use super::{flag, AchievementCriteriaRow, AchievementDb, AchievementRow, CriteriaState, WowDate};

/// What the money and per-day arms read off the VM: the string table, `colorblindMode` and the
/// clock.
pub(super) struct TextCtx<'a> {
    pub(super) lua: &'a Lua,
    pub(super) colorblind: bool,
    pub(super) now: u32,
}

impl TextCtx<'_> {
    /// The money text of `amount` into a buffer of `size` bytes (`0x5b0ea0`): the coin symbol
    /// text joined by a space in colorblind mode (`0x7e7ee0`), else the coin texture text at
    /// height 0 (`0x7e7e10`), each template through the engine's string lookup. The amount is
    /// its low 32 bits, read signed.
    fn money(&self, amount: i64, size: usize) -> String {
        let amount = amount as i32;
        let template = |key: &str| crate::script::get_text::global_text(self.lua, key);
        if self.colorblind {
            crate::strings::coin_symbol_text(amount, " ", size, &template)
        } else {
            crate::strings::coin_texture_text(amount, 0, size, &template)
        }
    }

    /// Whole days since a criterion's first update, `(now - timer2) / 86400` (`0x5b0ea0`).
    fn days(&self, c: &CriteriaState) -> u32 {
        self.now.wrapping_sub(c.timer2) / 86400
    }
}

/// The output string build's inputs: the walk over the source's criteria and the one row shown.
pub(super) struct Output<'a> {
    pub(super) sum: u64,
    pub(super) highest: u64,
    pub(super) highest_id: i64,
    pub(super) count: u64,
    pub(super) value: u64,
    pub(super) progress: Option<&'a CriteriaState>,
    pub(super) flags: u32,
    pub(super) criteria_flags: u32,
    pub(super) completed: bool,
    pub(super) achievement: &'a AchievementRow,
    pub(super) criterion: Option<&'a AchievementCriteriaRow>,
    pub(super) required: u32,
}

/// The text's buffer, 3000 bytes at each of the build's three callers (`0x5b586e`, `0x5b5bf8`,
/// `0x5b60c2`).
const TEXT_SIZE: usize = 0xbb8;

/// The required amount's buffer, 128 bytes (`0x5b130c`, `0x5b132c`).
const TOTAL_SIZE: usize = 0x80;

/// The output string build (`0x5b0ea0`): the shown text and the number it shows.
pub(super) fn build_output(ctx: &TextCtx, db: &AchievementDb, o: &Output) -> (String, i64) {
    let dashes = |o: &Output| {
        if o.flags & flag::STATISTIC != 0 {
            "--".to_string()
        } else {
            "0".to_string()
        }
    };
    let mut per_day = 0.0f32;
    let (mut text, result): (String, i64);
    if o.flags & flag::SUM != 0 {
        let mut r = o.sum as i64;
        if let Some(c) = o.progress.filter(|_| o.flags & flag::PER_DAY != 0) {
            let days = ctx.days(c);
            if days != 0 {
                per_day = o.sum as f32 / days as f32;
                r = per_day as i64;
            }
        }
        text = if o.criteria_flags & 0x20 != 0 {
            ctx.money(r, TEXT_SIZE)
        } else if per_day != 0.0 {
            format!("{per_day:.2}")
        } else if r != 0 {
            r.to_string()
        } else {
            dashes(o)
        };
        result = r;
    } else if o.flags & flag::MAX != 0 {
        let r = o.highest as i64;
        let best = u32::try_from(o.highest_id)
            .ok()
            .and_then(|id| db.criterion(id));
        text = match best {
            Some(b) if o.flags & flag::STATISTIC != 0 => format!("{r} ({})", b.description),
            Some(_) => r.to_string(),
            None if r != 0 => r.to_string(),
            None => dashes(o),
        };
        result = r;
    } else if o.flags & flag::COUNT != 0 {
        let r = o.count as i64;
        text = if r != 0 { r.to_string() } else { dashes(o) };
        result = r;
    } else if o.value != 0 {
        let mut r = o.value as i64;
        if let Some(c) = o.criterion {
            if o.flags & flag::STATISTIC == 0 && r >= i64::from(c.quantity) {
                r = i64::from(c.quantity);
            }
        }
        if let Some(p) = o.progress.filter(|_| o.flags & flag::PER_DAY != 0) {
            let days = ctx.days(p);
            if days != 0 {
                per_day = r as f32 / days as f32;
                r = per_day as i64;
            }
        }
        let rec = o.progress.and_then(|p| db.criterion(p.id));
        text = if rec.is_some_and(|c| c.flags & 0x10 != 0) {
            let d = WowDate(r as u32);
            format!(
                "{:02}/{:02}/{}",
                d.month() + 1,
                d.month_day() + 1,
                (d.year() + 2000) as i16
            )
        } else if rec.is_some_and(|c| c.flags & 0x20 != 0) {
            ctx.money(r, TEXT_SIZE)
        } else if o.flags & flag::STATISTIC == 0 {
            r.to_string()
        } else if per_day != 0.0 {
            format!("{per_day:.2}")
        } else if r != 0 {
            r.to_string()
        } else {
            "--".to_string()
        };
        result = r;
    } else if o.completed && o.achievement.minimum_criteria == 0 {
        let r = o.criterion.map_or(0, |c| i64::from(c.quantity));
        text = if r == 0 {
            dashes(o)
        } else if o.criteria_flags & 0x20 != 0 {
            ctx.money(r, TEXT_SIZE)
        } else {
            r.to_string()
        };
        result = r;
    } else {
        text = if o.criteria_flags & 0x21 == 0x21 {
            ctx.money(0, TEXT_SIZE)
        } else {
            dashes(o)
        };
        result = 0;
    }
    if let Some(c) = o.criterion.filter(|_| o.criteria_flags & 1 != 0) {
        let total = if o.required != 0 {
            o.required
        } else {
            c.quantity
        };
        let total = if o.criteria_flags & 0x20 != 0 {
            ctx.money(total.into(), TOTAL_SIZE)
        } else {
            total.to_string()
        };
        // Printed over the text into the same buffer (`0x5b1373`).
        let joined = format!("{text} / {total}");
        text = crate::strings::clip_bytes(&joined, TEXT_SIZE - 1).to_owned();
    }
    (text, result)
}

/// The achievement hyperlink build (`0x61bff0`): the yellow `|Hachievement:` link, `""` for an id
/// the table lacks. `date` fills month, day and year (1-based month and day, years since 2000); the
/// four words are the met-criteria bits.
pub fn achievement_hyperlink(
    db: &AchievementDb,
    id: u32,
    guid: u64,
    completed: bool,
    date: WowDate,
    bits: [u32; 4],
) -> String {
    let Some(a) = db.get(id) else {
        return String::new();
    };
    format!(
        "|cffffff00|Hachievement:{id}:{guid:016X}:{}:{}:{}:{}:{}:{}:{}:{}|h[{}]|h|r",
        u8::from(completed),
        date.month() + 1,
        date.month_day() + 1,
        date.year(),
        bits[0],
        bits[1],
        bits[2],
        bits[3],
        a.title
    )
}
