mod color_picker;
mod effect_kind;

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Context, Div, Entity, FontWeight, Window, div};
use gpui_component::slider::{SliderEvent, SliderState};
use tartarust_ipc::Request;

use self::color_picker::ColorPicker;
use self::effect_kind::{CUSTOM_FRAME_LENGTH, EffectKind, FIRST_COLOR, MEDIUM_SPEED, SECOND_COLOR};
use crate::elements::{
    ChoiceGrid, InstrumentStyle, SegmentedControl, SliderRow, bench_stage, column,
    redraw_next_frame, screen_frame, titled_card,
};
use crate::keypad::{Keypad, KeypadMode};
use crate::model::{AppState, Effect, KeyId, Layer, LightingState, Rgb, WaveDirection};
use crate::store;
use crate::theme::{palette, scaled};

const INSPECTOR_WIDTH: f32 = 346.0;

const DURATIONS: [(u8, &str); 3] = [(1, "SHORT"), (MEDIUM_SPEED, "MEDIUM"), (3, "LONG")];
const TWINKLE_SPEEDS: [(u8, &str); 3] = [(1, "FAST"), (MEDIUM_SPEED, "MEDIUM"), (3, "SLOW")];

pub struct Lighting {
    store: Entity<AppState>,
    brightness: Entity<SliderState>,
}

impl Lighting {
    pub fn new(store: Entity<AppState>, window: &mut Window, context: &mut Context<Self>) -> Self {
        let level = store.read(context).profile.lighting.brightness;
        let brightness = context.new(|_| {
            SliderState::new()
                .min(0.)
                .max(255.)
                .step(1.)
                .default_value(f32::from(level))
        });
        context
            .subscribe(
                &brightness,
                |lighting: &mut Self, _, SliderEvent::Change(value), context| {
                    lighting.set_brightness(value.start() as u8, context);
                },
            )
            .detach();
        context
            .observe_in(&store, window, |lighting, _, window, context| {
                lighting.follow_brightness(window, context);
                context.notify();
            })
            .detach();
        redraw_next_frame(context);

        Self { store, brightness }
    }

    fn set_brightness(&mut self, level: u8, context: &mut Context<Self>) {
        if self.store.read(context).profile.lighting.brightness == level {
            return;
        }
        edit_lighting(&self.store, |lighting| lighting.brightness = level, context);
    }

    /// Moves the slider when the brightness changed elsewhere, such as with the profile.
    fn follow_brightness(&mut self, window: &mut Window, context: &mut Context<Self>) {
        let level = self.store.read(context).profile.lighting.brightness;
        if self.brightness.read(context).value().start() as u8 != level {
            self.brightness.update(context, |slider, context| {
                slider.set_value(f32::from(level), window, context);
            });
        }
    }

    fn effect_card(&self, effect: &Effect) -> Div {
        let store = self.store.clone();
        titled_card("Effect").child(
            ChoiceGrid::new(
                "effect-kind",
                EffectKind::ALL.map(|kind| (kind, kind.label())),
                EffectKind::from_effect(effect),
                move |kind, _, app_context| {
                    apply_effect(&store, kind.default_effect(), app_context)
                },
            )
            .weight(FontWeight::MEDIUM),
        )
    }

    fn parameter_cards(&self, effect: &Effect, selected: Option<KeyId>) -> Vec<Div> {
        match effect.clone() {
            Effect::None | Effect::Spectrum => Vec::new(),
            Effect::Static { color } => {
                vec![self.color_card(color, |color| Effect::Static { color })]
            }
            Effect::Breathing { colors } => {
                vec![self.color_list_card(colors, |colors| Effect::Breathing { colors })]
            }
            Effect::Wave { direction } => vec![self.direction_card(direction)],
            Effect::Reactive { speed, color } => vec![
                self.color_card(color, move |color| Effect::Reactive { speed, color }),
                self.speed_card("Duration", DURATIONS, speed, move |speed| {
                    Effect::Reactive { speed, color }
                }),
            ],
            Effect::Starlight { speed, colors } => vec![
                self.color_list_card(colors.clone(), move |colors| Effect::Starlight {
                    speed,
                    colors,
                }),
                self.speed_card("Speed", TWINKLE_SPEEDS, speed, move |speed| {
                    Effect::Starlight {
                        speed,
                        colors: colors.clone(),
                    }
                }),
            ],
            Effect::Custom { frame } => vec![self.key_color_card(frame, selected)],
        }
    }

    fn color_card(&self, color: Rgb, build: impl Fn(Rgb) -> Effect + 'static) -> Div {
        let store = self.store.clone();
        titled_card("Colour").child(ColorPicker::new(0, color, move |picked, app_context| {
            apply_effect(&store, build(picked), app_context);
        }))
    }

    /// For effects that take no, one or two colours. None means random.
    fn color_list_card(
        &self,
        colors: Vec<Rgb>,
        build: impl Fn(Vec<Rgb>) -> Effect + 'static,
    ) -> Div {
        let build = Rc::new(build);
        let color_count = colors.len().min(2);

        let count_control = {
            let (store, build, colors) = (self.store.clone(), build.clone(), colors.clone());
            SegmentedControl::new(
                "color-count",
                [(0, "RANDOM"), (1, "1 COLOUR"), (2, "2 COLOURS")],
                color_count,
                move |&requested, _, app_context| {
                    let resized = [FIRST_COLOR, SECOND_COLOR]
                        .iter()
                        .enumerate()
                        .map(|(slot, &default)| colors.get(slot).copied().unwrap_or(default))
                        .take(requested)
                        .collect();
                    apply_effect(&store, build(resized), app_context);
                },
            )
        };
        let pickers = colors
            .iter()
            .take(color_count)
            .enumerate()
            .map(|(slot, &color)| {
                let (store, build, colors) = (self.store.clone(), build.clone(), colors.clone());
                ColorPicker::new(slot, color, move |picked, app_context| {
                    let mut changed = colors.clone();
                    changed[slot] = picked;
                    apply_effect(&store, build(changed), app_context);
                })
            });

        titled_card("Colours")
            .child(count_control)
            .children(pickers)
    }

    fn direction_card(&self, direction: WaveDirection) -> Div {
        let store = self.store.clone();
        titled_card("Direction").child(SegmentedControl::new(
            "wave-direction",
            [
                (WaveDirection::Left, "LEFT"),
                (WaveDirection::Right, "RIGHT"),
            ],
            direction,
            move |&direction, _, app_context| {
                apply_effect(&store, Effect::Wave { direction }, app_context)
            },
        ))
    }

    fn speed_card(
        &self,
        title: &'static str,
        speeds: [(u8, &'static str); 3],
        speed: u8,
        build: impl Fn(u8) -> Effect + 'static,
    ) -> Div {
        let store = self.store.clone();
        // A config file can hold a speed that no segment stands for.
        let shown = if speeds.iter().any(|&(value, _)| value == speed) {
            speed
        } else {
            MEDIUM_SPEED
        };
        titled_card(title).child(SegmentedControl::new(
            "effect-speed",
            speeds,
            shown,
            move |&speed, _, app_context| apply_effect(&store, build(speed), app_context),
        ))
    }

    fn key_color_card(&self, frame: Vec<Rgb>, selected: Option<KeyId>) -> Div {
        let card = titled_card("Per-key colours");
        let Some(KeyId::Grid(index)) = selected else {
            return card.child(
                div()
                    .monospace()
                    .text_scaled(12.)
                    .text_color(palette::dim())
                    .child("Click a key on the preview to paint its colour."),
            );
        };

        let index = usize::from(index);
        let color = frame.get(index).copied().unwrap_or(FIRST_COLOR);
        let store = self.store.clone();
        card.child(ColorPicker::new(0, color, move |picked, app_context| {
            let mut painted = frame.clone();
            if painted.len() < CUSTOM_FRAME_LENGTH {
                painted.resize(CUSTOM_FRAME_LENGTH, FIRST_COLOR);
            }
            painted[index] = picked;
            apply_effect(&store, Effect::Custom { frame: painted }, app_context);
        }))
    }

    fn brightness_card(&self, brightness: u8) -> Div {
        let percentage = (f32::from(brightness) / 255.0 * 100.0).round();
        titled_card("Brightness").child(SliderRow::with_text(
            &self.brightness,
            format!("{percentage}%"),
        ))
    }

    fn preview(&self, app_context: &App) -> Keypad {
        let state = self.store.read(app_context);
        let store = self.store.clone();
        Keypad::new(
            KeypadMode::Lighting(state.profile.lighting.clone()),
            Layer::Base,
        )
        .thumb_axis_mode(state.profile.thumb_axis_mode)
        .selected(state.selected_key)
        .on_select(Rc::new(move |key_id, _, _, app_context| {
            store.update(app_context, |state, context| {
                state.selected_key = (state.selected_key != Some(key_id)).then_some(key_id);
                context.notify();
            });
        }))
    }
}

fn apply_effect(store: &Entity<AppState>, effect: Effect, app_context: &mut App) {
    edit_lighting(store, |lighting| lighting.effect = effect, app_context);
}

/// Names the profile on screen, because the daemon may have switched to another one.
fn edit_lighting(
    store: &Entity<AppState>,
    edit: impl FnOnce(&mut LightingState),
    app_context: &mut App,
) {
    let request = store.update(app_context, |state, context| {
        edit(&mut state.profile.lighting);
        context.notify();
        Request::SetLighting {
            profile: Some(state.profile.name.clone()),
            lighting: state.profile.lighting.clone(),
        }
    });
    store::submit(store, request, app_context);
}

impl Render for Lighting {
    fn render(&mut self, _window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let state = self.store.read(context);
        let lighting = &state.profile.lighting;
        let inspector = column()
            .flex_none()
            .w(scaled(INSPECTOR_WIDTH))
            .gap(scaled(16.))
            .child(self.effect_card(&lighting.effect))
            .children(self.parameter_cards(&lighting.effect, state.selected_key))
            .child(self.brightness_card(lighting.brightness));

        screen_frame("Pick an effect, dial in your colour, and set how bright the keys glow.")
            .id("lighting")
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(scaled(22.))
                    .child(
                        bench_stage()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .justify_center()
                            .child(self.preview(context)),
                    )
                    .child(inspector),
            )
    }
}
