//! A profile as a file of its own, to take it to another machine.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::config::{Config, ConfigError, write_toml};
use crate::edit::Refusal;
use crate::model::{Macro, Profile, referenced_macro_names};
use crate::names::{MacroName, ProfileName};

const FORMAT: &str = "tartarust-profile";
/// Raise it when an older file would be read wrongly.
const VERSION: u32 = 2;

/// With the macros that its keys play.
#[derive(Debug, Clone, PartialEq)]
pub struct Bundle {
    pub name: ProfileName,
    pub profile: Profile,
    pub macros: BTreeMap<MacroName, Macro>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BundleFile {
    format: String,
    version: u32,
    name: ProfileName,
    profile: Profile,
    #[serde(default)]
    macros: BTreeMap<MacroName, Macro>,
}

impl Bundle {
    pub fn of(config: &Config, name: &ProfileName) -> Result<Self, Refusal> {
        let Some(profile) = config.tartarus.profiles.get(name) else {
            return Err(Refusal::NoSuchProfile { name: name.clone() });
        };
        let macros = referenced_macro_names(profile)
            .into_iter()
            .filter_map(|name| {
                let definition = config.macros.get(&name)?.clone();
                Some((name, definition))
            })
            .collect();
        Ok(Bundle {
            name: name.clone(),
            profile: profile.clone(),
            macros,
        })
    }

    pub fn to_toml(&self) -> String {
        let file = BundleFile {
            format: FORMAT.into(),
            version: VERSION,
            name: self.name.clone(),
            profile: self.profile.clone(),
            macros: self.macros.clone(),
        };
        // Down to `[profile.base]`.
        write_toml(&file, 2)
    }
}

/// Reads an exported profile, or every profile of a config file.
pub fn parse(text: &str) -> Result<Vec<Bundle>, String> {
    #[derive(Deserialize)]
    struct Envelope {
        format: Option<String>,
        version: Option<u32>,
    }

    let envelope: Envelope =
        toml::from_str(text).map_err(|error| format!("this is not TOML: {error}"))?;
    let Some(format) = envelope.format else {
        let config = Config::from_toml(text).map_err(|error| match error {
            ConfigError::OtherVersion(_) => format!("as a config file, {error}"),
            other => other.to_string(),
        })?;
        let names = config.tartarus.profiles.keys();
        return names
            .map(|name| Bundle::of(&config, name).map_err(|refusal| refusal.to_string()))
            .collect();
    };

    if format != FORMAT {
        return Err(format!("this is not an exported profile, but “{format}”"));
    }
    match envelope.version {
        Some(VERSION) => {}
        Some(version) if version > VERSION => {
            return Err("this profile was exported by a newer tartarust".into());
        }
        _ => return Err("this profile was exported by an older tartarust".into()),
    }
    let file: BundleFile =
        toml::from_str(text).map_err(|error| format!("the exported profile is broken: {error}"))?;
    Ok(vec![Bundle {
        name: file.name,
        profile: file.profile,
        macros: file.macros,
    }])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BindAction, MacroStep};
    use tartarust_protocol::control::ControlId;

    /// “grind” plays “burst”. Nothing plays “unused”.
    fn config() -> Config {
        let mut config = Config::default_single();
        let play = BindAction::Macro {
            name: "burst".into(),
        };
        let profile = Profile {
            base: BTreeMap::from([(ControlId::ThumbButton, play)]),
            ..Profile::default()
        };
        config.tartarus.profiles.insert("grind".into(), profile);
        let steps = vec![MacroStep::Delay { milliseconds: 30 }];
        for name in ["burst", "unused"] {
            let steps = steps.clone();
            config.macros.insert(name.into(), Macro { steps });
        }
        config
    }

    #[test]
    fn an_exported_profile_brings_the_macros_it_plays() {
        let bundle = Bundle::of(&config(), &"grind".into()).unwrap();
        assert_eq!(bundle.macros.keys().collect::<Vec<_>>(), ["burst"]);
        assert_eq!(parse(&bundle.to_toml()), Ok(vec![bundle]));
        assert!(Bundle::of(&config(), &"gone".into()).is_err());
    }

    #[test]
    fn a_config_file_yields_all_its_profiles() {
        let bundles = parse(&config().to_toml()).unwrap();
        let names: Vec<_> = bundles.iter().map(|bundle| bundle.name.as_str()).collect();
        assert_eq!(names, ["default", "grind"]);
        assert_eq!(bundles[1].macros.len(), 1);
    }

    #[test]
    fn other_versions_are_named_before_their_content_is_read() {
        let file = |version| format!("format = \"{FORMAT}\"\nversion = {version}\nfuture = 1\n");
        assert!(parse(&file(1)).unwrap_err().contains("older"));
        assert!(parse(&file(3)).unwrap_err().contains("newer"));
        assert!(parse(&file(2)).unwrap_err().contains("broken"));
        assert!(parse("[profiles.a]\n").unwrap_err().contains("older"));
        assert!(parse("format = \"other\"\n").unwrap_err().contains("other"));
    }
}
