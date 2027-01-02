//! The reference's UI colours, as it stores them: 32-bit words, alpha in the top byte
//! (`0xAARRGGBB`), in one run of memory from `0xad2d2c`. The tooltip builders push these words by
//! address, and a line colour reads each byte over 255. Every tooltip and the item-quality readers
//! take their colours from here.

/// A stored colour word as a line colour: each byte over 255, in r, g, b, a order.
pub(super) const fn line_colour(argb: u32) -> [f32; 4] {
    let [a, r, g, b] = argb.to_be_bytes();
    [
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        a as f32 / 255.0,
    ]
}

/// The tooltip colours, `0xad2d2c` to `0xad2d54`, one word each, in their order in memory.
const TOOLTIP_PALETTE: [u32; 11] = [
    0xffffd200, // 0xad2d2c gold: the description and the default line colour
    0xffffffff, // 0xad2d30 white
    0xffff2020, // 0xad2d34 red: an unmet requirement
    0xff808080, // 0xad2d38 gray
    0xff88aaff, // 0xad2d3c light blue
    0xff00ff00, // 0xad2d40 green
    0xffffff00, // 0xad2d44 yellow
    0xffff0000, // 0xad2d48 pure red
    0xff002e5a, // 0xad2d4c dark blue
    0xffffff97, // 0xad2d50 cream: an equipped set member
    0xff808080, // 0xad2d54 gray, the first of the skill colours
];

/// Gold `0xffffd200` (`0xad2d2c`).
pub(super) const GOLD: [f32; 4] = line_colour(TOOLTIP_PALETTE[0]);
/// White `0xffffffff` (`0xad2d30`).
pub(super) const WHITE: [f32; 4] = line_colour(TOOLTIP_PALETTE[1]);
/// The unmet-requirement red `0xffff2020` (`0xad2d34`).
pub(super) const RED: [f32; 4] = line_colour(TOOLTIP_PALETTE[2]);
/// Gray `0xff808080` (`0xad2d38`).
pub(super) const GRAY: [f32; 4] = line_colour(TOOLTIP_PALETTE[3]);
/// Green `0xff00ff00` (`0xad2d40`).
pub(super) const GREEN: [f32; 4] = line_colour(TOOLTIP_PALETTE[5]);
/// The pure red `0xffff0000` (`0xad2d48`).
pub(super) const PURE_RED: [f32; 4] = line_colour(TOOLTIP_PALETTE[7]);
/// An equipped set member's cream `0xffffff97` (`0xad2d50`).
pub(super) const CREAM: [f32; 4] = line_colour(TOOLTIP_PALETTE[9]);
/// The second gray `0xff808080` (`0xad2d54`), which opens the skill colours.
pub(super) const GRAY_2: [f32; 4] = line_colour(TOOLTIP_PALETTE[10]);

/// The skill colours, `0xad2d54` to `0xad2d64`: gray, green, yellow, orange, red.
pub(super) const SKILL_COLOURS: [[f32; 4]; 5] = [
    GRAY_2,
    line_colour(0xff40c040),
    line_colour(0xffffff00),
    line_colour(0xffff8040),
    line_colour(0xffff2020),
];

/// The item-quality palette (`0xad2d84`, eight entries) as bytes, with each entry's escape
/// string (`0xad2a84`, the link builder's own table, holding the same colours).
pub(super) const QUALITY_COLORS: [(u8, u8, u8, &str); 8] = [
    (0x9d, 0x9d, 0x9d, "|cff9d9d9d"), // 0 Poor
    (0xff, 0xff, 0xff, "|cffffffff"), // 1 Common
    (0x1e, 0xff, 0x00, "|cff1eff00"), // 2 Uncommon
    (0x00, 0x70, 0xdd, "|cff0070dd"), // 3 Rare
    (0xa3, 0x35, 0xee, "|cffa335ee"), // 4 Epic
    (0xff, 0x80, 0x00, "|cffff8000"), // 5 Legendary
    (0xe6, 0xcc, 0x80, "|cffe6cc80"), // 6 Artifact
    (0xe6, 0xcc, 0x80, "|cffe6cc80"), // 7 Heirloom
];

/// The quality's palette entry as the bounded readers take it: `GetItemQualityColor`'s accessor
/// (`0x61a510`) and the link builder (`0x61e2d1`) compare the quality unsigned with 8 (`cmp eax,8;
/// jb`), and a quality of 8 or more reads Common.
pub(super) fn quality_entry(quality: u32) -> &'static (u8, u8, u8, &'static str) {
    QUALITY_COLORS
        .get(quality as usize)
        .unwrap_or(&QUALITY_COLORS[1])
}

/// The words stored after the quality palette, `0xad2da4` to `0xad2dc4`: the last one is the last
/// colour before plain numbers. The item tooltip's name line reads the palette with no bound, so a
/// quality of 8 to 16 wears these; some are also pushed by address on their own.
pub(super) const PAST_THE_QUALITY_PALETTE: [u32; 9] = [
    0xff66bbff, 0xff00ccff, 0xff00ccff, 0xffff9966, 0xffdddd88, 0xff6699ff, 0xff88dddd, 0xff666666,
    0xff999999,
];

/// The glyph type's blue `0xff66bbff` (`0xad2da4`).
pub(super) const GLYPH_BLUE: [f32; 4] = line_colour(PAST_THE_QUALITY_PALETTE[0]);
/// The refund and bind-trade countdowns' light blue `0xff00ccff` (`0xad2da8`, `0xad2dac`).
pub(super) const REFUND_BLUE: [f32; 4] = line_colour(PAST_THE_QUALITY_PALETTE[1]);

#[cfg(test)]
mod tests {
    use super::*;

    const fn same(a: [f32; 4], b: [f32; 4]) -> bool {
        a[0].to_bits() == b[0].to_bits()
            && a[1].to_bits() == b[1].to_bits()
            && a[2].to_bits() == b[2].to_bits()
            && a[3].to_bits() == b[3].to_bits()
    }

    // Each colour the tooltip files defined for themselves before they shared these, written as
    // they wrote it, against the shared one that took its place, bit for bit.
    const WHITE_WAS: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
    const GOLD_WAS: [f32; 4] = [1.0, 210.0 / 255.0, 0.0, 1.0];
    const RED_WAS: [f32; 4] = [1.0, 32.0 / 255.0, 32.0 / 255.0, 1.0];
    const GRAY_WAS: [f32; 4] = [128.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0, 1.0];
    const GREEN_WAS: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
    const PURE_RED_WAS: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
    const WAS: &[([f32; 4], [f32; 4])] = &[
        // tooltip/mod.rs: the default line gold.
        (GOLD, GOLD_WAS),
        // tooltip_unit.rs: white, red, the unknown opener's pure red, the skill ramp, gold.
        (WHITE, WHITE_WAS),
        (RED, RED_WAS),
        (PURE_RED, PURE_RED_WAS),
        (SKILL_COLOURS[0], GRAY_WAS),
        (
            SKILL_COLOURS[1],
            [64.0 / 255.0, 192.0 / 255.0, 64.0 / 255.0, 1.0],
        ),
        (SKILL_COLOURS[2], [1.0, 1.0, 0.0, 1.0]),
        (SKILL_COLOURS[3], [1.0, 128.0 / 255.0, 64.0 / 255.0, 1.0]),
        (SKILL_COLOURS[4], RED_WAS),
        (GOLD, GOLD_WAS),
        // tooltip_spell.rs: white, gray, gold, green, red.
        (WHITE, WHITE_WAS),
        (GRAY, GRAY_WAS),
        (GOLD, GOLD_WAS),
        (GREEN, GREEN_WAS),
        (RED, RED_WAS),
        // tooltip_quest.rs: white, gold, green.
        (WHITE, WHITE_WAS),
        (GOLD, GOLD_WAS),
        (GREEN, GREEN_WAS),
        // achievement/tooltip.rs: white, gold, green, a met and an unmet criterion.
        (WHITE, WHITE_WAS),
        (GOLD, GOLD_WAS),
        (GREEN, GREEN_WAS),
        (
            SKILL_COLOURS[1],
            [64.0 / 255.0, 192.0 / 255.0, 64.0 / 255.0, 1.0],
        ),
        (SKILL_COLOURS[0], GRAY_WAS),
        // glyph.rs: white, the second gray, the locked socket's pure red, the glyph type's blue,
        // gold.
        (WHITE, WHITE_WAS),
        (GRAY_2, GRAY_WAS),
        (PURE_RED, PURE_RED_WAS),
        (GLYPH_BLUE, [102.0 / 255.0, 187.0 / 255.0, 1.0, 1.0]),
        (GOLD, GOLD_WAS),
        // equipment_manager.rs: gold (the default line gold), white, red, gray.
        (GOLD, GOLD_WAS),
        (WHITE, WHITE_WAS),
        (RED, RED_WAS),
        (GRAY, GRAY_WAS),
        // totem.rs: white, gold.
        (WHITE, WHITE_WAS),
        (GOLD, GOLD_WAS),
        // tooltip_item/names.rs: white, green, red, the enchant pure red, gold, gray, the
        // countdowns' blue, cream.
        (WHITE, WHITE_WAS),
        (GREEN, GREEN_WAS),
        (RED, RED_WAS),
        (PURE_RED, PURE_RED_WAS),
        (GOLD, GOLD_WAS),
        (GRAY, GRAY_WAS),
        (REFUND_BLUE, [0.0, 204.0 / 255.0, 1.0, 1.0]),
        (CREAM, [1.0, 1.0, 151.0 / 255.0, 1.0]),
    ];
    const _: () = {
        let mut i = 0;
        while i < WAS.len() {
            assert!(same(WAS[i].0, WAS[i].1));
            i += 1;
        }
    };

    /// The bytes over 255 are the ones `f32::from(byte) / 255.0` gives, the way the name line
    /// computed its colour before it read the shared conversion.
    #[test]
    fn a_word_reads_each_byte_over_255() {
        for argb in TOOLTIP_PALETTE
            .into_iter()
            .chain(PAST_THE_QUALITY_PALETTE)
            .chain([0, u32::MAX, 0x01020304, 0x80ff7f00])
        {
            let [a, r, g, b] = argb.to_be_bytes().map(|c| f32::from(c) / 255.0);
            let want = [r, g, b, a];
            assert!(same(line_colour(argb), want), "{argb:08x}");
        }
    }

    /// Each escape string spells its entry's bytes.
    #[test]
    fn each_quality_escape_spells_its_bytes() {
        for &(r, g, b, hex) in &QUALITY_COLORS {
            assert_eq!(hex, format!("|cff{r:02x}{g:02x}{b:02x}"));
        }
    }
}
