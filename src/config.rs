use serde::Deserialize;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dim {
    /// "auto" is accepted from configs written by earlier builds.
    #[serde(alias = "auto")]
    Always,
    Never,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
pub struct Config {
    pub snip_hotkey: String,
    pub pin_hotkey: String,
    pub dim: Dim,
    pub save_dir: String,
    pub pin_border: bool,
    pub pin_shadow: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            snip_hotkey: "Ctrl+Alt+A".into(),
            pin_hotkey: "Ctrl+Alt+V".into(),
            dim: Dim::Always,
            save_dir: String::new(),
            pin_border: true,
            pin_shadow: true,
        }
    }
}

/// The config file, with comments, for the given values.
fn render(c: &Config) -> String {
    let q = |s: &str| toml::Value::String(s.to_string()).to_string();
    let dim = if c.dim == Dim::Always { "always" } else { "never" };
    format!(
        r#"# 由 Sniparuste 的“设置”窗口生成，请在那里修改。

# 截图热键
snip_hotkey = {}

# 把剪贴板里的图片贴到屏幕上
pin_hotkey = {}

# 截图时是否让选区外变暗：
#   always = 变暗
#   never  = 不变暗，只画边框（远程网络很慢时可以减少传输量）
dim = "{dim}"

# 保存目录，留空表示 图片\Sniparuste
save_dir = {}

# 贴图是否带 1 像素边框
pin_border = {}

# 贴图四周是否带发光阴影
pin_shadow = {}
"#,
        q(&c.snip_hotkey),
        q(&c.pin_hotkey),
        q(&c.save_dir),
        c.pin_border,
        c.pin_shadow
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
            Ok(s) => match toml::from_str(s.trim_start_matches('\u{feff}')) {
                Ok(c) => (c, None),
                Err(e) => (Config::default(), Some(format!("配置文件有误，已使用默认值：\n{e}"))),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let c = Config::default();
                let _ = c.store();
                (c, None)
            }
            Err(e) => (Config::default(), Some(format!("无法读取配置文件，已使用默认值：\n{e}"))),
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

    pub fn save_dir(&self) -> PathBuf {
        if self.save_dir.trim().is_empty() {
            env_dir("USERPROFILE").join("Pictures").join("Sniparuste")
        } else {
            PathBuf::from(&self.save_dir)
        }
    }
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
            "PRINTSCREEN" | "PRTSC" => key = Some(0x2C),
            "SPACE" => key = Some(0x20),
            "INSERT" => key = Some(0x2D),
            _ => {
                let b = p.as_bytes();
                if b.len() == 1 && b[0].is_ascii_alphanumeric() {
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
        0x2C => "PrtSc".into(),
        0x20 => "Space".into(),
        0x2D => "Insert".into(),
        _ => return None,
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
            dim: Dim::Never,
            save_dir: r#"D:\截图's "new" \u0041"#.into(),
            pin_border: false,
            pin_shadow: false,
            ..Config::default()
        };
        for c in [Config::default(), odd] {
            assert_eq!(toml::from_str::<Config>(&render(&c)).unwrap(), c);
        }
    }

    #[test]
    fn partial_config_is_accepted() {
        let c: Config = toml::from_str("dim = \"never\"").unwrap();
        assert_eq!(c.dim, Dim::Never);
        assert_eq!(c.snip_hotkey, "Ctrl+Alt+A");
        let c: Config = toml::from_str("dim = \"auto\"").unwrap();
        assert_eq!(c.dim, Dim::Always);
    }
}
