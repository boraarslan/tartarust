use std::collections::BTreeMap;

use crate::config::Config;
use crate::edit::Refusal;
use crate::model::{Macro, Profile, ProfileExport, referenced_macro_names};
use crate::names::{MacroName, ProfileName};

#[derive(Debug)]
pub enum ImportSource {
    Bundle(ProfileExport),
    Config(Vec<(Profile, Vec<Macro>)>),
}

/// The part of a daemon config.toml that import reads. Old rusty-tartarus configs have the same
/// shape.
#[derive(serde::Deserialize)]
struct ConfigProfiles {
    #[serde(default)]
    profiles: BTreeMap<ProfileName, Profile>,
    #[serde(default)]
    macros: BTreeMap<MacroName, Macro>,
}

/// The profile with the macros that its keys play.
pub fn export(config: &Config, profile_name: &ProfileName) -> Result<ProfileExport, Refusal> {
    let Some(profile) = config.profiles.get(profile_name) else {
        return Err(Refusal::NoSuchProfile {
            name: profile_name.clone(),
        });
    };
    let macros = referenced_macro_names(profile)
        .iter()
        .filter_map(|name| config.macros.get(name).cloned())
        .collect();
    Ok(ProfileExport::new(profile.clone(), macros))
}

pub fn to_toml(bundle: &ProfileExport) -> Result<String, String> {
    toml::to_string_pretty(bundle).map_err(|error| format!("encoding profile bundle: {error}"))
}

/// Parsed first so a malformed or newer bundle reports its own error instead of falling through to a
/// config parse failure.
#[derive(serde::Deserialize)]
struct Envelope {
    format: Option<String>,
    #[serde(default)]
    version: Option<u32>,
}

pub fn parse(text: &str) -> Result<ImportSource, String> {
    let envelope: Envelope =
        toml::from_str(text).map_err(|error| format!("invalid TOML: {error}"))?;
    if let Some(format) = envelope.format {
        // A missing version is not assumed current, which would skip the version gate.
        let Some(version) = envelope.version else {
            return Err("bundle is missing its `version` field (a hand-edit removed it?)".into());
        };
        ProfileExport::check_envelope(&format, version)?;

        let bundle: ProfileExport =
            toml::from_str(text).map_err(|error| format!("invalid profile bundle: {error}"))?;
        bundle.validate()?;
        for bundled_macro in &bundle.macros {
            bundled_macro
                .validate()
                .map_err(|refusal| refusal.to_string())?;
        }
        return Ok(ImportSource::Bundle(bundle));
    }

    let config: ConfigProfiles = toml::from_str(text).map_err(|error| {
        format!("file is neither a profile export bundle nor a parseable config: {error}")
    })?;
    if config.profiles.is_empty() {
        return Err(
            "file has no profiles to import (not an export bundle, and no [profiles.*] tables)"
                .into(),
        );
    }

    let mut entries = Vec::new();
    // The table keys are authoritative because binds refer to them; inline `name`s can be stale.
    for (table_key, mut profile) in config.profiles {
        profile.name = table_key;
        let macros = referenced_macro_names(&profile)
            .iter()
            .filter_map(|name| {
                config.macros.get(name).cloned().map(|mut referenced| {
                    referenced.name = name.clone();
                    referenced
                })
            })
            .collect();
        entries.push((profile, macros));
    }
    Ok(ImportSource::Config(entries))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BindAction, MacroStep};
    use evdev::KeyCode;

    #[test]
    fn bundle_roundtrips_through_toml() {
        let mut profile = Profile::new("grind");
        profile.base.insert(
            "KEY_A".into(),
            BindAction::Macro {
                name: "burst".into(),
            },
        );
        let bundle = ProfileExport::new(
            profile,
            vec![Macro {
                name: "burst".into(),
                steps: vec![
                    MacroStep::Press {
                        key: KeyCode::KEY_1.into(),
                    },
                    MacroStep::Delay { milliseconds: 30 },
                ],
            }],
        );

        let text = to_toml(&bundle).unwrap();
        let ImportSource::Bundle(parsed) = parse(&text).unwrap() else {
            panic!("an export must parse back as a bundle");
        };
        assert_eq!(parsed, bundle);
    }

    #[test]
    fn bundle_with_over_cap_delay_is_rejected() {
        let bundle = ProfileExport::new(
            Profile::new("x"),
            vec![Macro {
                name: "stall".into(),
                steps: vec![MacroStep::Delay {
                    milliseconds: crate::model::MAX_MACRO_DELAY_MS + 1,
                }],
            }],
        );
        let text = to_toml(&bundle).unwrap();
        let error = parse(&text).unwrap_err();
        assert!(
            error.contains("delay"),
            "want the delay-cap error, got: {error}"
        );
    }

    #[test]
    fn future_bundle_version_is_rejected() {
        let mut bundle = ProfileExport::new(Profile::new("x"), vec![]);
        bundle.version += 1;
        let text = to_toml(&bundle).unwrap();
        assert!(parse(&text).unwrap_err().contains("newer"));

        // The version gate must fire even when the body does not deserialize.
        let alien = format!(
            "format = \"tartarust-profile\"\nversion = {}\n[profile]\nname = \"x\"\n[[profile.widgets]]\nkind = \"from-the-future\"\n",
            crate::model::PROFILE_EXPORT_VERSION + 1
        );
        assert!(parse(&alien).unwrap_err().contains("newer"));
    }

    #[test]
    fn malformed_bundle_reports_a_bundle_error() {
        let text = r#"
format = "tartarust-profile"
version = 1
[profile]
name = "x"
[profile.base.KEY_A]
step = "not-a-bind-action"
"#;
        let error = parse(text).unwrap_err();
        assert!(
            error.contains("invalid profile bundle"),
            "want the bundle parse error, got: {error}"
        );
    }

    #[test]
    fn config_file_yields_profiles_with_their_referenced_macros() {
        let text = r#"
default_profile = "a"
auto_switch = true

[profiles.a]
name = "stale-name"
[profiles.a.base.KEY_A]
type = "macro"
name = "used"

[profiles.b]
name = "b"

[macros.used]
name = "stale-macro-name"
[[macros.used.steps]]
step = "delay"
ms = 5

[macros.unused]
name = "unused"
steps = []
"#;
        let ImportSource::Config(entries) = parse(text).unwrap() else {
            panic!("a config file must parse as a multi-profile import");
        };
        let names: Vec<_> = entries
            .iter()
            .map(|(profile, _)| profile.name.as_str())
            .collect();
        assert_eq!(names, vec!["a", "b"], "table key wins over inline name");
        assert_eq!(
            entries[0]
                .1
                .iter()
                .map(|referenced| referenced.name.as_str())
                .collect::<Vec<_>>(),
            vec!["used"]
        );
        assert!(entries[1].1.is_empty());
    }

    #[test]
    fn missing_bundle_version_is_rejected() {
        let text = "format = \"tartarust-profile\"\n[profile]\nname = \"x\"\n";
        assert!(parse(text).unwrap_err().contains("version"));
    }

    #[test]
    fn config_tables_may_omit_inline_names() {
        let text = r#"
[profiles.game]
[profiles.game.base.KEY_A]
type = "macro"
name = "burst"

[macros.burst]
[[macros.burst.steps]]
step = "delay"
ms = 5
"#;
        let ImportSource::Config(entries) = parse(text).unwrap() else {
            panic!("nameless tables must still parse as a config import");
        };
        assert_eq!(entries[0].0.name, "game");
        assert_eq!(
            entries[0]
                .1
                .iter()
                .map(|referenced| referenced.name.as_str())
                .collect::<Vec<_>>(),
            vec!["burst"]
        );
    }

    #[test]
    fn unrecognized_files_are_rejected() {
        assert!(parse("not even toml [").is_err());
        assert!(
            parse("auto_switch = true\n")
                .unwrap_err()
                .contains("no profiles")
        );
    }
}
