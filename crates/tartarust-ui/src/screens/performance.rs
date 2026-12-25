//! What the mouse stores itself. Changes wait for the save, and a chosen DPI stage does not.

use std::ops::RangeInclusive;

use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, Entity, SharedString, Window, div, transparent_black};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::slider::{SliderEvent, SliderState};
use tartarust_ipc::{
    DPI_RANGE, LANDING_STEPS, LIFT_STEPS, LOW_BATTERY_LEVELS, LOW_BATTERY_PERCENT, LiftOff,
    MAX_DPI_STAGES, MouseLink, NagaPresence, Request, SLEEP_SECONDS, ScrollMode, StoreFailure,
    StoredSetting,
};

use super::PageView;
use crate::drawing::{DevicePicture, Drawing, Plate};
use crate::elements::{
    InstrumentStyle, SegmentedControl, SliderRow, ViewCallback, bench, card, column, empty_panel,
    field_label, page, redraw_next_frame, remove_button, row, spacer, stage, status_led,
    switch_row,
};
use crate::model::AppState;
use crate::store;
use crate::theme::{palette, scaled};

const DPI_STEP: u16 = 50;
const SCROLL_MODES: [(ScrollMode, &str); 3] = [
    (ScrollMode::Tactile, "Tactile"),
    (ScrollMode::FreeSpin, "Free spin"),
    (ScrollMode::PrecisionTactile, "Precision"),
];

/// What the segments stand for. The two distances of the last one have a slider each.
#[derive(Clone, Copy, PartialEq)]
enum LiftOffChoice {
    Low,
    Medium,
    High,
    Custom,
}

const LIFT_OFF_CHOICES: [(LiftOffChoice, &str); 4] = [
    (LiftOffChoice::Low, "Low"),
    (LiftOffChoice::Medium, "Medium"),
    (LiftOffChoice::High, "High"),
    (LiftOffChoice::Custom, "Custom"),
];

/// The settings as the page shows them. `None` for what the mouse has not told.
#[derive(Clone, Default, PartialEq)]
struct Shown {
    /// The one to start with, counted from 1, and all of them.
    dpi: Option<(u8, Vec<u16>)>,
    polling_rate: Option<u16>,
    scroll_mode: Option<ScrollMode>,
    scroll_acceleration: Option<bool>,
    smart_reel: Option<bool>,
    sleep_seconds: Option<u16>,
    low_battery_percent: Option<u8>,
    lift_off: Option<LiftOff>,
}

impl Shown {
    fn new(state: &AppState) -> Self {
        let mut shown = Self::default();
        for setting in state.stored_settings() {
            match setting {
                StoredSetting::DpiStages { active, stages } => shown.dpi = Some((active, stages)),
                StoredSetting::PollingRate { hertz } => shown.polling_rate = Some(hertz),
                StoredSetting::ScrollMode { mode } => shown.scroll_mode = Some(mode),
                StoredSetting::ScrollAcceleration { enabled } => {
                    shown.scroll_acceleration = Some(enabled);
                }
                StoredSetting::SmartReel { enabled } => shown.smart_reel = Some(enabled),
                StoredSetting::SleepAfter { seconds } => shown.sleep_seconds = Some(seconds),
                StoredSetting::LowBattery { percent } => shown.low_battery_percent = Some(percent),
                StoredSetting::LiftOff { distance } => shown.lift_off = Some(distance),
            }
        }
        shown
    }

    /// The two distances that show, or those to start with.
    fn separate_lift_off(&self) -> LiftOff {
        match self.lift_off {
            Some(separate @ LiftOff::Separate { .. }) => separate,
            _ => LiftOff::SEPARATE,
        }
    }
}

pub struct Performance {
    store: Entity<AppState>,
    /// One for each stage that there can be.
    stage_fields: [Entity<InputState>; MAX_DPI_STAGES],
    sleep_minutes: Entity<SliderState>,
    low_battery: Entity<SliderState>,
    lift: Entity<SliderState>,
    landing: Entity<SliderState>,
}

/// The nearest value that the page offers.
fn nearest_dpi(entered: u32) -> u16 {
    let step = u32::from(DPI_STEP);
    let rounded = entered.saturating_add(step / 2) / step * step;
    let rounded = u16::try_from(rounded).unwrap_or(u16::MAX);
    rounded.clamp(*DPI_RANGE.start(), *DPI_RANGE.end())
}

/// Those that the mouse takes over its present connection.
fn polling_rates(state: &AppState) -> &'static [u16] {
    state.naga.presence.polling_rates(state.dock.is_some())
}

/// For a rate that was set over another connection. No save can store it over this one.
fn waiting_rate_note(state: &AppState) -> Option<String> {
    let mut waiting = state.naga.waiting.iter();
    let hertz = waiting.find_map(|waiting| match waiting.setting {
        StoredSetting::PollingRate { hertz } => Some(hertz),
        _ => None,
    })?;
    if polling_rates(state).contains(&hertz) {
        return None;
    }
    let place = match MouseLink::Dongle.polling_rates().contains(&hertz) {
        true => "dongle or dock",
        false => "the dock",
    };
    Some(format!("{hertz} Hz waits for {place}"))
}

/// The stages without the one at `index`. The start stays at the same one, if that is still there.
fn without_stage(active: u8, stages: &[u16], index: usize) -> StoredSetting {
    let mut stages = stages.to_vec();
    stages.remove(index);
    let is_after = usize::from(active) > index + 1;
    let active = if is_after { active - 1 } else { active };
    StoredSetting::DpiStages {
        active: active.min(stages.len() as u8),
        stages,
    }
}

impl Performance {
    pub fn new(store: Entity<AppState>, window: &mut Window, context: &mut Context<Self>) -> Self {
        let stage_fields = std::array::from_fn(|index| {
            let field = context.new(|context| InputState::new(window, context));
            context
                .subscribe_in(
                    &field,
                    window,
                    move |performance: &mut Self, _, event, window, context| {
                        if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                            performance.commit_stage(index, window, context);
                        }
                    },
                )
                .detach();
            field
        });

        // The setting can depend on the one that shows, because the two distances move each other.
        let mut slider = |range: RangeInclusive<f32>,
                          to_setting: fn(f32, Shown) -> StoredSetting| {
            let slider = SliderState::new().min(*range.start()).max(*range.end());
            let slider = context.new(|_| slider.step(1.));
            context
                .subscribe(&slider, move |performance: &mut Self, _, event, context| {
                    if let SliderEvent::Change(value) = event {
                        let shown = Shown::new(performance.store.read(context));
                        performance.store_setting(to_setting(value.start(), shown), context);
                    }
                })
                .detach();
            slider
        };
        let [shortest, longest] =
            [SLEEP_SECONDS.start(), SLEEP_SECONDS.end()].map(|seconds| f32::from(seconds / 60));
        let sleep_minutes = slider(shortest..=longest, |minutes, _| StoredSetting::SleepAfter {
            seconds: minutes as u16 * 60,
        });
        let [lowest, highest] = [LOW_BATTERY_PERCENT.start(), LOW_BATTERY_PERCENT.end()]
            .map(|percent| f32::from(*percent));
        let low_battery = slider(lowest..=highest, |percent, _| StoredSetting::LowBattery {
            percent: percent as u8,
        });
        let steps = |range: RangeInclusive<u8>| f32::from(*range.start())..=f32::from(*range.end());
        let lift = slider(steps(LIFT_STEPS), |lift, shown| StoredSetting::LiftOff {
            distance: shown.separate_lift_off().with_lift(lift as u8),
        });
        let landing = slider(steps(LANDING_STEPS), |landing, shown| {
            StoredSetting::LiftOff {
                distance: shown.separate_lift_off().with_landing(landing as u8),
            }
        });

        context
            .observe_in(&store, window, |performance, _, window, context| {
                performance.follow_settings(window, context);
                context.notify();
            })
            .detach();
        let mut performance = Self {
            store,
            stage_fields,
            sleep_minutes,
            low_battery,
            lift,
            landing,
        };
        performance.follow_settings(window, context);
        redraw_next_frame(context);
        performance
    }

    /// Waits in the daemon for the save.
    fn store_setting(&self, setting: StoredSetting, context: &mut Context<Self>) {
        if !self
            .store
            .read(context)
            .stored_settings()
            .contains(&setting)
        {
            store::request(&self.store, Request::SetStored(setting), context);
        }
    }

    fn follow_settings(&mut self, window: &mut Window, context: &mut Context<Self>) {
        let shown = Shown::new(self.store.read(context));
        let stages = shown.dpi.map_or_else(Vec::new, |(_, stages)| stages);
        for (field, dpi) in self.stage_fields.iter().zip(stages) {
            let text = dpi.to_string();
            if field.read(context).value() != text {
                field.update(context, |field, context| {
                    field.set_value(text, window, context);
                });
            }
        }

        let sleep_minutes = shown.sleep_seconds.map(|seconds| f32::from(seconds) / 60.);
        let low_battery = shown.low_battery_percent.map(f32::from);
        let (lift, landing) = match shown.lift_off {
            Some(LiftOff::Separate { lift, landing }) => (Some(lift), Some(landing)),
            _ => (None, None),
        };
        for (slider, value) in [
            (&self.sleep_minutes, sleep_minutes),
            (&self.low_battery, low_battery),
            (&self.lift, lift.map(f32::from)),
            (&self.landing, landing.map(f32::from)),
        ] {
            if let Some(value) = value
                && slider.read(context).value().start() != value
            {
                slider.update(context, |slider, context| {
                    slider.set_value(value, window, context);
                });
            }
        }
    }

    fn commit_stage(&mut self, index: usize, window: &mut Window, context: &mut Context<Self>) {
        let entered = self.stage_fields[index].read(context).value();
        let entered = entered.trim().parse::<u32>().ok().map(nearest_dpi);
        let shown = Shown::new(self.store.read(context)).dpi;
        if let (Some(dpi), Some((active, mut stages))) = (entered, shown)
            && let Some(stage) = stages.get_mut(index)
        {
            *stage = dpi;
            self.store_setting(StoredSetting::DpiStages { active, stages }, context);
        }
        // The text may have been rounded, or no number at all.
        self.follow_settings(window, context);
    }

    fn stages(&self, state: &AppState, active: u8, stages: &[u16], context: &Context<Self>) -> Div {
        // Until the save, the mouse does not know new stages. Another start leaves them as they are.
        let mouse = state.naga.mouse.as_ref();
        let mut stored = mouse.into_iter().flat_map(|mouse| &mouse.stored);
        let is_stored = stored.any(|setting| {
            matches!(setting, StoredSetting::DpiStages { stages: known, .. } if known == stages)
        });
        let in_use = state.naga.mouse.as_ref().and_then(|mouse| mouse.dpi);
        let in_use = in_use.and_then(|dpi| stages.iter().position(|stage| *stage == dpi));
        let has_choice = stages.len() > 1;

        let pills = stages.iter().enumerate().map(|(index, _)| {
            let is_in_use = is_stored && in_use == Some(index);
            let lamp = div()
                .id(("dpi-use", index))
                .p(scaled(4.))
                .child(status_led(is_in_use.then(palette::rust)))
                .when(is_stored, |lamp| {
                    let stage = index as u8 + 1;
                    lamp.cursor_pointer().on_click(context.callback(
                        move |performance: &mut Self, _, context| {
                            let request = Request::SelectDpiStage { stage };
                            store::request(&performance.store, request, context);
                        },
                    ))
                });
            let is_start = usize::from(active) == index + 1;
            let group = SharedString::from(format!("dpi-stage-{index}"));
            let start = div()
                .id(("dpi-start", index))
                .monospace()
                .text_scaled(9.)
                .child("START");
            let start = match is_start {
                true => start.text_color(palette::ink()),
                false => {
                    let other_start = StoredSetting::DpiStages {
                        active: index as u8 + 1,
                        stages: stages.to_vec(),
                    };
                    start
                        .text_color(transparent_black())
                        .group_hover(group.clone(), |style| style.text_color(palette::mute()))
                        .cursor_pointer()
                        .on_click(context.callback(move |performance: &mut Self, _, context| {
                            performance.store_setting(other_start.clone(), context);
                        }))
                }
            };
            let remaining = without_stage(active, stages, index);
            let remove = remove_button(("dpi-remove", index), "×", 16.).on_click(context.callback(
                move |performance: &mut Self, _, context| {
                    performance.store_setting(remaining.clone(), context);
                },
            ));
            row()
                .group(group)
                .h(scaled(30.))
                .px(scaled(6.))
                .gap(scaled(2.))
                .control_corners()
                .bg(palette::vertical_gradient(
                    palette::panel_2(),
                    palette::panel_1(),
                ))
                .outlined(match is_in_use && has_choice {
                    true => palette::rust(),
                    false => palette::line(),
                })
                .when(has_choice, |pill| pill.child(lamp))
                .child(
                    div().w(scaled(52.)).monospace().child(
                        Input::new(&self.stage_fields[index])
                            .appearance(false)
                            .text_scaled(12.)
                            .h(scaled(20.))
                            .px(scaled(4.)),
                    ),
                )
                .when(has_choice, |pill| pill.child(start).child(remove))
        });
        let added = {
            let next = stages
                .last()
                .map_or(800, |last| nearest_dpi(u32::from(*last) * 2));
            let mut stages = stages.to_vec();
            stages.push(next);
            StoredSetting::DpiStages { active, stages }
        };
        let add = row()
            .id("dpi-add")
            .h(scaled(30.))
            .px(scaled(11.))
            .control_corners()
            .outlined(palette::line())
            .border_dashed()
            .text_color(palette::dim())
            .hover(|style| {
                style
                    .border_color(palette::rust())
                    .text_color(palette::ink())
            })
            .cursor_pointer()
            .on_click(context.callback(move |performance: &mut Self, _, context| {
                performance.store_setting(added.clone(), context);
            }))
            .child("+ stage");
        row()
            .flex_wrap()
            .gap(scaled(7.))
            .children(pills)
            .when(stages.len() < MAX_DPI_STAGES, |stages| stages.child(add))
    }

    /// `is_shown` tells which of the waiting settings the control stands for.
    fn labeled(
        &self,
        state: &AppState,
        label: &'static str,
        control: impl IntoElement,
        is_shown: fn(&StoredSetting) -> bool,
    ) -> AnyElement {
        column()
            .gap(scaled(6.))
            .child(field_label(label))
            .child(control)
            .children(failure_note(state, is_shown))
            .into_any_element()
    }

    fn toggle(
        &self,
        element_id: &'static str,
        label: &'static str,
        is_on: bool,
        to_setting: fn(bool) -> StoredSetting,
        context: &Context<Self>,
    ) -> AnyElement {
        let on_toggle = context.listener(move |performance, enabled: &bool, _, context| {
            performance.store_setting(to_setting(*enabled), context);
        });
        switch_row(element_id, label, is_on, on_toggle).into_any_element()
    }

    fn panel(&self, state: &AppState, context: &Context<Self>) -> Div {
        let shown = Shown::new(state);
        if shown == Shown::default() {
            return empty_panel(match state.naga.presence {
                NagaPresence::Absent => "The mouse is not connected",
                NagaPresence::Asleep | NagaPresence::Online { .. } => "Move the mouse to wake it",
            });
        }

        let dpi = shown.dpi.as_ref().map(|(active, stages)| {
            let stages = self.stages(state, *active, stages, context);
            self.labeled(state, "DPI", stages, |setting| {
                matches!(setting, StoredSetting::DpiStages { .. })
            })
        });
        let polling_rate = shown.polling_rate.map(|hertz| {
            let rates = polling_rates(state).iter();
            let control = SegmentedControl::new(
                "polling-rate",
                rates.map(|hertz| (*hertz, hertz.to_string())),
                hertz,
                context.listener(|performance, hertz: &u16, _, context| {
                    let hertz = *hertz;
                    performance.store_setting(StoredSetting::PollingRate { hertz }, context);
                }),
            );
            let label = "Polling rate, Hz";
            match waiting_rate_note(state) {
                Some(note) => column()
                    .gap(scaled(6.))
                    .child(field_label(label))
                    .when(!polling_rates(state).is_empty(), |rate| rate.child(control))
                    .child(amber_note(note))
                    .into_any_element(),
                None => self.labeled(state, label, control, |setting| {
                    matches!(setting, StoredSetting::PollingRate { .. })
                }),
            }
        });

        let lift_off = shown.lift_off.map(|distance| {
            let choice = match distance {
                LiftOff::Low => LiftOffChoice::Low,
                LiftOff::Medium => LiftOffChoice::Medium,
                LiftOff::High => LiftOffChoice::High,
                LiftOff::Separate { .. } => LiftOffChoice::Custom,
            };
            let choices = SegmentedControl::new(
                "lift-off",
                LIFT_OFF_CHOICES,
                choice,
                context.listener(|performance, choice: &LiftOffChoice, _, context| {
                    let shown = Shown::new(performance.store.read(context));
                    let distance = match choice {
                        LiftOffChoice::Low => LiftOff::Low,
                        LiftOffChoice::Medium => LiftOff::Medium,
                        LiftOffChoice::High => LiftOff::High,
                        LiftOffChoice::Custom => shown.separate_lift_off(),
                    };
                    performance.store_setting(StoredSetting::LiftOff { distance }, context);
                }),
            );
            let mut control = column().gap(scaled(10.)).child(choices);
            if let LiftOff::Separate { lift, landing } = distance {
                let rows = [
                    ("Lift-off", &self.lift, lift),
                    ("Landing", &self.landing, landing),
                ];
                control = control.children(rows.map(|(label, slider, step)| {
                    column()
                        .gap(scaled(4.))
                        .child(field_label(label))
                        .child(SliderRow::with_text(slider, step.to_string()))
                }));
            }
            self.labeled(state, "Lift-off distance", control, |setting| {
                matches!(setting, StoredSetting::LiftOff { .. })
            })
        });

        let mode = shown.scroll_mode.map(|mode| {
            let control = SegmentedControl::new(
                "scroll-mode",
                SCROLL_MODES,
                mode,
                context.listener(|performance, mode: &ScrollMode, _, context| {
                    let mode = *mode;
                    performance.store_setting(StoredSetting::ScrollMode { mode }, context);
                }),
            );
            self.labeled(state, "Wheel", control, |setting| {
                matches!(setting, StoredSetting::ScrollMode { .. })
            })
        });
        let smart_reel = shown.smart_reel.map(|is_on| {
            let to_setting = |enabled| StoredSetting::SmartReel { enabled };
            self.toggle("smart-reel", "Smart-Reel", is_on, to_setting, context)
        });
        let acceleration = shown.scroll_acceleration.map(|is_on| {
            let to_setting = |enabled| StoredSetting::ScrollAcceleration { enabled };
            let label = "Scroll acceleration";
            self.toggle("scroll-acceleration", label, is_on, to_setting, context)
        });

        let sleep = shown.sleep_seconds.map(|seconds| {
            let text = format!("{} min", (f32::from(seconds) / 60.).round());
            let control = SliderRow::with_text(&self.sleep_minutes, text);
            self.labeled(state, "Sleep after", control, |setting| {
                matches!(setting, StoredSetting::SleepAfter { .. })
            })
        });
        let low_battery = shown.low_battery_percent.map(|percent| {
            let control = SliderRow::with_text(&self.low_battery, format!("{percent}%"));
            self.labeled(state, "Low battery, on the mouse", control, |setting| {
                matches!(setting, StoredSetting::LowBattery { .. })
            })
        });
        let desktop_warnings = low_battery.is_some().then(|| {
            let levels = LOW_BATTERY_LEVELS.map(|percent| format!("{percent}%"));
            row()
                .child(field_label("Low battery, on the desktop"))
                .child(spacer())
                .child(div().monospace().child(levels.join("  ")))
                .into_any_element()
        });

        let containers = [
            vec![dpi],
            vec![polling_rate],
            vec![lift_off],
            vec![mode, smart_reel, acceleration],
            vec![sleep],
            vec![low_battery, desktop_warnings],
        ];
        let containers = containers
            .into_iter()
            .map(|controls| controls.into_iter().flatten().collect::<Vec<_>>())
            .filter(|controls| !controls.is_empty())
            .map(|controls| card().children(controls));
        column().gap(scaled(10.)).children(containers)
    }
}

/// Why the last save did not get a setting into the mouse.
fn failure_note(state: &AppState, is_shown: fn(&StoredSetting) -> bool) -> Option<Div> {
    let waiting = state.naga.waiting.iter();
    let failure = waiting
        .filter(|waiting| is_shown(&waiting.setting))
        .find_map(|waiting| waiting.failure)?;
    let reason = match failure {
        StoreFailure::NotOnline => "Not in the mouse yet: it was not in reach",
        StoreFailure::Refused => "The mouse does not take this value",
    };
    Some(amber_note(reason))
}

fn amber_note(text: impl Into<SharedString>) -> Div {
    div().text_color(palette::amber()).child(text.into())
}

impl PageView for Performance {
    fn dismiss(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.follow_settings(window, context);
    }
}

impl Render for Performance {
    fn render(&mut self, _window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let state = self.store.read(context);
        let plate = super::customize::fitted_plate(state).unwrap_or(Plate::Two);
        let drawing = Drawing::NagaTop(plate);
        let mouse = DevicePicture::new("performance-mouse", drawing)
            .overlay(drawing.printed_numbers(palette::ink()));
        let stage = stage().child(mouse.upright(495.));

        page(
            bench("performance-bench", palette::line_soft(), None, stage),
            self.panel(state, context),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tartarust_ipc::WaitingSetting;

    #[test]
    fn typed_dpi_values_are_rounded_and_limited() {
        let typed = [0, 99, 810, 824, 825, 50_001, u32::MAX];
        let expected = [100, 100, 800, 800, 850, 50_000, 50_000];
        assert_eq!(typed.map(nearest_dpi), expected);
    }

    #[test]
    fn a_rate_that_the_connection_does_not_take_says_what_it_waits_for() {
        let note = |link, hertz| {
            let mut state = AppState::sample();
            state.naga.presence = NagaPresence::Online { link };
            state.naga.waiting = vec![WaitingSetting {
                setting: StoredSetting::PollingRate { hertz },
                failure: None,
            }];
            waiting_rate_note(&state)
        };
        assert_eq!(note(MouseLink::Dock, 4000), None);
        assert_eq!(note(MouseLink::Dongle, 500), None);
        let for_dock = Some("4000 Hz waits for the dock".to_owned());
        assert_eq!(note(MouseLink::Dongle, 4000), for_dock);
        assert_eq!(note(MouseLink::Cable, 4000), for_dock);
        let for_any = Some("500 Hz waits for dongle or dock".to_owned());
        assert_eq!(note(MouseLink::Cable, 500), for_any);
    }

    #[test]
    fn the_start_stage_stays_when_another_one_goes() {
        let without = |active, index| match without_stage(active, &[400, 800, 1600], index) {
            StoredSetting::DpiStages { active, stages } => (active, stages),
            other => panic!("{other:?}"),
        };
        assert_eq!(without(2, 0), (1, vec![800, 1600]));
        assert_eq!(without(2, 2), (2, vec![400, 800]));
        assert_eq!(without(3, 2), (2, vec![400, 800]), "it was the last one");
        assert_eq!(without(1, 0), (1, vec![800, 1600]));
    }
}
