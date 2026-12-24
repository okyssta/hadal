//! One palette for every TUI screen. The user rejected green and lime, so the
//! UI is neutral greys plus a single cyan/blue accent. Nothing else.
//!
//! 24-bit values, shipped verbatim:
//!   accent  #5AB6C8  (cyan/blue, splash, prompt bar, selection)
//!   text    #E9E9E9  (high-contrast body and values)
//!   muted   #9A9A9A  (secondary labels, details, disabled)
//!   faint   #5A5A5A  (rules, empty ring)
//!   border  #454545  (panel outline)

use ratatui::style::Color;

pub const ACCENT: Color = Color::Rgb(0x5A, 0xB6, 0xC8);
pub const TEXT: Color = Color::Rgb(0xE9, 0xE9, 0xE9);
pub const MUTED: Color = Color::Rgb(0x9A, 0x9A, 0x9A);
pub const FAINT: Color = Color::Rgb(0x5A, 0x5A, 0x5A);
pub const BORDER: Color = Color::Rgb(0x45, 0x45, 0x45);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_is_greys_plus_one_cyan_accent() {
        assert_eq!(ACCENT, Color::Rgb(0x5A, 0xB6, 0xC8));
        assert_eq!(TEXT, Color::Rgb(0xE9, 0xE9, 0xE9));
        assert_eq!(MUTED, Color::Rgb(0x9A, 0x9A, 0x9A));
        assert_eq!(FAINT, Color::Rgb(0x5A, 0x5A, 0x5A));
        assert_eq!(BORDER, Color::Rgb(0x45, 0x45, 0x45));
        // Greys have equal RGB channels; the one accent is cyan/blue.
        for c in [TEXT, MUTED, FAINT, BORDER] {
            if let Color::Rgb(r, g, b) = c {
                assert_eq!((r, g), (g, b), "not neutral: {c:?}");
            }
        }
        if let Color::Rgb(r, g, b) = ACCENT {
            assert!(b > g && g > r, "accent is not cyan/blue");
        }
    }
}
