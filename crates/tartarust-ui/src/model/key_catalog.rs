use std::collections::HashMap;
use std::sync::OnceLock;

pub struct KeyEntry {
    pub evdev_name: &'static str,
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

/// Every name here has to parse with `evdev::KeyCode::from_str`, or the daemon rejects
/// the bind.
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
                        without_prefix(key_entry.evdev_name)
                    )
                    .to_lowercase(),
                })
            })
            .collect()
    })
}

pub fn key_label(evdev_name: &str) -> String {
    static LABELS: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    let labels = LABELS.get_or_init(|| {
        KEY_CATALOG
            .iter()
            .flat_map(|(_, keys)| keys.iter())
            .map(|key_entry| (key_entry.evdev_name, key_entry.label))
            .collect()
    });

    labels
        .get(evdev_name)
        .map_or_else(|| title_case_key(evdev_name), |label| label.to_string())
}

pub fn title_case_key(evdev_name: &str) -> String {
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

const fn entry(evdev_name: &'static str, label: &'static str) -> KeyEntry {
    KeyEntry { evdev_name, label }
}

const LETTERS: &[KeyEntry] = &[
    entry("KEY_A", "A"),
    entry("KEY_B", "B"),
    entry("KEY_C", "C"),
    entry("KEY_D", "D"),
    entry("KEY_E", "E"),
    entry("KEY_F", "F"),
    entry("KEY_G", "G"),
    entry("KEY_H", "H"),
    entry("KEY_I", "I"),
    entry("KEY_J", "J"),
    entry("KEY_K", "K"),
    entry("KEY_L", "L"),
    entry("KEY_M", "M"),
    entry("KEY_N", "N"),
    entry("KEY_O", "O"),
    entry("KEY_P", "P"),
    entry("KEY_Q", "Q"),
    entry("KEY_R", "R"),
    entry("KEY_S", "S"),
    entry("KEY_T", "T"),
    entry("KEY_U", "U"),
    entry("KEY_V", "V"),
    entry("KEY_W", "W"),
    entry("KEY_X", "X"),
    entry("KEY_Y", "Y"),
    entry("KEY_Z", "Z"),
];

const NUMBERS: &[KeyEntry] = &[
    entry("KEY_1", "1"),
    entry("KEY_2", "2"),
    entry("KEY_3", "3"),
    entry("KEY_4", "4"),
    entry("KEY_5", "5"),
    entry("KEY_6", "6"),
    entry("KEY_7", "7"),
    entry("KEY_8", "8"),
    entry("KEY_9", "9"),
    entry("KEY_0", "0"),
];

const FUNCTION: &[KeyEntry] = &[
    entry("KEY_F1", "F1"),
    entry("KEY_F2", "F2"),
    entry("KEY_F3", "F3"),
    entry("KEY_F4", "F4"),
    entry("KEY_F5", "F5"),
    entry("KEY_F6", "F6"),
    entry("KEY_F7", "F7"),
    entry("KEY_F8", "F8"),
    entry("KEY_F9", "F9"),
    entry("KEY_F10", "F10"),
    entry("KEY_F11", "F11"),
    entry("KEY_F12", "F12"),
    entry("KEY_F13", "F13"),
    entry("KEY_F14", "F14"),
    entry("KEY_F15", "F15"),
    entry("KEY_F16", "F16"),
    entry("KEY_F17", "F17"),
    entry("KEY_F18", "F18"),
    entry("KEY_F19", "F19"),
    entry("KEY_F20", "F20"),
    entry("KEY_F21", "F21"),
    entry("KEY_F22", "F22"),
    entry("KEY_F23", "F23"),
    entry("KEY_F24", "F24"),
];

const MODIFIERS: &[KeyEntry] = &[
    entry("KEY_LEFTCTRL", "Left Ctrl"),
    entry("KEY_RIGHTCTRL", "Right Ctrl"),
    entry("KEY_LEFTSHIFT", "Left Shift"),
    entry("KEY_RIGHTSHIFT", "Right Shift"),
    entry("KEY_LEFTALT", "Left Alt"),
    entry("KEY_RIGHTALT", "Right Alt (AltGr)"),
    entry("KEY_LEFTMETA", "Left Super (Win)"),
    entry("KEY_RIGHTMETA", "Right Super (Win)"),
    entry("KEY_CAPSLOCK", "Caps Lock"),
    entry("KEY_FN", "Fn"),
];

const NAVIGATION: &[KeyEntry] = &[
    entry("KEY_UP", "Up Arrow"),
    entry("KEY_DOWN", "Down Arrow"),
    entry("KEY_LEFT", "Left Arrow"),
    entry("KEY_RIGHT", "Right Arrow"),
];

const EDITING: &[KeyEntry] = &[
    entry("KEY_HOME", "Home"),
    entry("KEY_END", "End"),
    entry("KEY_PAGEUP", "Page Up"),
    entry("KEY_PAGEDOWN", "Page Down"),
    entry("KEY_INSERT", "Insert"),
    entry("KEY_DELETE", "Delete"),
    entry("KEY_ESC", "Esc"),
    entry("KEY_TAB", "Tab"),
    entry("KEY_ENTER", "Enter"),
    entry("KEY_SPACE", "Space"),
    entry("KEY_BACKSPACE", "Backspace"),
    entry("KEY_SYSRQ", "Print Screen"),
    entry("KEY_SCROLLLOCK", "Scroll Lock"),
    entry("KEY_PAUSE", "Pause / Break"),
    entry("KEY_COMPOSE", "Menu (Context)"),
    entry("KEY_MENU", "Menu"),
];

const SYMBOLS: &[KeyEntry] = &[
    entry("KEY_MINUS", "- Minus"),
    entry("KEY_EQUAL", "= Equals"),
    entry("KEY_LEFTBRACE", "[ Left Bracket"),
    entry("KEY_RIGHTBRACE", "] Right Bracket"),
    entry("KEY_BACKSLASH", "\\ Backslash"),
    entry("KEY_SEMICOLON", "; Semicolon"),
    entry("KEY_APOSTROPHE", "' Apostrophe"),
    entry("KEY_GRAVE", "` Backtick"),
    entry("KEY_COMMA", ", Comma"),
    entry("KEY_DOT", ". Period"),
    entry("KEY_SLASH", "/ Slash"),
    entry("KEY_102ND", "< > (ISO key)"),
];

const NUMPAD: &[KeyEntry] = &[
    entry("KEY_NUMLOCK", "Num Lock"),
    entry("KEY_KP0", "Numpad 0"),
    entry("KEY_KP1", "Numpad 1"),
    entry("KEY_KP2", "Numpad 2"),
    entry("KEY_KP3", "Numpad 3"),
    entry("KEY_KP4", "Numpad 4"),
    entry("KEY_KP5", "Numpad 5"),
    entry("KEY_KP6", "Numpad 6"),
    entry("KEY_KP7", "Numpad 7"),
    entry("KEY_KP8", "Numpad 8"),
    entry("KEY_KP9", "Numpad 9"),
    entry("KEY_KPDOT", "Numpad ."),
    entry("KEY_KPENTER", "Numpad Enter"),
    entry("KEY_KPPLUS", "Numpad +"),
    entry("KEY_KPMINUS", "Numpad -"),
    entry("KEY_KPASTERISK", "Numpad *"),
    entry("KEY_KPSLASH", "Numpad /"),
    entry("KEY_KPEQUAL", "Numpad ="),
    entry("KEY_KPCOMMA", "Numpad ,"),
];

const MEDIA: &[KeyEntry] = &[
    entry("KEY_MUTE", "Mute"),
    entry("KEY_VOLUMEUP", "Volume Up"),
    entry("KEY_VOLUMEDOWN", "Volume Down"),
    entry("KEY_PLAYPAUSE", "Play/Pause"),
    entry("KEY_STOPCD", "Stop"),
    entry("KEY_NEXTSONG", "Next Track"),
    entry("KEY_PREVIOUSSONG", "Previous Track"),
    entry("KEY_PLAYCD", "Play"),
    entry("KEY_PAUSECD", "Pause (Media)"),
    entry("KEY_RECORD", "Record"),
    entry("KEY_REWIND", "Rewind"),
    entry("KEY_FASTFORWARD", "Fast Forward"),
    entry("KEY_EJECTCD", "Eject"),
];

const SYSTEM: &[KeyEntry] = &[
    entry("KEY_POWER", "Power"),
    entry("KEY_SLEEP", "Sleep"),
    entry("KEY_WAKEUP", "Wake"),
    entry("KEY_BRIGHTNESSUP", "Brightness Up"),
    entry("KEY_BRIGHTNESSDOWN", "Brightness Down"),
    entry("KEY_CALC", "Calculator"),
    entry("KEY_MAIL", "Mail"),
    entry("KEY_HOMEPAGE", "Browser Home"),
    entry("KEY_WWW", "Browser / Web"),
    entry("KEY_SEARCH", "Search"),
    entry("KEY_FILE", "File Manager"),
    entry("KEY_CONFIG", "Settings"),
    entry("KEY_PRINT", "Print"),
    entry("KEY_COFFEE", "Lock Screen"),
    entry("KEY_CUT", "Cut"),
    entry("KEY_COPY", "Copy"),
    entry("KEY_PASTE", "Paste"),
    entry("KEY_UNDO", "Undo"),
    entry("KEY_REDO", "Redo"),
    entry("KEY_FIND", "Find"),
    entry("KEY_AGAIN", "Again / Repeat"),
    entry("KEY_HELP", "Help"),
];

const MOUSE: &[KeyEntry] = &[
    entry("BTN_LEFT", "Left Click"),
    entry("BTN_RIGHT", "Right Click"),
    entry("BTN_MIDDLE", "Middle Click"),
    entry("BTN_SIDE", "Mouse Side"),
    entry("BTN_EXTRA", "Mouse Extra"),
    entry("BTN_FORWARD", "Mouse Forward"),
    entry("BTN_BACK", "Mouse Back"),
    entry("BTN_TASK", "Mouse Task"),
];
