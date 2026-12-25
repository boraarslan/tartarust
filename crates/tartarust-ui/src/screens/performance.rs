//! What the mouse stores itself. Changes wait for the save, and a chosen DPI stage does not.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, Entity, Window, div};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::slider::{SliderEvent, SliderState};
use tartarust_ipc::{MouseLink, NagaPresence, Request, ScrollMode, StoreFailure, StoredSetting};

use super::PageView;
use crate::drawing::{DevicePicture, Drawing, Plate};
use crate::elements::{
    InstrumentStyle, SegmentedControl, SliderRow, ViewCallback, bench, card, column, empty_panel,
    field_label, page, redraw_next_frame, remove_button, row, stage, status_led, switch_row,
};
use crate::model::AppState;
use crate::store;
use crate::theme::{palette, scaled};

const MOST_STAGES: usize = 5;
const DPI_STEP: u16 = 50;
const LOWEST_DPI: u16 = 100;
const HIGHEST_DPI: u16 = 50_000;
const POLLING_RATES: [(u16, &str); 6] = [
    (125, "125"),
    (500, "500"),
    (1000, "1000"),
    (2000, "2000"),
    (4000, "4000"),
    (8000, "8000"),
];
/// The Mouse Dock Pro has a transceiver for the higher ones.
const HIGHEST_RATE_WITHOUT_DOCK: u16 = 1000;
const SCROLL_MODES: [(ScrollMode, &str); 3] = [
    (ScrollMode::Tactile, "Tactile"),
    (ScrollMode::FreeSpin, "Free spin"),
    (ScrollMode::PrecisionTactile, "Precision"),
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
            }
        }
        shown
    }
}

pub struct Performance {
    store: Entity<AppState>,
    /// One for each stage that there can be.
    stage_fields: [Entity<InputState>; MOST_STAGES],
    sleep_minutes: Entity<SliderState>,
    low_battery: Entity<SliderState>,
}

/// The nearest value that the page offers.
fn nearest_dpi(entered: u32) -> u16 {
    let step = u32::from(DPI_STEP);
    let rounded = entered.saturating_add(step / 2) / step * step;
    let limited = rounded.clamp(LOWEST_DPI.into(), HIGHEST_DPI.into());
    u16::try_from(limited).unwrap_or(HIGHEST_DPI)
}

/// Those that the mouse can use over its connection. A sleeping one uses the dock if there is one.
fn polling_rates(state: &AppState) -> Vec<(u16, &'static str)> {
    let uses_dock = match state.naga.presence {
        NagaPresence::Online { link } => link == MouseLink::Dock,
        NagaPresence::Asleep | NagaPresence::Absent => state.dock.is_some(),
    };
    let is_offered = |(hertz, _): &(u16, _)| uses_dock || *hertz <= HIGHEST_RATE_WITHOUT_DOCK;
    POLLING_RATES.into_iter().filter(is_offered).collect()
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

        let mut slider = |lowest: f32, highest: f32, to_setting: fn(f32) -> StoredSetting| {
            let slider = context.new(|_| SliderState::new().min(lowest).max(highest).step(1.));
            context
                .subscribe(&slider, move |performance: &mut Self, _, event, context| {
                    if let SliderEvent::Change(value) = event {
                        performance.store_setting(to_setting(value.start()), context);
                    }
                })
                .detach();
            slider
        };
        let sleep_minutes = slider(1., 15., |minutes| StoredSetting::SleepAfter {
            seconds: minutes as u16 * 60,
        });
        let low_battery = slider(5., 25., |percent| StoredSetting::LowBattery {
            percent: percent as u8,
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
        for (slider, value) in [
            (&self.sleep_minutes, sleep_minutes),
            (&self.low_battery, low_battery),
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
        // Until the save, the mouse does not know the new stages.
        let is_stored = !state
            .naga
            .waiting
            .iter()
            .any(|waiting| matches!(waiting.setting, StoredSetting::DpiStages { .. }));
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
            let remaining = without_stage(active, stages, index);
            let remove = remove_button(("dpi-remove", index), "×", 16.).on_click(context.callback(
                move |performance: &mut Self, _, context| {
                    performance.store_setting(remaining.clone(), context);
                },
            ));
            row()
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
                    div().w(scaled(56.)).monospace().child(
                        Input::new(&self.stage_fields[index])
                            .appearance(false)
                            .text_scaled(12.)
                            .h(scaled(20.))
                            .px(scaled(4.)),
                    ),
                )
                .when(has_choice, |pill| pill.child(remove))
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
            .when(stages.len() < MOST_STAGES, |stages| stages.child(add))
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
            let control = SegmentedControl::new(
                "polling-rate",
                polling_rates(state),
                hertz,
                context.listener(|performance, hertz: &u16, _, context| {
                    let hertz = *hertz;
                    performance.store_setting(StoredSetting::PollingRate { hertz }, context);
                }),
            );
            self.labeled(state, "Polling rate, Hz", control, |setting| {
                matches!(setting, StoredSetting::PollingRate { .. })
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
            self.labeled(state, "Low battery warning", control, |setting| {
                matches!(setting, StoredSetting::LowBattery { .. })
            })
        });

        let containers = [
            vec![dpi],
            vec![polling_rate],
            vec![mode, smart_reel, acceleration],
            vec![sleep],
            vec![low_battery],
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
    Some(div().text_color(palette::amber()).child(reason))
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

    #[test]
    fn typed_dpi_values_are_rounded_and_limited() {
        let typed = [0, 99, 810, 824, 825, 50_001, u32::MAX];
        let expected = [100, 100, 800, 800, 850, 50_000, 50_000];
        assert_eq!(typed.map(nearest_dpi), expected);
    }

    #[test]
    fn only_the_dock_offers_more_than_1000_hertz() {
        let highest = |presence, has_dock: bool| {
            let mut state = AppState::sample();
            state.naga.presence = presence;
            state.dock = state.dock.filter(|_| has_dock);
            polling_rates(&state).last().unwrap().0
        };
        let online = |link| NagaPresence::Online { link };
        assert_eq!(highest(online(MouseLink::Dock), true), 8000);
        assert_eq!(highest(online(MouseLink::Cable), true), 1000);
        assert_eq!(highest(online(MouseLink::Dongle), false), 1000);
        assert_eq!(highest(NagaPresence::Asleep, true), 8000);
        assert_eq!(highest(NagaPresence::Asleep, false), 1000);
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
