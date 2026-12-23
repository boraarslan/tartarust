mod color_picker;
mod effect_kind;
mod preview;

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Div, Entity, FontWeight, Window, div};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::slider::{SliderEvent, SliderState};
use tartarust_ipc::{Edit, LiveLightTarget, RemappedDevice};

use self::color_picker::{ColorPicker, hex_code, parse_hex_code};
use self::effect_kind::{EffectKind, FIRST_COLOR, MEDIUM_SPEED, SECOND_COLOR, colors, with_color};
use self::preview::Light;
use super::Device;
use crate::drawing::{DevicePicture, Drawing, PointerHandler, PointerPhase};
use crate::elements::{
    Button, ChoiceGrid, SegmentedControl, SliderRow, ViewCallback, bench, card, column, divider,
    field_label, page, redraw_next_frame, row, spacer, stage,
};
use crate::model::{AppState, Effect, Rgb, WaveDirection};
use crate::store;
use crate::theme::{palette, scaled};

const DURATIONS: [(u8, &str); 3] = [(1, "Short"), (MEDIUM_SPEED, "Medium"), (3, "Long")];
const TWINKLE_SPEEDS: [(u8, &str); 3] = [(1, "Fast"), (MEDIUM_SPEED, "Medium"), (3, "Slow")];
const FULL: u8 = 255;

/// What the settings say about a light. The mouse and the dock can leave it to the device.
#[derive(Clone, Default)]
struct Setting {
    effect: Option<Effect>,
    brightness: Option<u8>,
}

pub struct Lighting {
    store: Entity<AppState>,
    device: Device,
    brightness: Entity<SliderState>,
    /// The colours of the open effect as text.
    color_fields: [Entity<InputState>; 2],
}

impl Lighting {
    pub fn new(
        store: Entity<AppState>,
        device: Device,
        window: &mut Window,
        context: &mut Context<Self>,
    ) -> Self {
        let brightness = context.new(|_| {
            SliderState::new()
                .min(0.)
                .max(f32::from(FULL))
                .step(1.)
                .default_value(f32::from(FULL))
        });
        context
            .subscribe(&brightness, |lighting: &mut Self, _, event, context| {
                if let SliderEvent::Change(value) = event {
                    lighting.set_brightness(value.start() as u8, context);
                }
            })
            .detach();

        let color_fields = [0, 1].map(|slot| {
            let field = context.new(|context| InputState::new(window, context));
            context
                .subscribe_in(
                    &field,
                    window,
                    move |lighting: &mut Self, _, event, window, context| {
                        if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                            lighting.commit_color(slot, window, context);
                        }
                    },
                )
                .detach();
            field
        });

        context
            .observe_in(&store, window, |lighting, _, window, context| {
                lighting.follow_settings(window, context);
                context.notify();
            })
            .detach();
        redraw_next_frame(context);

        let mut lighting = Self {
            store,
            device,
            brightness,
            color_fields,
        };
        lighting.follow_settings(window, context);
        lighting
    }

    fn setting(&self, app_context: &App) -> Setting {
        let state = self.store.read(app_context);
        let live = match self.device {
            Device::Tartarus => {
                let lighting = &state.profile().lighting;
                return Setting {
                    effect: Some(lighting.effect.clone()),
                    brightness: Some(lighting.brightness),
                };
            }
            Device::Naga => &state.naga_profile().lighting,
            Device::Dock => &state.config.dock,
        };
        Setting {
            effect: live.effect.clone(),
            brightness: live.brightness,
        }
    }

    /// The light of a custom frame that is selected.
    fn painted(&self, app_context: &App) -> Option<usize> {
        let view = self.store.read(app_context).view(RemappedDevice::Tartarus);
        view.selected.and_then(preview::frame_index)
    }

    fn set_effect(&self, effect: Option<Effect>, app_context: &mut App) {
        let state = self.store.read(app_context);
        let edit = match (self.device, effect) {
            (Device::Tartarus, None) => return,
            (Device::Tartarus, Some(effect)) => Edit::SetEffect {
                profile: state.view(RemappedDevice::Tartarus).opened_profile.clone(),
                effect,
            },
            (Device::Naga | Device::Dock, effect) => Edit::SetLiveEffect {
                target: self.live_target(state),
                effect,
            },
        };
        store::edit(&self.store, edit, app_context);
    }

    fn set_brightness(&self, level: u8, app_context: &mut App) {
        if self.setting(app_context).brightness == Some(level) {
            return;
        }
        let state = self.store.read(app_context);
        let edit = match self.device {
            Device::Tartarus => Edit::SetBrightness {
                profile: state.view(RemappedDevice::Tartarus).opened_profile.clone(),
                brightness: level,
            },
            Device::Naga | Device::Dock => Edit::SetLiveBrightness {
                target: self.live_target(state),
                brightness: Some(level),
            },
        };
        store::edit(&self.store, edit, app_context);
    }

    fn live_target(&self, state: &AppState) -> LiveLightTarget {
        match self.device {
            Device::Dock => LiveLightTarget::Dock,
            Device::Naga | Device::Tartarus => LiveLightTarget::Naga {
                profile: state.view(RemappedDevice::Naga).opened_profile.clone(),
            },
        }
    }

    /// Back to what the device has stored itself.
    fn reset(&mut self, _window: &mut Window, context: &mut Context<Self>) {
        let target = self.live_target(self.store.read(context));
        self.set_effect(None, context);
        let edit = Edit::SetLiveBrightness {
            target,
            brightness: None,
        };
        store::edit(&self.store, edit, context);
    }

    fn pick_color(&self, slot: usize, color: Rgb, app_context: &mut App) {
        let painted = self.painted(app_context);
        if let Some(effect) = self.setting(app_context).effect {
            let effect = with_color(effect, slot, color, painted);
            self.set_effect(Some(effect), app_context);
        }
    }

    fn commit_color(&mut self, slot: usize, window: &mut Window, context: &mut Context<Self>) {
        let entered = parse_hex_code(&self.color_fields[slot].read(context).value());
        let shown = self.shown_colors(context).get(slot).copied();
        match entered {
            Some(color) if Some(color) != shown => self.pick_color(slot, color, context),
            // Broken text goes back to the colour.
            _ => self.follow_settings(window, context),
        }
    }

    fn shown_colors(&self, app_context: &App) -> Vec<Rgb> {
        let effect = self.setting(app_context).effect;
        effect.map_or_else(Vec::new, |effect| {
            colors(&effect, self.painted(app_context))
        })
    }

    /// Moves the slider and fills the fields after a change that was made elsewhere.
    fn follow_settings(&mut self, window: &mut Window, context: &mut Context<Self>) {
        let level = self.setting(context).brightness.unwrap_or(FULL);
        if self.brightness.read(context).value().start() as u8 != level {
            self.brightness.update(context, |slider, context| {
                slider.set_value(f32::from(level), window, context);
            });
        }
        let colors = self.shown_colors(context);
        for (field, color) in self.color_fields.iter().zip(colors) {
            let text = hex_code(color);
            if field.read(context).value() != text {
                field.update(context, |field, context| {
                    field.set_value(text, window, context);
                });
            }
        }
    }

    fn color_picker(&self, slot: usize, color: Rgb, context: &Context<Self>) -> ColorPicker {
        let view = context.entity().downgrade();
        let field = self.color_fields[slot].clone();
        ColorPicker::new(slot, color, field, move |picked, app_context| {
            let _ = view.update(app_context, |lighting, context| {
                lighting.pick_color(slot, picked, context);
            });
        })
    }

    /// `None` of the colours means random ones.
    fn color_count(&self, effect: &Effect, context: &Context<Self>) -> Option<AnyElement> {
        let (Effect::Breathing { colors } | Effect::Starlight { colors, .. }) = effect else {
            return None;
        };
        let count = colors.len().min(2);
        let effect = effect.clone();
        let control = SegmentedControl::new(
            "color-count",
            [(0, "Random"), (1, "1 colour"), (2, "2 colours")],
            count,
            context.listener(move |lighting, requested: &usize, _, context| {
                let mut effect = effect.clone();
                if let Effect::Breathing { colors } | Effect::Starlight { colors, .. } = &mut effect
                {
                    let defaults = [FIRST_COLOR, SECOND_COLOR];
                    colors.truncate(*requested);
                    colors.extend(&defaults[colors.len()..(*requested).max(colors.len())]);
                }
                lighting.set_effect(Some(effect), context);
            }),
        );
        Some(control.into_any_element())
    }

    /// The direction or the speed.
    fn motion(&self, effect: &Effect, context: &Context<Self>) -> Option<AnyElement> {
        let (speeds, speed) = match effect {
            Effect::Wave { direction } => {
                let control = SegmentedControl::new(
                    "wave-direction",
                    [
                        (WaveDirection::Left, "Left"),
                        (WaveDirection::Right, "Right"),
                    ],
                    *direction,
                    context.listener(|lighting, direction: &WaveDirection, _, context| {
                        let direction = *direction;
                        lighting.set_effect(Some(Effect::Wave { direction }), context);
                    }),
                );
                return Some(control.into_any_element());
            }
            Effect::Reactive { speed, .. } => (DURATIONS, *speed),
            Effect::Starlight { speed, .. } => (TWINKLE_SPEEDS, *speed),
            _ => return None,
        };

        // A config file can hold a speed that no segment stands for.
        let is_known = speeds.iter().any(|(value, _)| *value == speed);
        let shown = if is_known { speed } else { MEDIUM_SPEED };
        let effect = effect.clone();
        let control = SegmentedControl::new(
            "effect-speed",
            speeds,
            shown,
            context.listener(move |lighting, picked: &u8, _, context| {
                let mut effect = effect.clone();
                if let Effect::Reactive { speed, .. } | Effect::Starlight { speed, .. } =
                    &mut effect
                {
                    *speed = *picked;
                }
                lighting.set_effect(Some(effect), context);
            }),
        );
        Some(control.into_any_element())
    }

    fn panel(&self, setting: &Setting, context: &Context<Self>) -> Div {
        let kind = setting.effect.as_ref().map(EffectKind::from_effect);
        let kinds = ChoiceGrid::with_optional(
            "effect-kind",
            EffectKind::all_of(self.device)
                .iter()
                .map(|kind| (*kind, kind.label())),
            kind,
            context.listener(|lighting, kind: &EffectKind, _, context| {
                lighting.set_effect(Some(kind.default_effect()), context);
            }),
        )
        .weight(FontWeight::MEDIUM);

        let mut sections: Vec<AnyElement> = vec![kinds.into_any_element()];
        if let Some(effect) = &setting.effect {
            let painted = self.painted(context);
            sections.extend(self.color_count(effect, context));
            let pickers = colors(effect, painted).into_iter().enumerate();
            sections.extend(
                pickers.map(|(slot, color)| {
                    self.color_picker(slot, color, context).into_any_element()
                }),
            );
            if kind == Some(EffectKind::Custom) && painted.is_none() {
                let invitation = div().text_color(palette::mute());
                sections.push(
                    invitation
                        .child("Select a key to colour it")
                        .into_any_element(),
                );
            }
            sections.extend(self.motion(effect, context));
        }
        let percent = setting.brightness.map_or("—".into(), |level| {
            let percent = f32::from(level) / f32::from(FULL) * 100.;
            format!("{percent:.0}%")
        });
        sections.push(
            column()
                .gap(scaled(5.))
                .child(field_label("Brightness"))
                .child(SliderRow::with_text(&self.brightness, percent))
                .into_any_element(),
        );
        let is_live = self.device != Device::Tartarus;
        if is_live && (setting.effect.is_some() || setting.brightness.is_some()) {
            let reset =
                Button::quiet("light-reset", "Reset").on_click(context.callback(Self::reset));
            sections.push(row().child(spacer()).child(reset).into_any_element());
        }

        let mut panel = card();
        for (index, section) in sections.into_iter().enumerate() {
            panel = panel
                .when(index > 0, |panel| panel.child(divider()))
                .child(section);
        }
        panel
    }

    fn paint_handler(&self) -> PointerHandler {
        let store = self.store.clone();
        Rc::new(move |pointer, _, app_context| {
            if pointer.phase == PointerPhase::Pressed {
                store.update(app_context, |state, context| {
                    let view = state.view_mut(RemappedDevice::Tartarus);
                    let is_same = view.selected == Some(pointer.part);
                    view.selected = (!is_same).then_some(pointer.part);
                    context.notify();
                });
            }
        })
    }

    fn preview(&self, setting: &Setting, app_context: &App) -> Div {
        let light = Light {
            effect: setting.effect.as_ref().unwrap_or(&Effect::None),
            brightness: f32::from(setting.brightness.unwrap_or(FULL)) / f32::from(FULL),
        };
        match self.device {
            Device::Tartarus => {
                let drawing = Drawing::TartarusTop;
                let (lights, overlay) = preview::keypad(&light);
                let picture = DevicePicture::new("light-preview", drawing)
                    .lights(lights)
                    .overlay(overlay);
                let is_custom = matches!(setting.effect, Some(Effect::Custom { .. }));
                let view = self.store.read(app_context).view(RemappedDevice::Tartarus);
                let selected = view
                    .selected
                    .filter(|part| preview::frame_index(*part).is_some());
                let picture = match is_custom {
                    true => picture.selected(selected).on_pointer(
                        |part| preview::frame_index(part).is_some(),
                        self.paint_handler(),
                    ),
                    false => picture,
                };
                stage().child(picture.upright(740.))
            }
            Device::Naga => {
                let [top, side] = preview::MOUSE_DRAWINGS;
                let picture = |element_id: &'static str, drawing| {
                    DevicePicture::new(element_id, drawing).overlay(preview::mouse(drawing, &light))
                };
                let side = div()
                    .flex_1()
                    .min_w_0()
                    .max_w(scaled(760.))
                    .h_full()
                    .child(picture("light-side", side));
                stage()
                    .child(picture("light-top", top).upright(660.))
                    .child(side)
            }
            Device::Dock => stage().child(dock_picture(&light)),
        }
    }
}

fn dock_picture(light: &Light) -> Div {
    DevicePicture::new("dock", Drawing::DockTop)
        .lights(preview::dock(light))
        .upright(600.)
}

/// The dock as the settings light it, for other pages.
pub fn dock_preview(state: &AppState) -> Div {
    let dock = &state.config.dock;
    dock_picture(&Light {
        effect: dock.effect.as_ref().unwrap_or(&Effect::None),
        brightness: f32::from(dock.brightness.unwrap_or(FULL)) / f32::from(FULL),
    })
}

impl Render for Lighting {
    fn render(&mut self, _window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let setting = self.setting(context);
        page(
            bench(
                "lighting-bench",
                palette::line_soft(),
                None,
                self.preview(&setting, context),
            ),
            self.panel(&setting, context),
        )
    }
}
