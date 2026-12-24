//! Customisable single-key shortcuts, saved to the config folder. Ctrl/Cmd shortcuts (undo, copy…) stay fixed: see
//! `CHORDS` in `app/menus.rs`, which also names what each id does, so menus and shortcuts say the same.
use eframe::egui::{InputState, Key};
use std::collections::HashMap;

/// (id, default key), in the order the shortcuts dialog lists them. A key is an egui key name, optionally prefixed
/// with "Shift+".
pub const ACTIONS: &[(&str, &str)] = &[
    ("rate0", "0"),
    ("rate1", "1"),
    ("rate2", "2"),
    ("rate3", "3"),
    ("rate4", "4"),
    ("rate5", "5"),
    ("pick", "P"),
    ("reject", "X"),
    ("unflag", "U"),
    ("red", "6"),
    ("yellow", "7"),
    ("green", "8"),
    ("blue", "9"),
    ("purple", "Shift+6"),
    ("next", "ArrowRight"),
    ("prev", "ArrowLeft"),
    ("library", "G"),
    ("cull", "C"),
    ("develop", "D"),
    ("negative", "N"),
    ("compare", "Shift+C"),
    ("focus", "F"),
    ("panels", "L"),
    ("zoom", "Z"),
    ("before", "Backslash"),
    ("side", "Y"),
    ("clipping", "J"),
    ("crop", "R"),
    ("crop_guide", "O"),
    ("crop_turn", "Shift+X"),
    ("heal", "Q"),
    ("gradient", "M"),
    ("radial", "Shift+M"),
    ("brush", "K"),
    ("target", "T"),
    ("wb", "W"),
    ("rot_left", "OpenBracket"),
    ("rot_right", "CloseBracket"),
    ("vcopy", "Shift+V"),
    ("edit_in", "E"),
    ("snapshot", "Shift+S"),
];

/// Headings for the shortcuts list: each starts a group at the action with this id.
pub const GROUPS: &[(&str, &str)] = &[("rate0", "Rate and flag"), ("next", "Move around"), ("zoom", "Develop")];

/// What the mouse and a few keys do inside a view, for the shortcuts dialog: (what you do, what happens).
pub const GESTURES: &[(&str, &str)] = &[
    ("Esc", "Step out of a tool, the zoom or hidden panels"),
    ("Enter", "Open the frame, or finish a crop"),
    ("Right-click", "What you can do with a frame"),
    ("Arrows, Home, End, Page Up", "Move in the grid"),
    ("Shift with those", "Select on the way"),
    ("Up", "Comparing: keep the one on the right"),
    ("Space", "100% in Cull"),
    (if cfg!(target_os = "macos") { "Cmd+1" } else { "Ctrl+1" }, "100%"),
    ("Mouse wheel", "Zoom at the pointer"),
    ("Space and drag", "Move the photo with a tool on"),
    ("[ and ]", "Size a brush in hand"),
    ("Delete", "Remove a heal spot or mask shape"),
    ("Hold on the photo", "Show before"),
    ("Double-click a slider", "Back to its default"),
    ("Shift-drag a slider", "Fine steps"),
    ("Click a slider's value", "Type a value"),
    (if cfg!(target_os = "macos") { "Cmd-click" } else { "Ctrl-click" }, "Add or remove a frame"),
    ("Shift-click", "Select up to this frame"),
];

pub struct Keymap {
    map: HashMap<String, String>,
}

fn path() -> Option<std::path::PathBuf> {
    Some(dirs_config()?.join("shortcuts.json"))
}

/// The per-user settings folder: shortcuts, presets, print settings and stocks all live here.
/// Windows: `%APPDATA%\ferrotype`. Elsewhere: `$XDG_CONFIG_HOME/ferrotype` or `~/.config/ferrotype`.
pub fn dirs_config() -> Option<std::path::PathBuf> {
    let env = |k| std::env::var_os(k).map(std::path::PathBuf::from);
    let home = |sub: &str| env("HOME").map(|h| h.join(sub));
    let base = if cfg!(windows) { env("APPDATA") } else { env("XDG_CONFIG_HOME").or_else(|| home(".config")) }?;
    Some(base.join("ferrotype"))
}

/// The per-user cache folder (thumbnails, AI denoise results), which the OS or the user may clear at any time.
pub fn dirs_cache() -> Option<std::path::PathBuf> {
    let env = |k| std::env::var_os(k).map(std::path::PathBuf::from);
    let home = |sub: &str| env("HOME").map(|h| h.join(sub));
    let base = if cfg!(windows) {
        env("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        home("Library/Caches")
    } else {
        env("XDG_CACHE_HOME").or_else(|| home(".cache"))
    }?;
    Some(base.join("ferrotype"))
}

/// A cache file's name for `key`: the first 12 bytes of its SHA-256, in hex.
pub fn cache_name(key: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(key.as_bytes()).iter().take(12).map(|b| format!("{b:02x}")).collect()
}

/// Delete the least recently used files in `dir` until it holds at most `max_bytes`.
pub fn trim_cache(dir: &std::path::Path, max_bytes: u64) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<_> = rd.flatten().filter_map(|e| {
        let m = e.metadata().ok().filter(|m| m.is_file())?;
        Some((m.modified().ok()?, m.len(), e.path()))
    }).collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort();
    for (_, len, path) in files {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

impl Keymap {
    pub fn load() -> Self {
        let mut k = Keymap::defaults();
        if let Some(saved) = path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()) {
            k.take(saved);
        }
        k
    }

    pub fn defaults() -> Self {
        Keymap { map: ACTIONS.iter().map(|(id, k)| (id.to_string(), k.to_string())).collect() }
    }

    /// Use the keys saved in a file. An action added since the file was written isn't in it: its default key goes
    /// to it only when you haven't given that key to something else, or one press would do two things.
    fn take(&mut self, mut saved: HashMap<String, String>) {
        saved.retain(|id, _| ACTIONS.iter().any(|a| a.0 == id));
        for (id, k) in self.map.iter_mut() {
            if !saved.contains_key(id) && saved.values().any(|v| v == k) {
                k.clear();
            }
        }
        self.map.extend(saved);
    }

    pub fn save(&self) -> Result<(), String> {
        let p = path().ok_or("no config folder")?;
        std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
        crate::write_atomic(&p, serde_json::to_string_pretty(&self.map).unwrap().as_bytes()).map_err(|e| e.to_string())
    }

    pub fn key(&self, id: &str) -> &str {
        self.map.get(id).map(String::as_str).unwrap_or("")
    }

    /// Bind `combo` to `id` ("" for no key). A key does one thing, so another action that had it loses it: that
    /// action's id is returned, so the user can be told.
    pub fn set(&mut self, id: &str, combo: String) -> Option<&'static str> {
        let mut lost = None;
        for (k, v) in self.map.iter_mut() {
            if !combo.is_empty() && *v == combo && k != id {
                v.clear();
                lost = ACTIONS.iter().find(|a| a.0 == k).map(|a| a.0);
            }
        }
        self.map.insert(id.into(), combo);
        lost
    }

    pub fn is_default(&self) -> bool {
        self.map == Keymap::defaults().map
    }

    pub fn pressed(&self, i: &InputState, id: &str) -> bool {
        let Some((shift, key)) = parse(self.key(id)) else { return false };
        // The modifiers of the key event itself: by the end of the frame Shift may already be released.
        i.events.iter().any(|e| matches!(e, eframe::egui::Event::Key { key: k, pressed: true, modifiers: m, .. }
            if *k == key && m.shift == shift && !m.command && !m.alt))
    }
}

fn parse(combo: &str) -> Option<(bool, Key)> {
    let (shift, name) = match combo.strip_prefix("Shift+") { Some(n) => (true, n), None => (false, combo) };
    Some((shift, Key::from_name(name)?))
}

/// The combo for a key press, for the shortcut editor.
pub fn combo(key: Key, shift: bool) -> String {
    format!("{}{}", if shift { "Shift+" } else { "" }, key.name())
}

/// Why a key can't be given to an action, if it can't: it already does something everywhere.
pub fn reserved(key: Key, shift: bool) -> Option<&'static str> {
    match key {
        Key::Enter => Some("Enter finishes a crop"),
        Key::Tab => Some("Tab moves between controls"),
        Key::F1 | Key::Questionmark => Some("This key opens this list"),
        Key::Slash if shift => Some("? opens this list"),
        Key::F2 => Some("F2 renames a frame"),
        Key::F11 => Some("F11 is full screen"),
        _ => None,
    }
}

/// Short display form: "Shift+[" rather than "Shift+OpenBracket".
pub fn display(combo: &str) -> String {
    let Some((shift, key)) = parse(combo) else { return "—".into() };
    let name = match key {
        Key::ArrowLeft => "←",
        Key::ArrowRight => "→",
        Key::ArrowUp => "↑",
        Key::ArrowDown => "↓",
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        Key::Backslash => "\\",
        Key::Questionmark => "?",
        Key::Comma => ",",
        Key::Period => ".",
        Key::Slash => "/",
        Key::Semicolon => ";",
        Key::Quote => "'",
        Key::Backtick => "`",
        Key::Minus => "-",
        Key::Equals => "=",
        k => k.name(),
    };
    format!("{}{name}", if shift { "Shift+" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_default_key_parses_and_none_clash() {
        let mut seen = std::collections::HashSet::new();
        for (id, k) in ACTIONS {
            let (shift, key) = parse(k).unwrap_or_else(|| panic!("{id}: {k}"));
            assert!(reserved(key, shift).is_none(), "{id} is on a key that does something else");
            assert!(seen.insert(*k), "two actions on {k}");
        }
        let mut m = Keymap::defaults();
        assert!(m.is_default());
        assert_eq!(m.set("pick", "X".into()), Some("reject"));
        assert_eq!((m.key("pick"), m.key("reject")), ("X", ""));
        // Taking a key away leaves the other actions without one alone.
        assert_eq!(m.set("crop", String::new()), None);
        assert_eq!(m.key("crop"), "");
        assert!(!m.is_default());
    }

    #[test]
    fn a_saved_key_is_not_shared_with_a_newer_action() {
        // Saved before "panels" (L) existed, with L already given to Pick.
        let mut m = Keymap::defaults();
        m.take(HashMap::from([("pick".to_string(), "L".to_string()), ("gone".to_string(), "Y".to_string())]));
        assert_eq!((m.key("pick"), m.key("panels")), ("L", ""));
        // An action that no longer exists holds no key, and the rest keep their defaults.
        assert_eq!((m.key("side"), m.key("crop")), ("Y", "R"));
    }

    #[test]
    fn trim_cache_drops_oldest_first() {
        let d = std::env::temp_dir().join(format!("ferrotype-trim-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let t = std::time::SystemTime::now();
        for (i, name) in ["old", "mid", "new"].iter().enumerate() {
            let f = std::fs::File::create(d.join(name)).unwrap();
            f.set_len(100).unwrap();
            f.set_modified(t - std::time::Duration::from_secs(1000 * (3 - i as u64))).unwrap();
        }
        trim_cache(&d, 250);
        let left: Vec<_> = ["old", "mid", "new"].iter().map(|n| d.join(n).exists()).collect();
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(left, [false, true, true]);
    }
}
