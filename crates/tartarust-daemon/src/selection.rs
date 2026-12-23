//! Which profile is active. It follows from the focused window and the user's choice, and is
//! calculated again after every change.

use tartarust_ipc::config::Config;
use tartarust_ipc::names::ProfileName;
use tartarust_ipc::{FocusState, UI_WINDOW_CLASS};

pub struct ProfileSelection {
    focus: FocusState,
    chosen: ProfileName,
    /// Chosen while an app with a linked profile had the focus.
    until_focus_moves: Option<ProfileName>,
}

impl ProfileSelection {
    pub fn new(chosen: ProfileName) -> Self {
        ProfileSelection {
            focus: FocusState::default(),
            chosen,
            until_focus_moves: None,
        }
    }

    pub fn focus(&self) -> &FocusState {
        &self.focus
    }

    pub fn active_profile(&self, config: &Config) -> ProfileName {
        let selected = match self.linked_profile(config) {
            Some(linked) => self.until_focus_moves.as_ref().unwrap_or(linked),
            None => &self.chosen,
        };
        selected.clone()
    }

    pub fn choose(&mut self, name: ProfileName, config: &Config) {
        match self.linked_profile(config) {
            Some(_) => self.until_focus_moves = Some(name),
            None => self.chosen = name,
        }
    }

    fn linked_profile<'config>(&self, config: &'config Config) -> Option<&'config ProfileName> {
        let FocusState::Watching { last_window } = &self.focus else {
            return None;
        };
        if !config.auto_switch || last_window.is_none() {
            return None;
        }
        let mut profiles = config.tartarus.profiles.iter();
        let (name, _) = profiles.find(|(_, profile)| profile.linked_app == *last_window)?;
        Some(name)
    }

    /// The driver's own window does not count, so that a game keeps its profile while the user
    /// changes it there.
    pub fn on_focus(&mut self, focus: FocusState) {
        let focus = match focus {
            FocusState::Watching {
                last_window: Some(class),
            } if class == UI_WINDOW_CLASS => match self.focus {
                FocusState::Unavailable => FocusState::Watching { last_window: None },
                FocusState::Watching { .. } => return,
            },
            other => other,
        };
        if focus != self.focus {
            self.focus = focus;
            self.until_focus_moves = None;
        }
    }

    pub fn rename(&mut self, name: &ProfileName, new_name: &ProfileName) {
        let selected = [Some(&mut self.chosen), self.until_focus_moves.as_mut()];
        for selected in selected.into_iter().flatten() {
            if selected == name {
                *selected = new_name.clone();
            }
        }
    }

    /// Otherwise a new profile with the name of a deleted one would be active at once.
    pub fn forget_deleted(&mut self, config: &Config) {
        let profiles = &config.tartarus.profiles;
        if !profiles.contains_key(&self.chosen) {
            self.chosen = config.tartarus.default_profile.clone();
        }
        self.until_focus_moves
            .take_if(|name| !profiles.contains_key(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tartarust_ipc::Edit;

    enum Step {
        Focus(&'static str),
        NoWindow,
        WatcherLost,
        Choose(&'static str),
        AutoSwitch(bool),
        Link(&'static str, &'static str),
        Rename(&'static str, &'static str),
        Delete(&'static str),
    }
    use Step::*;

    /// “fps” is linked to the app “game”.
    fn config() -> Config {
        let mut config = Config::default_single();
        for name in ["desk", "fps", "music"] {
            let create = Edit::CreateProfile { name: name.into() };
            config.apply(create).unwrap();
        }
        config.apply(link("fps", "game")).unwrap();
        config
    }

    fn link(profile: &str, app: &str) -> Edit {
        Edit::SetLinkedApp {
            profile: profile.into(),
            linked_app: Some(app.into()),
        }
    }

    fn check(description: &str, steps: &[(Step, &str)]) {
        let mut config = config();
        let mut selection = ProfileSelection::new("default".into());
        for (index, (step, expected)) in steps.iter().enumerate() {
            let mut edit = |edit| config.apply(edit).unwrap();
            match step {
                Focus(class) => selection.on_focus(FocusState::Watching {
                    last_window: Some((*class).into()),
                }),
                NoWindow => selection.on_focus(FocusState::Watching { last_window: None }),
                WatcherLost => selection.on_focus(FocusState::Unavailable),
                Choose(name) => selection.choose((*name).into(), &config),
                AutoSwitch(enabled) => edit(Edit::SetAutoSwitch { enabled: *enabled }),
                Link(profile, app) => edit(link(profile, app)),
                Rename(name, new_name) => {
                    let (name, new_name) = (ProfileName::from(*name), ProfileName::from(*new_name));
                    selection.rename(&name, &new_name);
                    edit(Edit::RenameProfile { name, new_name });
                }
                Delete(name) => edit(Edit::DeleteProfile {
                    name: (*name).into(),
                }),
            }
            selection.forget_deleted(&config);
            let active = selection.active_profile(&config);
            assert_eq!(active, *expected, "{description}, step {}", index + 1);
        }
    }

    #[test]
    fn an_app_brings_its_profile_and_takes_it_along() {
        check(
            "leaving the app",
            &[
                (Choose("desk"), "desk"),
                (Focus("game"), "fps"),
                (Focus("terminal"), "desk"),
                (Focus("Game"), "desk"),
                (Focus("game"), "fps"),
                (NoWindow, "desk"),
                (Focus("game"), "fps"),
                (WatcherLost, "desk"),
            ],
        );
        check(
            "from one linked app to another",
            &[
                (Link("music", "player"), "default"),
                (Focus("game"), "fps"),
                (Focus("player"), "music"),
                (Focus("terminal"), "default"),
            ],
        );
    }

    #[test]
    fn a_choice_in_an_app_ends_with_its_focus() {
        check(
            "another app",
            &[
                (Choose("desk"), "desk"),
                (Focus("game"), "fps"),
                (Choose("music"), "music"),
                (Focus("game"), "music"),
                (Focus("terminal"), "desk"),
                (Focus("game"), "fps"),
            ],
        );
    }

    #[test]
    fn the_own_window_is_not_another_app() {
        check(
            "over the game",
            &[
                (Focus("game"), "fps"),
                (Focus(UI_WINDOW_CLASS), "fps"),
                (Choose("music"), "music"),
                (Focus("game"), "music"),
                (Focus("terminal"), "default"),
            ],
        );

        let mut selection = ProfileSelection::new("default".into());
        selection.on_focus(FocusState::Watching {
            last_window: Some(UI_WINDOW_CLASS.into()),
        });
        let expected = FocusState::Watching { last_window: None };
        assert_eq!(*selection.focus(), expected, "the watcher works");
    }

    #[test]
    fn settings_count_for_the_window_that_has_the_focus() {
        check(
            "auto-switch",
            &[
                (AutoSwitch(false), "default"),
                (Focus("game"), "default"),
                (Choose("desk"), "desk"),
                (AutoSwitch(true), "fps"),
                (AutoSwitch(false), "desk"),
            ],
        );
        check(
            "a new link",
            &[
                (Focus("editor"), "default"),
                (Link("desk", "editor"), "desk"),
                (Link("desk", "other"), "default"),
            ],
        );
    }

    #[test]
    fn renamed_and_deleted_profiles_are_followed() {
        check(
            "a rename",
            &[
                (Choose("desk"), "desk"),
                (Rename("desk", "office"), "office"),
                (Focus("game"), "fps"),
                (Rename("fps", "shooter"), "shooter"),
                (Choose("music"), "music"),
                (Rename("music", "piano"), "piano"),
                (Rename("office", "desk"), "piano"),
                (Focus("terminal"), "desk"),
            ],
        );
        check(
            "a new profile with the name of the deleted one",
            &[
                (Choose("desk"), "desk"),
                (Focus("game"), "fps"),
                (Delete("desk"), "fps"),
                (Focus("terminal"), "default"),
                (Rename("music", "desk"), "default"),
            ],
        );
    }
}
