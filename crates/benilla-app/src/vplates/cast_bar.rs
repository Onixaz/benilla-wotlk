//! The target's cast as the plate feed reads it (`0x720e50`): the widget layer keeps each plate's
//! cast bar run on the plate itself and steps it every frame; the app only names the cast.

use benilla_formats::SpellDisplay;
use benilla_ui::script::{PlateCastSource, PlateCastSpell};

/// What the plate feed (`0x720e50`) reads off a unit: its channel, else its cast.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CastSource {
    pub(crate) spell_id: u32,
    pub(crate) channel: bool,
    /// On the `GetTime` clock, in milliseconds.
    pub(crate) start_ms: f64,
    pub(crate) end_ms: f64,
    /// The unit's not-interruptible test (`0x71ab20`): the shield art in place of the border.
    pub(crate) not_interruptible: bool,
}

impl CastSource {
    /// The cast as the widget layer's setter takes it (`0x98f040`), with the spell's row: no row
    /// or a trade skill (`Attributes & 0x20`, `0x98f0c6`) hides the bar.
    pub(crate) fn for_plate<'a>(
        self,
        spell: impl FnOnce(u32) -> Option<&'a SpellDisplay>,
    ) -> PlateCastSource {
        PlateCastSource {
            spell_id: self.spell_id,
            channel: self.channel,
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            not_interruptible: self.not_interruptible,
            spell: spell(self.spell_id)
                .filter(|d| d.attributes & 0x20 == 0)
                .map(|d| PlateCastSpell {
                    icon: d.icon.clone(),
                }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cast() -> CastSource {
        CastSource {
            spell_id: 133,
            channel: false,
            start_ms: 0.0,
            end_ms: 2_000.0,
            not_interruptible: false,
        }
    }

    /// A trade skill or a spell with no row reaches the setter with no spell, which hides the bar
    /// (`0x98f0c0`, `0x98f0cd`); any other spell carries its icon.
    #[test]
    fn the_setters_spell_gate() {
        let trade = SpellDisplay {
            attributes: 0x20,
            ..Default::default()
        };
        assert_eq!(cast().for_plate(|_| Some(&trade)).spell, None);
        assert_eq!(cast().for_plate(|_| None).spell, None);
        let bolt = SpellDisplay {
            icon: Some(r"Interface\Icons\Spell_Fire_FlameBolt".into()),
            ..Default::default()
        };
        assert_eq!(
            cast().for_plate(|_| Some(&bolt)).spell,
            Some(PlateCastSpell {
                icon: Some(r"Interface\Icons\Spell_Fire_FlameBolt".into())
            })
        );
    }
}
