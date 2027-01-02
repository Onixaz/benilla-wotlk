//! Every answer that reads the quality palette, over the qualities in range, just past it and at
//! the extremes of a 32-bit word: the link's escape, the item tooltip's name colour and
//! `GetItemQualityColor`. Each colour is written as its bits, one line per quality, so that two
//! builds' answers compare as text. With `PALETTE_HARNESS_OUT` set, the lines also go to that file.

use super::{lines_of, script};
use crate::script::*;

/// The qualities, as the Lua number `GetItemQualityColor` is given; the link and the tooltip take
/// its low 32 bits, as the item record's word holds them.
const QUALITIES: [i64; 19] = [
    -1,
    0,
    1,
    2,
    3,
    4,
    5,
    6,
    7,
    8,
    9,
    i32::MIN as i64,
    i32::MAX as i64,
    1 << 31,
    u32::MAX as i64,
    1 << 32,
    (1 << 32) + 4,
    -(1 << 31) - 1,
    16,
];

#[test]
fn every_quality_palette_reader_over_the_quality_range() {
    let mut out = String::new();
    for (i, &quality) in QUALITIES.iter().enumerate() {
        let word = quality as u32;
        let link = item_hyperlink(1, word, &ItemLinkFields::default(), 0, "x");
        let escape = &link[..link.find("|H").expect("the link's item string")];

        let mut s = script();
        s.set_screen_size(800.0, 600.0);
        let id = 9000 + i as u32;
        s.set_item_template(
            id,
            ItemTemplateView {
                name: format!("Item {i}"),
                quality: word,
                ..Default::default()
            },
        );
        s.run(&format!(
            r#"
            local a = CreateFrame("Button", "Slot"); a:SetPoint("CENTER", 0, 0)
            a:SetWidth(10); a:SetHeight(10)
            local tt = CreateFrame("GameTooltip", "TT")
            tt:SetOwner(a, "ANCHOR_RIGHT")
            SetItemByIdForTest(tt, {id})
        "#
        ))
        .unwrap();
        let lines = lines_of(&mut s);
        assert_eq!(lines[0].0, format!("Item {i}"));
        let tip = lines[0].1.map(|c| format!("{:08x}", c.to_bits())).join(",");
        let read: (f32, f32, f32) = s.eval("return TTTextLeft1:GetTextColor()").unwrap();
        let read = [read.0, read.1, read.2]
            .map(|c| format!("{:08x}", c.to_bits()))
            .join(",");

        let (r, g, b, hex): (f64, f64, f64, String) = s
            .eval(&format!("return GetItemQualityColor({quality})"))
            .unwrap();
        let gic = [r, g, b].map(|c| format!("{:016x}", c.to_bits())).join(",");

        let line = format!(
            "quality {quality} link {escape} tooltip {tip} text {read} GetItemQualityColor {gic} {hex}\n"
        );
        print!("{line}");
        out.push_str(&line);
    }
    if let Ok(path) = std::env::var("PALETTE_HARNESS_OUT") {
        std::fs::write(path, out).unwrap();
    }
}
