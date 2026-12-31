//! The name line's quality colour: the palette with no bound, heirloom gold included.

use super::{lines_of, script};
use crate::script::*;

/// The reference's name line reads the quality palette (`0xad2d84`) with no bound
/// (`0x627b04`-`0x627b0a`), unlike the link builder and `GetItemQualityColor`, which read Common
/// past 7: an heirloom (7) is gold `e6cc80`, and 8 to 16 wear the colours stored after the palette.
/// Each channel is its byte over 255.
#[test]
fn the_name_line_reads_the_quality_palette_unbounded() {
    const EXPECTED: [u32; 18] = [
        0xff9d9d9d, 0xffffffff, 0xff1eff00, 0xff0070dd, 0xffa335ee, 0xffff8000, 0xffe6cc80,
        0xffe6cc80, // 7 Heirloom: gold, not white
        0xff66bbff, 0xff00ccff, 0xff00ccff, 0xffff9966, 0xffdddd88, 0xff6699ff, 0xff88dddd,
        0xff666666, 0xff999999, 0xffffffff, // 17: past the colours, drawn Common white
    ];
    for (quality, &argb) in EXPECTED.iter().enumerate() {
        let mut s = script();
        s.set_screen_size(800.0, 600.0);
        let id = 9000 + quality as u32;
        s.set_item_template(
            id,
            ItemTemplateView {
                name: format!("Item {quality}"),
                quality: quality as u32,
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
        let [a, r, g, b] = argb.to_be_bytes().map(|c| f32::from(c) / 255.0);
        let lines = lines_of(&mut s);
        assert_eq!(lines[0].0, format!("Item {quality}"));
        assert_eq!(lines[0].1, [r, g, b, a], "quality {quality}'s name colour");
        let read: (f32, f32, f32) = s.eval("return TTTextLeft1:GetTextColor()").unwrap();
        assert_eq!(
            read,
            (r, g, b),
            "quality {quality}: GetTextColor reads the bytes over 255"
        );
    }
}
