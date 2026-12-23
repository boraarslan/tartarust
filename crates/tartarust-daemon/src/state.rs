//! On-disk config: the daemon's persisted state.
//!
//! The config is the shared `tartarust-ipc` model serialized to TOML. There is
//! exactly one serde schema for the domain — the shared model — so the file the
//! user edits, the IPC wire form, and the engine's in-memory state are the same
//! shapes. The engine ([`crate::engine::Engine`]) owns a live copy; the daemon
//! loop persists snapshots back here atomically after mutating requests.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use tartarust_ipc::model::{Macro, Profile};

/// The full persisted configuration.
///
/// The Hypershift trigger is NOT a top-level field — it is expressed as a key
/// bound to [`tartarust_ipc::model::BindAction::Hypershift`] in a profile's base
/// layer (so the trigger is per-profile and the UI maps 1:1 to bind types).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// Profile active at startup; must be a key in `profiles`.
    pub default_profile: String,
    /// Whether per-application auto-switch is enabled. Defaults to `true` — it
    /// only acts on profiles that opt in via a `linked_app`, so on-by-default is
    /// safe (no links = nothing auto-switches).
    #[serde(default = "default_auto_switch")]
    pub auto_switch: bool,
    /// Whether the daemon shows a system-tray icon (StatusNotifierItem). Defaults
    /// to `true`. The tray is best-effort: it spawns on its own D-Bus tasks after
    /// the device is grabbed and degrades to headless if no tray host is present,
    /// so turning it off is purely opt-out. Kept BEFORE the table-valued fields
    /// below because TOML requires all scalar keys to precede any `[table]`.
    #[serde(default = "default_tray")]
    pub tray: bool,
    /// How the daemon reads the keypad. `Digital` (default) grabs the evdev
    /// nodes and remaps normal HID keystrokes (the proven M1 path). `Analog`
    /// puts the device in DRIVER mode and derives the GRID's key-down/up from
    /// raw per-key pressure via [`AnalogConfig`] — but it is a HYBRID, not a
    /// replacement for the grab: DRIVER mode silences only the grid digitally,
    /// while the thumb-area keys (thumb button, thumbpad arrows) stay a normal
    /// HID keyboard on the boot interface. Analog mode therefore ALSO grabs
    /// every keyboard node and reads the boot one for the thumb keys, dropping
    /// the analog-claimed codes from that reader so nothing double-feeds (see
    /// `crate::input::plan_grabs_analog` + `crate::analog_source`). The
    /// byte->key map is a device-family constant (hardware-confirmed, identical
    /// across units) and ships built in — see [`default_analog_keys`] — so
    /// analog mode works without a hand-written `[analog.keys]` table.
    #[serde(default)]
    pub input_mode: InputMode,
    /// Analog actuation settings (only consulted when `input_mode = Analog`).
    #[serde(default)]
    pub analog: AnalogConfig,
    /// All profiles, keyed by name.
    pub profiles: BTreeMap<String, Profile>,
    /// All macros, keyed by name.
    #[serde(default)]
    pub macros: BTreeMap<String, Macro>,
}

fn default_auto_switch() -> bool {
    true
}

fn default_tray() -> bool {
    true
}

/// Which physical-input path the daemon uses. Serialized lowercase
/// (`input_mode = "digital"` / `"analog"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputMode {
    /// Grab the evdev nodes and remap normal HID keystrokes (M1 path). Default.
    #[default]
    Digital,
    /// Read raw per-key pressure in DRIVER mode and run the actuation engine.
    Analog,
}

/// Default actuation point: the pressure at which a key registers as DOWN.
/// Re-exported from the contract crate so the UI's "reset to default" and
/// custom-value indicator use the exact same value.
pub const DEFAULT_ACTUATION_POINT: u8 = tartarust_ipc::DEFAULT_ACTUATION_POINT;
/// Default hysteresis margin: how far below the actuation point pressure must
/// fall to register a release. Prevents chatter around the threshold.
pub const DEFAULT_HYSTERESIS: u8 = 0x10;

/// The Tartarus Pro's analog frame layout: byte index -> grid key. This is a
/// device-family constant, not a per-unit calibration — hardware-confirmed and
/// identical across units. Bytes 20..22 carry no key, and the thumb button,
/// thumbpad, and wheel are digital-only (no pressure byte), so 20 entries is
/// the complete analog surface.
#[rustfmt::skip]
const DEFAULT_ANALOG_MAP: [&str; 20] = [
    "KEY_1", "KEY_2", "KEY_3", "KEY_4", "KEY_5",            // row 1: caps 01-05
    "KEY_TAB", "KEY_Q", "KEY_W", "KEY_E", "KEY_R",          // row 2: caps 06-10
    "KEY_CAPSLOCK", "KEY_A", "KEY_S", "KEY_D", "KEY_F",     // row 3: caps 11-15
    "KEY_LEFTSHIFT", "KEY_Z", "KEY_X", "KEY_C",             // row 4: caps 16-19
    "KEY_SPACE",                                            // byte 19: spacebar
];

/// Build the built-in analog key map: every mappable byte index bound to its
/// hardware key at the default thresholds. This is what a config without an
/// `[analog.keys]` table gets, and what [`AnalogConfig::fill_default_keys`]
/// merges under a partial one.
pub fn default_analog_keys() -> BTreeMap<String, AnalogKey> {
    DEFAULT_ANALOG_MAP
        .iter()
        .enumerate()
        .map(|(index, key)| {
            let entry = AnalogKey {
                key_name: (*key).to_string(),
                actuation_point: DEFAULT_ACTUATION_POINT,
                release_point: DEFAULT_ACTUATION_POINT - DEFAULT_HYSTERESIS,
                second_actuation_point: None,
                second_action: None,
            };
            (index.to_string(), entry)
        })
        .collect()
}

/// Analog actuation configuration: a per-byte-index actuation map plus the loop
/// poll cadence. Only used when `input_mode = Analog`.
///
/// The map is keyed by the analog byte index (0..[`ANALOG_KEY_COUNT`], matching
/// `AnalogFrame::pressures`). Each entry names the logical evdev key the engine
/// resolves that physical key's bind by, plus its actuation thresholds. The
/// full map ships built in ([`default_analog_keys`]); config entries override
/// single indices.
///
/// [`ANALOG_KEY_COUNT`]: tartarust_protocol::ANALOG_KEY_COUNT
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalogConfig {
    /// Poll timeout in milliseconds for the analog read loop. Bounds how often
    /// the loop wakes to re-check its stop flag when the device is idle (the
    /// device only emits while pressure changes), so it also bounds shutdown
    /// latency. Default 50ms.
    #[serde(default = "default_poll_interval_ms")]
    pub poll_interval_ms: u64,
    /// Per-byte-index key map. Keyed by the analog byte index rendered as a
    /// string — TOML table keys are always strings, so `[analog.keys.5]` parses
    /// here as the key `"5"`. The daemon parses the index back to a number when
    /// building the actuator (a non-numeric or out-of-range key is warned and
    /// skipped there), so the on-disk form stays a plain TOML table.
    ///
    /// An absent table gets the full built-in map; a partial table overrides
    /// only the indices it lists ([`Config::from_toml`] fills the rest). An
    /// unmapped grid key in analog mode would be DEAD — DRIVER mode silences
    /// the grid digitally — so no load path yields a partial map.
    #[serde(default = "default_analog_keys")]
    pub keys: BTreeMap<String, AnalogKey>,
}

fn default_poll_interval_ms() -> u64 {
    50
}

impl AnalogConfig {
    /// Merge the built-in map under the configured one: each byte index absent
    /// from `keys` gets its [`default_analog_keys`] entry. Configured entries
    /// win, so a hand-tuned `[analog.keys.N]` table keeps its overrides but
    /// cannot silently unmap the rest of the grid.
    fn fill_default_keys(&mut self) {
        for (index, key) in default_analog_keys() {
            self.keys.entry(index).or_insert(key);
        }
    }
}

impl Default for AnalogConfig {
    fn default() -> Self {
        AnalogConfig {
            poll_interval_ms: default_poll_interval_ms(),
            keys: default_analog_keys(),
        }
    }
}

/// One analog key's actuation settings: the logical key it maps to and its
/// rising/falling thresholds (plus an optional deeper second step).
///
/// `Deserialize` is implemented by hand (via [`AnalogKeyRaw`]) because the
/// `release_point` default derives from a SIBLING field — see the field doc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnalogKey {
    /// The evdev key name (`"KEY_Q"`) this byte index represents. The engine
    /// resolves THIS key's bind — so analog is a drop-in for the grabbed
    /// keyboard, and Hypershift/macros/profiles all work on top of it.
    #[serde(rename = "key")]
    pub key_name: String,
    /// Pressure at/above which the key registers as DOWN (rising edge). Default
    /// [`DEFAULT_ACTUATION_POINT`].
    pub actuation_point: u8,
    /// Pressure below which a held key registers as UP (falling edge). Must be
    /// `< actuation_point` for hysteresis. When omitted it defaults to THIS
    /// entry's `actuation_point -` [`DEFAULT_HYSTERESIS`] — a serde `default`
    /// fn cannot see sibling fields, so the derivation lives in the manual
    /// [`Deserialize`] impl. The resolved concrete value is what serializes
    /// back, so the on-disk schema (and the daemon-rewrites-config round-trip)
    /// is unchanged.
    pub release_point: u8,
    /// Optional deeper actuation point for a dual-step ("second function") key.
    /// When pressure crosses this (while already past `actuation_point`), the
    /// `second_action` key additionally fires — the primary stays held.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second_actuation_point: Option<u8>,
    /// The evdev key the second step fires (required iff `second_actuation_point`
    /// is set; ignored otherwise). Released when pressure falls back below the
    /// second actuation point minus the hysteresis margin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second_action: Option<String>,
}

fn default_actuation_point() -> u8 {
    DEFAULT_ACTUATION_POINT
}

/// The deserialization shadow of [`AnalogKey`]: identical fields except
/// `release_point` is `Option<u8>`, so "omitted" stays representable. A serde
/// `default = fn` cannot see sibling fields, which previously made an omitted
/// `release_point` fall back to the GLOBAL constant (`0x50`) even under a
/// custom `actuation_point` — inverting the pair for light triggers (release
/// above actuation), which `resolve_actuator` then silently clamps to a
/// hysteresis of ~1 pressure unit: chatter, exactly what hysteresis exists to
/// prevent. The manual impl derives the omitted value from the entry's OWN
/// `actuation_point`, as the field doc promises.
#[derive(Deserialize)]
struct AnalogKeyRaw {
    #[serde(rename = "key")]
    key_name: String,
    #[serde(default = "default_actuation_point")]
    actuation_point: u8,
    #[serde(default)]
    release_point: Option<u8>,
    #[serde(default)]
    second_actuation_point: Option<u8>,
    #[serde(default)]
    second_action: Option<String>,
}

impl<'de> Deserialize<'de> for AnalogKey {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = AnalogKeyRaw::deserialize(deserializer)?;
        // An omitted release_point derives from THIS entry's actuation point.
        // `.max(1)` mirrors `resolve_actuator`'s anti-latch clamp (a release
        // point of 0 could never fire — pressure is a u8).
        let release_point = raw
            .release_point
            .unwrap_or_else(|| raw.actuation_point.saturating_sub(DEFAULT_HYSTERESIS))
            .max(1);
        Ok(AnalogKey {
            key_name: raw.key_name,
            actuation_point: raw.actuation_point,
            release_point,
            second_actuation_point: raw.second_actuation_point,
            second_action: raw.second_action,
        })
    }
}

// The contract crate publishes the derived release default as a plain constant
// (clients can't compute actuation − hysteresis); keep the two in lockstep.
const _: () =
    assert!(DEFAULT_ACTUATION_POINT - DEFAULT_HYSTERESIS == tartarust_ipc::DEFAULT_RELEASE_POINT);

/// Errors loading or validating a config.
#[derive(Debug, thiserror::Error)]
pub enum StateError {
    /// The config file could not be read.
    #[error("reading config {path}: {source}")]
    Read {
        /// The path that failed.
        path: PathBuf,
        /// The underlying I/O error.
        source: std::io::Error,
    },
    /// The config TOML could not be parsed.
    #[error("parsing config: {0}")]
    Parse(#[from] toml::de::Error),
    /// The config TOML could not be serialized.
    #[error("serializing config: {0}")]
    Serialize(#[from] toml::ser::Error),
    /// The config failed validation.
    #[error("invalid config: {0}")]
    Invalid(String),
    /// Writing the config back to disk failed.
    #[error("writing config {path}: {source}")]
    Write {
        /// The path that failed.
        path: PathBuf,
        /// The underlying I/O error.
        source: std::io::Error,
    },
}

impl Config {
    /// A minimal default config: one empty `default` profile.
    pub fn default_single() -> Self {
        let mut profiles = BTreeMap::new();
        profiles.insert("default".to_string(), Profile::new("default"));
        Config {
            default_profile: "default".to_string(),
            auto_switch: default_auto_switch(),
            tray: default_tray(),
            input_mode: InputMode::Digital,
            analog: AnalogConfig::default(),
            profiles,
            macros: BTreeMap::new(),
        }
    }

    /// Parse and validate a config from TOML text.
    pub fn from_toml(s: &str) -> Result<Self, StateError> {
        let mut cfg: Config = toml::from_str(s)?;
        cfg.analog.fill_default_keys();
        cfg.validate()?;
        Ok(cfg)
    }

    /// Serialize to TOML text.
    pub fn to_toml(&self) -> Result<String, StateError> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// Load a config from `path`. If the file does not exist, returns a default
    /// single-profile config (so a fresh install Just Works).
    pub fn load(path: &Path) -> Result<Self, StateError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Config::from_toml(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!(path = %path.display(), "no config found; using default");
                Ok(Config::default_single())
            }
            Err(source) => Err(StateError::Read {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    /// Write the config to `path` atomically and durably (temp file + fsync +
    /// rename), creating parent directories as needed. A crash mid-write cannot
    /// truncate the user's config — the rename is atomic and only swaps in a
    /// complete file — and the temp file is `sync_all`ed BEFORE the rename, so
    /// a power loss / kernel panic cannot commit the rename's metadata ahead of
    /// the file's data (which on some filesystems/mounts would leave an empty
    /// or partial `config.toml` that bricks the next startup).
    ///
    /// Note: this rewrites the file from the in-memory model, so any comments in
    /// a hand-edited config are dropped. That's expected for daemon-managed
    /// state; users editing by hand should stop the daemon first.
    pub fn save(&self, path: &Path) -> Result<(), StateError> {
        let text = self.to_toml()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| StateError::Write {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let tmp = path.with_extension("toml.tmp");
        {
            use std::io::Write as _;
            let mut f = std::fs::File::create(&tmp).map_err(|source| StateError::Write {
                path: tmp.clone(),
                source,
            })?;
            f.write_all(text.as_bytes())
                .map_err(|source| StateError::Write {
                    path: tmp.clone(),
                    source,
                })?;
            f.sync_all().map_err(|source| StateError::Write {
                path: tmp.clone(),
                source,
            })?;
        }
        std::fs::rename(&tmp, path).map_err(|source| StateError::Write {
            path: path.to_path_buf(),
            source,
        })?;
        // Best-effort durability for the rename itself (the new directory
        // entry): opening a directory read-only and calling `sync_all` is
        // supported on Linux. Not fatal on failure — the data is already
        // synced, and the entry lands with the next journal commit anyway.
        if let Some(parent) = path.parent()
            && let Ok(dir) = std::fs::File::open(parent)
        {
            let _ = dir.sync_all();
        }
        Ok(())
    }

    /// Validate the config. **Structural** problems (no profiles, missing
    /// default) are hard errors. **Referential** problems (a bind pointing at a
    /// missing macro/profile) are only warnings — the runtime already tolerates
    /// them (a missing macro warns; a switch to a missing profile is a no-op).
    ///
    /// This asymmetry is deliberate: the daemon must always be able to reload a
    /// config it just wrote. Since IPC edits (delete a profile/macro still
    /// referenced by a bind) can produce dangling references, rejecting them on
    /// load would brick startup. So we warn and carry on.
    pub fn validate(&self) -> Result<(), StateError> {
        if self.profiles.is_empty() {
            return Err(StateError::Invalid("no profiles defined".into()));
        }
        if !self.profiles.contains_key(&self.default_profile) {
            return Err(StateError::Invalid(format!(
                "default_profile `{}` is not defined",
                self.default_profile
            )));
        }
        for profile in self.profiles.values() {
            for action in profile.base.values().chain(profile.hypershift.values()) {
                use tartarust_ipc::model::BindAction;
                match action {
                    BindAction::Macro { name } if !self.macros.contains_key(name) => {
                        tracing::warn!(
                            profile = %profile.name,
                            %name,
                            "bind references undefined macro (will no-op at runtime)"
                        );
                    }
                    BindAction::SwitchProfile { name } if !self.profiles.contains_key(name) => {
                        tracing::warn!(
                            profile = %profile.name,
                            %name,
                            "bind references undefined profile (will no-op at runtime)"
                        );
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tartarust_ipc::model::{BindAction, Effect, LightingState, Rgb};

    #[test]
    fn roundtrips_through_toml() {
        let mut cfg = Config::default_single();
        let p = cfg.profiles.get_mut("default").unwrap();
        p.base.insert(
            "KEY_A".into(),
            BindAction::Key {
                keys: vec!["KEY_LEFTCTRL".into(), "KEY_C".into()],
            },
        );
        p.lighting = LightingState {
            effect: Effect::Static {
                color: Rgb::new(0, 255, 0),
            },
            brightness: 180,
        };
        let text = cfg.to_toml().unwrap();
        let back = Config::from_toml(&text).unwrap();
        assert_eq!(cfg, back);
    }

    #[test]
    fn missing_default_profile_rejected() {
        let cfg = Config {
            default_profile: "nope".into(),
            auto_switch: true,
            tray: true,
            input_mode: InputMode::Digital,
            analog: AnalogConfig::default(),
            profiles: {
                let mut m = BTreeMap::new();
                m.insert("real".to_string(), Profile::new("real"));
                m
            },
            macros: BTreeMap::new(),
        };
        let text = cfg.to_toml().unwrap();
        assert!(Config::from_toml(&text).is_err());
    }

    #[test]
    fn save_load_roundtrip_via_tempfile() {
        let dir = std::env::temp_dir().join(format!("tartarust-cfg-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        let cfg = Config::default_single();
        cfg.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(cfg, loaded);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_missing_file_returns_default() {
        let path = Path::new("/nonexistent/tartarust/definitely/not/here.toml");
        let cfg = Config::load(path).unwrap();
        assert_eq!(cfg, Config::default_single());
    }

    /// A hand-written profile that omits lighting, both layers, and linked_app
    /// must still deserialize (serde defaults fill them in).
    #[test]
    fn hand_written_minimal_profile_loads() {
        let src = r#"
            default_profile = "default"

            [profiles.default]
            name = "default"

            [profiles.default.base]
            KEY_A = { type = "passthrough" }
        "#;
        let cfg = Config::from_toml(src).expect("minimal profile should load");
        let p = &cfg.profiles["default"];
        assert!(p.linked_app.is_none());
        assert!(p.hypershift.is_empty());
        // lighting defaulted to spectrum / full brightness
        assert_eq!(p.lighting, LightingState::default());
        assert_eq!(p.base.len(), 1);
    }

    /// The shipped example config (`docs/examples/config.toml`) must parse and
    /// validate against the current schema — it's a user-facing deliverable.
    #[test]
    fn shipped_example_config_parses() {
        // CARGO_MANIFEST_DIR = crates/tartarust-daemon; the example is two up.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/examples/config.toml");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
        let cfg = Config::from_toml(&text).expect("example config must parse + validate");
        assert!(cfg.profiles.contains_key(&cfg.default_profile));
        assert!(cfg.profiles.contains_key("fps"));
        assert!(cfg.macros.contains_key("gg_wp"));
        // Convention: the default profile ships EMPTY; demo/feature binds live in
        // a separate `test` profile, never in `default`.
        assert_eq!(cfg.default_profile, "default");
        let default = &cfg.profiles["default"];
        assert!(
            default.base.is_empty() && default.hypershift.is_empty(),
            "default profile must ship empty"
        );
        assert!(cfg.profiles.contains_key("test"));
        assert!(
            !cfg.profiles["test"].base.is_empty(),
            "test profile carries the showcase binds"
        );
    }

    /// Invariant: the daemon must always reload a config it wrote, even one with
    /// a dangling reference (which an IPC edit sequence can produce).
    #[test]
    fn config_with_dangling_reference_still_loads() {
        let mut cfg = Config::default_single();
        cfg.profiles.get_mut("default").unwrap().base.insert(
            "KEY_A".into(),
            BindAction::SwitchProfile {
                name: "ghost".into(), // does not exist
            },
        );
        let text = cfg.to_toml().unwrap();
        // Must round-trip: validate() warns but does not reject.
        let back = Config::from_toml(&text).expect("dangling ref must not brick load");
        assert_eq!(cfg, back);
    }

    /// `tray` defaults to `true` and is omitted by an existing (pre-tray) config,
    /// so on-by-default holds; and an explicit `tray = false` round-trips through
    /// TOML (the daemon rewrites the file from the in-memory model on every
    /// mutating IPC request, so a lossy serialize would silently re-enable it).
    #[test]
    fn tray_defaults_to_true_and_roundtrips() {
        // Omitted => default true (a config written before the tray existed).
        let src = r#"
            default_profile = "default"
            [profiles.default]
            name = "default"
        "#;
        let cfg = Config::from_toml(src).expect("config without tray must load");
        assert!(cfg.tray, "tray must default to true when absent");

        // Explicit false survives a serialize/parse round-trip.
        let mut cfg = Config::default_single();
        cfg.tray = false;
        let back = Config::from_toml(&cfg.to_toml().unwrap()).unwrap();
        assert!(!back.tray);
        assert_eq!(cfg, back);
    }

    /// `input_mode` defaults to digital and the `[analog]` table is optional —
    /// an existing (pre-analog) config still loads, and it gets the full
    /// built-in analog map (the byte->key layout is a device-family constant).
    #[test]
    fn input_mode_defaults_to_digital_and_analog_optional() {
        let src = r#"
            default_profile = "default"
            [profiles.default]
            name = "default"
        "#;
        let cfg = Config::from_toml(src).expect("config without analog fields must load");
        assert_eq!(cfg.input_mode, InputMode::Digital);
        assert_eq!(cfg.analog.keys, default_analog_keys());
        assert_eq!(cfg.analog.keys.len(), 20);
        assert_eq!(cfg.analog.keys["0"].key_name, "KEY_1");
        assert_eq!(cfg.analog.keys["19"].key_name, "KEY_SPACE");
        assert_eq!(cfg.analog.poll_interval_ms, 50);
    }

    /// A partial `[analog.keys]` table overrides only the indices it lists —
    /// the built-in map fills the rest, so one hand-tuned entry cannot
    /// silently unmap (= kill, in DRIVER mode) the other 19 grid keys.
    #[test]
    fn partial_analog_map_merges_with_builtin() {
        let src = r#"
            default_profile = "default"
            input_mode = "analog"
            [analog.keys.0]
            key = "KEY_GRAVE"
            actuation_point = 0x40
            [profiles.default]
            name = "default"
        "#;
        let cfg = Config::from_toml(src).expect("partial analog map must load");
        assert_eq!(cfg.analog.keys.len(), 20);
        // The listed index keeps its overrides (release derives from its own
        // actuation point).
        let k0 = &cfg.analog.keys["0"];
        assert_eq!(k0.key_name, "KEY_GRAVE");
        assert_eq!(k0.actuation_point, 0x40);
        assert_eq!(k0.release_point, 0x40 - DEFAULT_HYSTERESIS);
        // An unlisted index gets the built-in entry.
        let k19 = &cfg.analog.keys["19"];
        assert_eq!(k19.key_name, "KEY_SPACE");
        assert_eq!(k19.actuation_point, DEFAULT_ACTUATION_POINT);
    }

    /// A full `[analog]` section + `input_mode = "analog"` parses into the typed
    /// model, including per-key thresholds and a dual-step entry.
    #[test]
    fn analog_section_parses() {
        let src = r#"
            default_profile = "default"
            input_mode = "analog"

            [analog]
            poll_interval_ms = 20

            [analog.keys.5]
            key = "KEY_Q"
            actuation_point = 0x60
            release_point = 0x50

            [analog.keys.6]
            key = "KEY_W"
            actuation_point = 0x40
            release_point = 0x30
            second_actuation_point = 0xC0
            second_action = "KEY_LEFTSHIFT"

            [profiles.default]
            name = "default"
        "#;
        let cfg = Config::from_toml(src).expect("analog config must parse");
        assert_eq!(cfg.input_mode, InputMode::Analog);
        assert_eq!(cfg.analog.poll_interval_ms, 20);
        // The two listed indices override (byte 5 is KEY_TAB in the built-in
        // map, KEY_Q here); the built-in map fills the other 18.
        assert_eq!(cfg.analog.keys.len(), 20);

        let k5 = &cfg.analog.keys["5"];
        assert_eq!(k5.key_name, "KEY_Q");
        assert_eq!(k5.actuation_point, 0x60);
        assert_eq!(k5.release_point, 0x50);
        assert!(k5.second_actuation_point.is_none());

        let k6 = &cfg.analog.keys["6"];
        assert_eq!(k6.second_actuation_point, Some(0xC0));
        assert_eq!(k6.second_action.as_deref(), Some("KEY_LEFTSHIFT"));
    }

    /// An analog key entry may omit the thresholds — they default to the
    /// documented constants — so the minimal form is just `key = "..."`.
    #[test]
    fn analog_key_thresholds_default() {
        let src = r#"
            default_profile = "default"
            input_mode = "analog"
            [analog.keys.0]
            key = "KEY_Z"
            [profiles.default]
            name = "default"
        "#;
        let cfg = Config::from_toml(src).expect("minimal analog key must load");
        let k = &cfg.analog.keys["0"];
        assert_eq!(k.actuation_point, DEFAULT_ACTUATION_POINT);
        assert_eq!(
            k.release_point,
            DEFAULT_ACTUATION_POINT - DEFAULT_HYSTERESIS
        );
    }

    /// An omitted `release_point` under a CUSTOM `actuation_point` must derive
    /// from that entry's own actuation point (`actuation - DEFAULT_HYSTERESIS`),
    /// not the global constant — the global fallback used to produce an
    /// inverted pair for light triggers (release 0x50 above actuation 0x30),
    /// silently collapsing the hysteresis to ~1 pressure unit (chatter).
    #[test]
    fn analog_key_omitted_release_derives_from_custom_actuation() {
        let src = r#"
            default_profile = "default"
            input_mode = "analog"
            [analog.keys.5]
            key = "KEY_Q"
            actuation_point = 0x30
            [profiles.default]
            name = "default"
        "#;
        let cfg = Config::from_toml(src).expect("light-trigger analog key must load");
        let k = &cfg.analog.keys["5"];
        assert_eq!(k.actuation_point, 0x30);
        assert_eq!(
            k.release_point,
            0x30 - DEFAULT_HYSTERESIS,
            "omitted release_point must derive from the entry's own actuation point"
        );

        // An explicit release_point is preserved verbatim (no derivation).
        let src = r#"
            default_profile = "default"
            input_mode = "analog"
            [analog.keys.5]
            key = "KEY_Q"
            actuation_point = 0x30
            release_point = 0x18
            [profiles.default]
            name = "default"
        "#;
        let cfg = Config::from_toml(src).unwrap();
        assert_eq!(cfg.analog.keys["5"].release_point, 0x18);

        // A tiny actuation point still yields a firable release point: the
        // derivation clamps at 1 (release fires on `pressure < release_point`,
        // and pressure is a u8 — 0 could never fire).
        let src = r#"
            default_profile = "default"
            input_mode = "analog"
            [analog.keys.5]
            key = "KEY_Q"
            actuation_point = 0x08
            [profiles.default]
            name = "default"
        "#;
        let cfg = Config::from_toml(src).unwrap();
        assert_eq!(cfg.analog.keys["5"].release_point, 1);
    }

    /// The full analog config round-trips through TOML unchanged (the daemon
    /// rewrites the file from the in-memory model on every mutating IPC request,
    /// so a lossy serialize would corrupt the analog map).
    #[test]
    fn analog_config_roundtrips_through_toml() {
        let mut cfg = Config::default_single();
        cfg.input_mode = InputMode::Analog;
        cfg.analog.poll_interval_ms = 33;
        cfg.analog.keys.insert(
            "7".to_string(),
            AnalogKey {
                key_name: "KEY_E".into(),
                actuation_point: 0x70,
                release_point: 0x55,
                second_actuation_point: Some(0xD0),
                second_action: Some("KEY_LEFTCTRL".into()),
            },
        );
        let text = cfg.to_toml().unwrap();
        let back = Config::from_toml(&text).unwrap();
        assert_eq!(cfg, back);
    }
}
