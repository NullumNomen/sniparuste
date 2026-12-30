use crate::kv;
use crate::lang::{tr, trf, Language};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dim {
    Always,
    Never,
}

/// Held while dragging to pin an area directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Super {
    Off,
    Win,
    Alt,
    Ctrl,
}

impl Super {
    pub const ALL: [(Super, &str); 4] =
        [(Super::Off, "off"), (Super::Win, "win"), (Super::Alt, "alt"), (Super::Ctrl, "ctrl")];

    /// The name to show.
    pub fn name(self) -> &'static str {
        match self {
            Super::Off => tr("关闭", "Off"),
            Super::Win => "Win",
            Super::Alt => "Alt",
            Super::Ctrl => "Ctrl",
        }
    }

    /// The RegisterHotKey modifier bit.
    pub fn bit(self) -> u32 {
        match self {
            Super::Off => 0,
            Super::Alt => 1,
            Super::Ctrl => 2,
            Super::Win => 8,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Empty hotkeys are not used.
    pub snip_hotkey: String,
    /// Snips and pins without asking what to do.
    pub snip_pin_hotkey: String,
    pub pin_hotkey: String,
    pub super_key: Super,
    pub snap: bool,
    pub dim: Dim,
    pub save_dir: String,
    pub pin_border: bool,
    pub pin_shadow: bool,
    pub restore_pins: bool,
    /// Ask for administrator rights on every start.
    pub admin: bool,
    /// Folder names of the plugins that are turned off.
    pub plugins_off: Vec<String>,
    pub language: Language,
}

const SNIP_PIN: &str = "Ctrl+Alt+S";

impl Default for Config {
    fn default() -> Self {
        Config {
            snip_hotkey: "Ctrl+Alt+A".into(),
            snip_pin_hotkey: SNIP_PIN.into(),
            pin_hotkey: "Ctrl+Alt+V".into(),
            super_key: Super::Win,
            snap: true,
            dim: Dim::Always,
            save_dir: String::new(),
            pin_border: true,
            pin_shadow: true,
            restore_pins: true,
            admin: false,
            plugins_off: Vec::new(),
            language: Language::Auto,
        }
    }
}

/// Missing values keep their defaults and unknown ones are ignored.
fn parse(text: &str) -> Result<Config, kv::Error> {
    let mut c = Config::default();
    if let Some(s) = kv::parse(text)?.first() {
        s.string("snip_hotkey", &mut c.snip_hotkey)?;
        s.string("pin_hotkey", &mut c.pin_hotkey)?;
        // Files from before 0.4 do not have this one. Its default must not
        // take a key the user has given to something else.
        c.snip_pin_hotkey.clear();
        s.string("snip_pin_hotkey", &mut c.snip_pin_hotkey)?;
        if !s.has("snip_pin_hotkey") {
            c.snip_pin_hotkey = SNIP_PIN.into();
            if c.clash().is_some() {
                c.snip_pin_hotkey.clear();
            }
        }
        s.choice("super_key", &Super::ALL, &mut c.super_key)?;
        s.plain("snap", &mut c.snap)?;
        // "auto" comes from early versions.
        s.choice("dim", &[(Dim::Always, "always"), (Dim::Never, "never"), (Dim::Always, "auto")], &mut c.dim)?;
        s.string("save_dir", &mut c.save_dir)?;
        s.plain("pin_border", &mut c.pin_border)?;
        s.plain("pin_shadow", &mut c.pin_shadow)?;
        s.plain("restore_pins", &mut c.restore_pins)?;
        s.plain("admin", &mut c.admin)?;
        let mut off = String::new();
        s.string("plugins_off", &mut off)?;
        c.plugins_off = off.split('|').filter(|p| !p.is_empty()).map(String::from).collect();
        s.choice("language", &Language::ALL.map(|l| (l.0, l.1)), &mut c.language)?;
    }
    Ok(c)
}

/// The config file, with comments, for the given values.
fn render(c: &Config) -> String {
    let q = kv::quoted;
    let dim = if c.dim == Dim::Always { "always" } else { "never" };
    let super_key = Super::ALL.iter().find(|k| k.0 == c.super_key).map_or("off", |k| k.1);
    let language = Language::ALL.iter().find(|l| l.0 == c.language).map_or("auto", |l| l.1);
    format!(
        r#"# 由 Sniparuste 的“设置”窗口生成，请在那里修改。

# 截图热键
snip_hotkey = {}

# 截图并直接贴图的热键，留空表示不用
snip_pin_hotkey = {}

# 把剪贴板里的图片或文字贴到屏幕上，再按依次恢复关闭的贴图
pin_hotkey = {}

# 按住这个键拖动鼠标，直接截图并贴图：off / win / alt / ctrl
super_key = "{super_key}"

# 截图时是否自动识别窗口和边框
snap = {}

# 截图时是否让选区外变暗：
#   always = 变暗
#   never  = 不变暗，只画边框
dim = "{dim}"

# 保存目录，留空表示 图片\Sniparuste
save_dir = {}

# 贴图是否带 1 像素边框
pin_border = {}

# 贴图四周是否带发光阴影
pin_shadow = {}

# 启动时恢复上次的贴图（贴图会以 PNG 保存在本机，不加密）
restore_pins = {}

# 以管理员身份运行
admin = {}

# 已关闭的插件（文件夹名，用 | 分隔）
plugins_off = {}

# 界面语言：auto（跟随 Windows）/ zh / en
language = "{language}"
"#,
        q(&c.snip_hotkey),
        q(&c.snip_pin_hotkey),
        q(&c.pin_hotkey),
        c.snap,
        q(&c.save_dir),
        c.pin_border,
        c.pin_shadow,
        c.restore_pins,
        c.admin,
        q(&c.plugins_off.join("|")) // not allowed in file names
    )
}

fn env_dir(var: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

fn path() -> PathBuf {
    env_dir("APPDATA").join("Sniparuste").join("config.toml")
}

pub fn log_path() -> PathBuf {
    env_dir("LOCALAPPDATA").join("Sniparuste").join("sniparuste.log")
}

impl Config {
    /// Loads the config, writing a commented default on first run. A broken
    /// file yields the defaults together with the message to show.
    pub fn load() -> (Config, Option<String>) {
        let p = path();
        match std::fs::read_to_string(&p) {
            Ok(s) => match parse(&s) {
                Ok(c) => (c, None),
                Err(e) => (Config::default(), Some(trf!(
                    "配置文件有误，已使用默认值：\n{}",
                    "The settings file has an error, so the defaults are used:\n{}",
                    e
                ))),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let c = Config::default();
                let _ = c.store();
                (c, None)
            }
            Err(e) => (Config::default(), Some(trf!(
                "无法读取配置文件，已使用默认值：\n{}",
                "Could not read the settings file, so the defaults are used:\n{}",
                e
            ))),
        }
    }

    /// Writes the file through a temporary one, so it is never left half done.
    pub fn store(&self) -> std::io::Result<()> {
        let p = path();
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, render(self))?;
        std::fs::rename(&tmp, &p)
    }

    /// The global hotkeys with what they do.
    pub fn hotkeys(&self) -> [(&'static str, &str); 3] {
        [
            (tr("截图", "Snip"), &self.snip_hotkey),
            (tr("截图并贴图", "Snip and pin"), &self.snip_pin_hotkey),
            (tr("贴图", "Pin"), &self.pin_hotkey),
        ]
    }

    /// Two hotkeys that use the same keys, as places in `hotkeys`.
    pub fn clash(&self) -> Option<(usize, usize)> {
        let keys = self.hotkeys().map(|k| parse_hotkey(k.1));
        [(0, 1), (0, 2), (1, 2)].into_iter().find(|&(a, b)| keys[a].is_some() && keys[a] == keys[b])
    }

    pub fn clash_text(&self) -> Option<String> {
        let ((a, b), k) = (self.clash()?, self.hotkeys());
        Some(trf!(
            "“{}”和“{}”的热键都是 {}，请改掉其中一个。",
            "\"{}\" and \"{}\" both use {}. Please change one of them.",
            k[a].0,
            k[b].0,
            k[a].1
        ))
    }

    pub fn save_dir(&self) -> PathBuf {
        if self.save_dir.trim().is_empty() {
            env_dir("USERPROFILE").join("Pictures").join("Sniparuste")
        } else {
            PathBuf::from(&self.save_dir)
        }
    }
}

/// Keys with names of their own, besides letters, digits and F1 to F24.
const NAMED: [(u32, &str); 29] = [
    (0x2C, "PrtSc"),
    (0x20, "Space"),
    (0x21, "PgUp"),
    (0x22, "PgDn"),
    (0x23, "End"),
    (0x24, "Home"),
    (0x25, "Left"),
    (0x26, "Up"),
    (0x27, "Right"),
    (0x28, "Down"),
    (0x2D, "Insert"),
    (0x2E, "Delete"),
    (0x13, "Pause"),
    (0x91, "ScrollLock"),
    (0x60, "Num0"),
    (0x61, "Num1"),
    (0x62, "Num2"),
    (0x63, "Num3"),
    (0x64, "Num4"),
    (0x65, "Num5"),
    (0x66, "Num6"),
    (0x67, "Num7"),
    (0x68, "Num8"),
    (0x69, "Num9"),
    (0x6A, "NumMultiply"),
    (0x6B, "NumAdd"),
    (0x6D, "NumSubtract"),
    (0x6E, "NumDecimal"),
    (0x6F, "NumDivide"),
];

/// Whether a key may be a global hotkey without Ctrl, Alt or Win. Keys needed
/// for typing and basic editing may not.
pub fn works_alone(key: u32) -> bool {
    matches!(key, 0x70..=0x87 | 0x2C | 0x21..=0x24 | 0x2D | 0x13 | 0x91)
}

/// Parses e.g. "Ctrl+Alt+A" into RegisterHotKey modifiers and a virtual key.
pub fn parse_hotkey(s: &str) -> Option<(u32, u32)> {
    let (mut mods, mut key) = (0u32, None);
    for part in s.split('+') {
        let p = part.trim().to_ascii_uppercase();
        match p.as_str() {
            "ALT" => mods |= 1,
            "CTRL" | "CONTROL" => mods |= 2,
            "SHIFT" => mods |= 4,
            "WIN" => mods |= 8,
            _ if key.is_some() => return None,
            "PRINTSCREEN" => key = Some(0x2C),
            _ => {
                let b = p.as_bytes();
                if let Some(k) = NAMED.iter().find(|k| k.1.eq_ignore_ascii_case(&p)) {
                    key = Some(k.0);
                } else if b.len() == 1 && b[0].is_ascii_alphanumeric() {
                    key = Some(b[0] as u32);
                } else {
                    let n: u32 = p.strip_prefix('F')?.parse().ok()?;
                    if !(1..=24).contains(&n) {
                        return None;
                    }
                    key = Some(0x6F + n);
                }
            }
        }
    }
    key.map(|k| (mods, k))
}

/// The inverse of `parse_hotkey`; None for keys that cannot be hotkeys here.
pub fn hotkey_name(mods: u32, key: u32) -> Option<String> {
    let k = match key {
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(key)?.to_string(),
        0x70..=0x87 => format!("F{}", key - 0x6F),
        _ => NAMED.iter().find(|k| k.0 == key)?.1.into(),
    };
    let names = [(2, "Ctrl+"), (1, "Alt+"), (4, "Shift+"), (8, "Win+")];
    Some(names.iter().filter(|n| mods & n.0 != 0).map(|n| n.1).collect::<String>() + &k)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkeys() {
        assert_eq!(parse_hotkey("Ctrl+Alt+A"), Some((3, 0x41)));
        assert_eq!(parse_hotkey("F1"), Some((0, 0x70)));
        assert_eq!(parse_hotkey("shift + f12"), Some((4, 0x7B)));
        assert_eq!(parse_hotkey("PrtSc"), Some((0, 0x2C)));
        assert_eq!(parse_hotkey("PgUp"), Some((0, 0x21)));
        assert_eq!(parse_hotkey("ctrl+pgdn"), Some((2, 0x22)));
        assert!(works_alone(0x21) && works_alone(0x22));
        // Letters, arrows, Delete, Space and the number pad.
        assert!([0x41, 0x26, 0x2E, 0x20, 0x61].iter().all(|k| !works_alone(*k)));
        for bad in ["", "Ctrl", "A+B", "F25", "F0", "Ctrl+??", "截图"] {
            assert_eq!(parse_hotkey(bad), None, "{bad}");
        }
    }

    #[test]
    fn hotkey_names_round_trip() {
        for mods in 0..16 {
            for key in 0..256 {
                if let Some(s) = hotkey_name(mods, key) {
                    assert_eq!(parse_hotkey(&s), Some((mods, key)), "{s}");
                }
            }
        }
        assert_eq!(hotkey_name(3, 0x41).unwrap(), "Ctrl+Alt+A");
    }

    #[test]
    fn rendered_file_reads_back() {
        let odd = Config {
            snip_hotkey: "F1".into(),
            snip_pin_hotkey: String::new(),
            dim: Dim::Never,
            super_key: Super::Off,
            snap: false,
            save_dir: r#"D:\截图's "new" \u0041"#.into(),
            pin_border: false,
            pin_shadow: false,
            restore_pins: false,
            admin: true,
            plugins_off: vec!["ocr-windows".into(), "a, b's 插件".into()],
            language: Language::En,
            ..Config::default()
        };
        let keys = Super::ALL.map(|k| Config { super_key: k.0, ..Config::default() });
        let languages = Language::ALL.map(|l| Config { language: l.0, ..Config::default() });
        for c in keys.into_iter().chain(languages).chain([Config::default(), odd]) {
            assert_eq!(parse(&render(&c)).unwrap(), c);
        }
    }

    #[test]
    fn same_keys_are_found() {
        assert_eq!(Config::default().clash(), None);
        let c = parse("snip_hotkey = \"PgUp\"\npin_hotkey = \"Ctrl+Alt+V\"").unwrap();
        assert_eq!((c.snip_pin_hotkey.as_str(), c.clash()), (SNIP_PIN, None));
        // An older file that already uses the new default.
        let c = parse("pin_hotkey = \"alt+ctrl+s\"").unwrap();
        assert_eq!((c.snip_pin_hotkey.as_str(), c.clash()), ("", None));
        let c = parse("snip_pin_hotkey = \"F3\"\npin_hotkey = \"f3\"").unwrap();
        assert_eq!(c.clash(), Some((1, 2)));
        let c = parse("snip_pin_hotkey = \"\"\npin_hotkey = \"\"").unwrap();
        assert_eq!(c.clash(), None);
    }

    #[test]
    fn partial_config_is_accepted() {
        let c = parse("dim = \"never\"").unwrap();
        assert_eq!(c.dim, Dim::Never);
        assert_eq!(c.snip_hotkey, "Ctrl+Alt+A");
        assert_eq!(c.language, Language::Auto);
        assert!(parse("dim = \"maybe\"").is_err() && parse("snap = 1").is_err());
        let c = parse("dim = \"auto\"").unwrap();
        assert_eq!(c.dim, Dim::Always);
    }
}
