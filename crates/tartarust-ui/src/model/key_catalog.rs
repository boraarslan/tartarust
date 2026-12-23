use std::collections::HashMap;
use std::sync::OnceLock;

use tartarust_ipc::{KeyCode, OutputKey};

pub struct KeyEntry {
    pub key: OutputKey,
    pub label: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyCategory {
    Letters,
    Numbers,
    Function,
    Modifiers,
    Navigation,
    Editing,
    Symbols,
    Numpad,
    Media,
    System,
    Mouse,
}

impl KeyCategory {
    pub fn label(self) -> &'static str {
        match self {
            KeyCategory::Letters => "Letters",
            KeyCategory::Numbers => "Numbers",
            KeyCategory::Function => "Function",
            KeyCategory::Modifiers => "Modifiers",
            KeyCategory::Navigation => "Navigation",
            KeyCategory::Editing => "Editing",
            KeyCategory::Symbols => "Symbols",
            KeyCategory::Numpad => "Numpad",
            KeyCategory::Media => "Media",
            KeyCategory::System => "System",
            KeyCategory::Mouse => "Mouse",
        }
    }
}

const KEY_CATALOG: [(KeyCategory, &[KeyEntry]); 11] = [
    (KeyCategory::Letters, LETTERS),
    (KeyCategory::Numbers, NUMBERS),
    (KeyCategory::Function, FUNCTION),
    (KeyCategory::Modifiers, MODIFIERS),
    (KeyCategory::Navigation, NAVIGATION),
    (KeyCategory::Editing, EDITING),
    (KeyCategory::Symbols, SYMBOLS),
    (KeyCategory::Numpad, NUMPAD),
    (KeyCategory::Media, MEDIA),
    (KeyCategory::System, SYSTEM),
    (KeyCategory::Mouse, MOUSE),
];

pub struct SearchEntry {
    pub category: KeyCategory,
    pub key_entry: &'static KeyEntry,
    search_text: String,
}

impl SearchEntry {
    /// `query` has to be lowercase.
    pub fn matches(&self, query: &str) -> bool {
        self.search_text.contains(query)
    }
}

pub fn search_index() -> &'static [SearchEntry] {
    static INDEX: OnceLock<Vec<SearchEntry>> = OnceLock::new();
    INDEX.get_or_init(|| {
        KEY_CATALOG
            .iter()
            .flat_map(|&(category, keys)| {
                keys.iter().map(move |key_entry| SearchEntry {
                    category,
                    key_entry,
                    search_text: format!(
                        "{} {}",
                        key_entry.label,
                        without_prefix(&key_entry.key.to_string())
                    )
                    .to_lowercase(),
                })
            })
            .collect()
    })
}

/// Shorter than in the catalogue, where they lie next to each other in full.
const SHORT_LABELS: [(KeyCode, &str); 14] = [
    (KeyCode::KEY_LEFTCTRL, "Ctrl"),
    (KeyCode::KEY_LEFTSHIFT, "Shift"),
    (KeyCode::KEY_LEFTALT, "Alt"),
    (KeyCode::KEY_LEFTMETA, "Super"),
    (KeyCode::KEY_RIGHTALT, "Right Alt"),
    (KeyCode::KEY_RIGHTMETA, "Right Super"),
    (KeyCode::KEY_UP, "↑"),
    (KeyCode::KEY_DOWN, "↓"),
    (KeyCode::KEY_LEFT, "←"),
    (KeyCode::KEY_RIGHT, "→"),
    (KeyCode::KEY_VOLUMEUP, "Vol +"),
    (KeyCode::KEY_VOLUMEDOWN, "Vol −"),
    (KeyCode::KEY_CAPSLOCK, "Caps"),
    (KeyCode::KEY_PAUSE, "Pause"),
];

/// As on the key itself.
pub fn key_label(key: OutputKey) -> String {
    static LABELS: OnceLock<HashMap<OutputKey, &'static str>> = OnceLock::new();
    let labels = LABELS.get_or_init(|| {
        let long = KEY_CATALOG.iter().flat_map(|(_, keys)| keys.iter());
        long.map(|key_entry| (key_entry.key, key_entry.label))
            .chain(SHORT_LABELS.map(|(code, label)| (OutputKey::new(code), label)))
            .collect()
    });

    match labels.get(&key) {
        // “- Minus”
        Some(label) if label.chars().nth(1) == Some(' ') => label.chars().take(1).collect(),
        Some(label) => label.replace("Numpad", "Num"),
        None => title_case_key(&key.to_string()),
    }
}

fn title_case_key(evdev_name: &str) -> String {
    let bare_name = without_prefix(evdev_name);
    let mut characters = bare_name.chars();
    match characters.next() {
        Some(first) => {
            first.to_uppercase().collect::<String>() + &characters.as_str().to_lowercase()
        }
        None => String::new(),
    }
}

fn without_prefix(evdev_name: &str) -> &str {
    evdev_name
        .strip_prefix("KEY_")
        .or_else(|| evdev_name.strip_prefix("BTN_"))
        .unwrap_or(evdev_name)
}

const fn entry(code: KeyCode, label: &'static str) -> KeyEntry {
    KeyEntry {
        key: OutputKey::new(code),
        label,
    }
}

const LETTERS: &[KeyEntry] = &[
    entry(KeyCode::KEY_A, "A"),
    entry(KeyCode::KEY_B, "B"),
    entry(KeyCode::KEY_C, "C"),
    entry(KeyCode::KEY_D, "D"),
    entry(KeyCode::KEY_E, "E"),
    entry(KeyCode::KEY_F, "F"),
    entry(KeyCode::KEY_G, "G"),
    entry(KeyCode::KEY_H, "H"),
    entry(KeyCode::KEY_I, "I"),
    entry(KeyCode::KEY_J, "J"),
    entry(KeyCode::KEY_K, "K"),
    entry(KeyCode::KEY_L, "L"),
    entry(KeyCode::KEY_M, "M"),
    entry(KeyCode::KEY_N, "N"),
    entry(KeyCode::KEY_O, "O"),
    entry(KeyCode::KEY_P, "P"),
    entry(KeyCode::KEY_Q, "Q"),
    entry(KeyCode::KEY_R, "R"),
    entry(KeyCode::KEY_S, "S"),
    entry(KeyCode::KEY_T, "T"),
    entry(KeyCode::KEY_U, "U"),
    entry(KeyCode::KEY_V, "V"),
    entry(KeyCode::KEY_W, "W"),
    entry(KeyCode::KEY_X, "X"),
    entry(KeyCode::KEY_Y, "Y"),
    entry(KeyCode::KEY_Z, "Z"),
];

const NUMBERS: &[KeyEntry] = &[
    entry(KeyCode::KEY_1, "1"),
    entry(KeyCode::KEY_2, "2"),
    entry(KeyCode::KEY_3, "3"),
    entry(KeyCode::KEY_4, "4"),
    entry(KeyCode::KEY_5, "5"),
    entry(KeyCode::KEY_6, "6"),
    entry(KeyCode::KEY_7, "7"),
    entry(KeyCode::KEY_8, "8"),
    entry(KeyCode::KEY_9, "9"),
    entry(KeyCode::KEY_0, "0"),
];

const FUNCTION: &[KeyEntry] = &[
    entry(KeyCode::KEY_F1, "F1"),
    entry(KeyCode::KEY_F2, "F2"),
    entry(KeyCode::KEY_F3, "F3"),
    entry(KeyCode::KEY_F4, "F4"),
    entry(KeyCode::KEY_F5, "F5"),
    entry(KeyCode::KEY_F6, "F6"),
    entry(KeyCode::KEY_F7, "F7"),
    entry(KeyCode::KEY_F8, "F8"),
    entry(KeyCode::KEY_F9, "F9"),
    entry(KeyCode::KEY_F10, "F10"),
    entry(KeyCode::KEY_F11, "F11"),
    entry(KeyCode::KEY_F12, "F12"),
    entry(KeyCode::KEY_F13, "F13"),
    entry(KeyCode::KEY_F14, "F14"),
    entry(KeyCode::KEY_F15, "F15"),
    entry(KeyCode::KEY_F16, "F16"),
    entry(KeyCode::KEY_F17, "F17"),
    entry(KeyCode::KEY_F18, "F18"),
    entry(KeyCode::KEY_F19, "F19"),
    entry(KeyCode::KEY_F20, "F20"),
    entry(KeyCode::KEY_F21, "F21"),
    entry(KeyCode::KEY_F22, "F22"),
    entry(KeyCode::KEY_F23, "F23"),
    entry(KeyCode::KEY_F24, "F24"),
];

const MODIFIERS: &[KeyEntry] = &[
    entry(KeyCode::KEY_LEFTCTRL, "Left Ctrl"),
    entry(KeyCode::KEY_RIGHTCTRL, "Right Ctrl"),
    entry(KeyCode::KEY_LEFTSHIFT, "Left Shift"),
    entry(KeyCode::KEY_RIGHTSHIFT, "Right Shift"),
    entry(KeyCode::KEY_LEFTALT, "Left Alt"),
    entry(KeyCode::KEY_RIGHTALT, "Right Alt (AltGr)"),
    entry(KeyCode::KEY_LEFTMETA, "Left Super (Win)"),
    entry(KeyCode::KEY_RIGHTMETA, "Right Super (Win)"),
    entry(KeyCode::KEY_CAPSLOCK, "Caps Lock"),
    entry(KeyCode::KEY_FN, "Fn"),
];

const NAVIGATION: &[KeyEntry] = &[
    entry(KeyCode::KEY_UP, "Up Arrow"),
    entry(KeyCode::KEY_DOWN, "Down Arrow"),
    entry(KeyCode::KEY_LEFT, "Left Arrow"),
    entry(KeyCode::KEY_RIGHT, "Right Arrow"),
];

const EDITING: &[KeyEntry] = &[
    entry(KeyCode::KEY_HOME, "Home"),
    entry(KeyCode::KEY_END, "End"),
    entry(KeyCode::KEY_PAGEUP, "Page Up"),
    entry(KeyCode::KEY_PAGEDOWN, "Page Down"),
    entry(KeyCode::KEY_INSERT, "Insert"),
    entry(KeyCode::KEY_DELETE, "Delete"),
    entry(KeyCode::KEY_ESC, "Esc"),
    entry(KeyCode::KEY_TAB, "Tab"),
    entry(KeyCode::KEY_ENTER, "Enter"),
    entry(KeyCode::KEY_SPACE, "Space"),
    entry(KeyCode::KEY_BACKSPACE, "Backspace"),
    entry(KeyCode::KEY_SYSRQ, "Print Screen"),
    entry(KeyCode::KEY_SCROLLLOCK, "Scroll Lock"),
    entry(KeyCode::KEY_PAUSE, "Pause / Break"),
    entry(KeyCode::KEY_COMPOSE, "Menu (Context)"),
    entry(KeyCode::KEY_MENU, "Menu"),
];

const SYMBOLS: &[KeyEntry] = &[
    entry(KeyCode::KEY_MINUS, "- Minus"),
    entry(KeyCode::KEY_EQUAL, "= Equals"),
    entry(KeyCode::KEY_LEFTBRACE, "[ Left Bracket"),
    entry(KeyCode::KEY_RIGHTBRACE, "] Right Bracket"),
    entry(KeyCode::KEY_BACKSLASH, "\\ Backslash"),
    entry(KeyCode::KEY_SEMICOLON, "; Semicolon"),
    entry(KeyCode::KEY_APOSTROPHE, "' Apostrophe"),
    entry(KeyCode::KEY_GRAVE, "` Backtick"),
    entry(KeyCode::KEY_COMMA, ", Comma"),
    entry(KeyCode::KEY_DOT, ". Period"),
    entry(KeyCode::KEY_SLASH, "/ Slash"),
    entry(KeyCode::KEY_102ND, "< > (ISO key)"),
];

const NUMPAD: &[KeyEntry] = &[
    entry(KeyCode::KEY_NUMLOCK, "Num Lock"),
    entry(KeyCode::KEY_KP0, "Numpad 0"),
    entry(KeyCode::KEY_KP1, "Numpad 1"),
    entry(KeyCode::KEY_KP2, "Numpad 2"),
    entry(KeyCode::KEY_KP3, "Numpad 3"),
    entry(KeyCode::KEY_KP4, "Numpad 4"),
    entry(KeyCode::KEY_KP5, "Numpad 5"),
    entry(KeyCode::KEY_KP6, "Numpad 6"),
    entry(KeyCode::KEY_KP7, "Numpad 7"),
    entry(KeyCode::KEY_KP8, "Numpad 8"),
    entry(KeyCode::KEY_KP9, "Numpad 9"),
    entry(KeyCode::KEY_KPDOT, "Numpad ."),
    entry(KeyCode::KEY_KPENTER, "Numpad Enter"),
    entry(KeyCode::KEY_KPPLUS, "Numpad +"),
    entry(KeyCode::KEY_KPMINUS, "Numpad -"),
    entry(KeyCode::KEY_KPASTERISK, "Numpad *"),
    entry(KeyCode::KEY_KPSLASH, "Numpad /"),
    entry(KeyCode::KEY_KPEQUAL, "Numpad ="),
    entry(KeyCode::KEY_KPCOMMA, "Numpad ,"),
];

const MEDIA: &[KeyEntry] = &[
    entry(KeyCode::KEY_MUTE, "Mute"),
    entry(KeyCode::KEY_VOLUMEUP, "Volume Up"),
    entry(KeyCode::KEY_VOLUMEDOWN, "Volume Down"),
    entry(KeyCode::KEY_PLAYPAUSE, "Play/Pause"),
    entry(KeyCode::KEY_STOPCD, "Stop"),
    entry(KeyCode::KEY_NEXTSONG, "Next Track"),
    entry(KeyCode::KEY_PREVIOUSSONG, "Previous Track"),
    entry(KeyCode::KEY_PLAYCD, "Play"),
    entry(KeyCode::KEY_PAUSECD, "Pause (Media)"),
    entry(KeyCode::KEY_RECORD, "Record"),
    entry(KeyCode::KEY_REWIND, "Rewind"),
    entry(KeyCode::KEY_FASTFORWARD, "Fast Forward"),
    entry(KeyCode::KEY_EJECTCD, "Eject"),
];

const SYSTEM: &[KeyEntry] = &[
    entry(KeyCode::KEY_POWER, "Power"),
    entry(KeyCode::KEY_SLEEP, "Sleep"),
    entry(KeyCode::KEY_WAKEUP, "Wake"),
    entry(KeyCode::KEY_BRIGHTNESSUP, "Brightness Up"),
    entry(KeyCode::KEY_BRIGHTNESSDOWN, "Brightness Down"),
    entry(KeyCode::KEY_CALC, "Calculator"),
    entry(KeyCode::KEY_MAIL, "Mail"),
    entry(KeyCode::KEY_HOMEPAGE, "Browser Home"),
    entry(KeyCode::KEY_WWW, "Browser / Web"),
    entry(KeyCode::KEY_SEARCH, "Search"),
    entry(KeyCode::KEY_FILE, "File Manager"),
    entry(KeyCode::KEY_CONFIG, "Settings"),
    entry(KeyCode::KEY_PRINT, "Print"),
    entry(KeyCode::KEY_COFFEE, "Lock Screen"),
    entry(KeyCode::KEY_CUT, "Cut"),
    entry(KeyCode::KEY_COPY, "Copy"),
    entry(KeyCode::KEY_PASTE, "Paste"),
    entry(KeyCode::KEY_UNDO, "Undo"),
    entry(KeyCode::KEY_REDO, "Redo"),
    entry(KeyCode::KEY_FIND, "Find"),
    entry(KeyCode::KEY_AGAIN, "Again / Repeat"),
    entry(KeyCode::KEY_HELP, "Help"),
];

const MOUSE: &[KeyEntry] = &[
    entry(KeyCode::BTN_LEFT, "Left Click"),
    entry(KeyCode::BTN_RIGHT, "Right Click"),
    entry(KeyCode::BTN_MIDDLE, "Middle Click"),
    entry(KeyCode::BTN_SIDE, "Mouse Side"),
    entry(KeyCode::BTN_EXTRA, "Mouse Extra"),
    entry(KeyCode::BTN_FORWARD, "Mouse Forward"),
    entry(KeyCode::BTN_BACK, "Mouse Back"),
    entry(KeyCode::BTN_TASK, "Mouse Task"),
];
