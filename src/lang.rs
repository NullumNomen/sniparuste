//! The two interface languages. Both texts stand side by side where they are used.

use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Follows the Windows display language.
    Auto,
    Zh,
    En,
}

impl Language {
    /// Value in the config file and name in the settings, readable to everyone.
    pub const ALL: [(Language, &str, &str); 3] =
        [(Language::Auto, "auto", "自动 / Auto"), (Language::Zh, "zh", "中文"), (Language::En, "en", "English")];
}

static ENGLISH: AtomicBool = AtomicBool::new(false);

/// Whether a Windows language id means any kind of Chinese.
fn is_chinese(id: u16) -> bool {
    id & 0x3FF == 0x04
}

pub fn apply(l: Language) {
    let english = match l {
        Language::Auto => !is_chinese(unsafe { GetUserDefaultUILanguage() }),
        Language::Zh => false,
        Language::En => true,
    };
    ENGLISH.store(english, Ordering::Relaxed);
}

pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

/// The text for the current language. Call it when the text is shown.
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if english() {
        en
    } else {
        zh
    }
}

/// Like `tr`, for two format strings sharing their arguments.
macro_rules! trf {
    ($zh:literal, $en:literal, $($arg:expr),+) => {
        if $crate::lang::english() { format!($en, $($arg),+) } else { format!($zh, $($arg),+) }
    };
}
pub(crate) use trf;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gdi::{measure, Font};
    use crate::toolbar::{Action, Btn, Tool, TOOLS};

    #[test]
    fn auto_rule() {
        // China, Taiwan, Hong Kong, Singapore, Macau.
        assert!([0x0804, 0x0404, 0x0C04, 0x1004, 0x1404].into_iter().all(is_chinese));
        // English, Japanese, Korean, German.
        assert!(![0x0409, 0x0809, 0x0411, 0x0412, 0x0407].into_iter().any(is_chinese));
    }

    /// The only test that switches the language, which all threads share.
    #[test]
    fn switching_and_hint_widths() {
        let mut hints = TOOLS.map(Btn::Tool).to_vec();
        hints.extend([Action::Cancel, Action::Save, Action::Pin, Action::Copy].map(Btn::Act));
        hints.extend([Btn::Undo, Btn::Redo, Btn::Color(0)]);
        hints.extend([false, true].map(Btn::Ellipse));
        hints.extend([false, true].map(Btn::Brush));
        hints.extend([0, 1, 2].map(Btn::Size));
        for (l, arrow) in [(Language::En, "Arrow  2"), (Language::Zh, "箭头  2")] {
            apply(l);
            assert_eq!(Btn::Tool(Tool::Arrow).hint(), arrow);
            assert_eq!(trf!("{} 个", "{} items", 3), if l == Language::En { "3 items" } else { "3 个" });
            for scale in [1.0f32, 1.25, 1.5, 2.0, 3.0] {
                // The sizes used by the overlay.
                let (font, room) = (Font::new((13.0 * scale).round() as i32), (116.0 * scale).round() as i32);
                for b in &hints {
                    assert!(measure(&font, b.hint()).0 <= room, "{} at {scale}", b.hint());
                }
            }
        }
    }
}
