mod color_picker;
mod effect_kind;
mod preview;

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Div, Entity, FontWeight, Task, Window, div};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::slider::{SliderEvent, SliderState};
use tartarust_ipc::{Edit, EffectSpeed, LiveLightTarget, RemappedDevice};

use self::color_picker::{ColorPicker, hex_code, parse_hex_code};
use self::effect_kind::{
    EffectKind, EffectMemory, FIRST_COLOR, MEDIUM_SPEED, SECOND_COLOR, colors, speed, with_color,
    with_speed,
};
use self::preview::Light;
use super::{Device, PageView};
use crate::drawing::{DevicePicture, Drawing, PointerHandler, PointerPhase};
use crate::elements::{
    Button, ChoiceGrid, SegmentedControl, SliderRow, ViewCallback, bench, card, column, divider,
    field_label, page, redraw_next_frame, row, spacer, stage, status_led,
};
use crate::model::{AppState, Effect, Rgb, WaveDirection};
use crate::store;
use crate::theme::{palette, scaled};

const DURATIONS: [(u8, &str); 3] = [(1, "Short"), (MEDIUM_SPEED, "Medium"), (3, "Long")];
const TWINKLE_SPEEDS: [(u8, &str); 3] = [(1, "Fast"), (MEDIUM_SPEED, "Medium"), (3, "Slow")];
const FULL: u8 = Effect::FULL_BRIGHTNESS;
/// While the mouse charges, as recorded with a full battery.
const CHARGE_LIGHT: Effect = Effect::Static {
    color: Rgb::new(0, 255, 0),
};
/// The preview moves with this pause between its frames.
const FRAME_PAUSE: Duration = Duration::from_millis(33);

/// The light of a device: what the settings say, and where they leave it to the mouse or the dock, what
/// that has stored.
#[derive(Clone)]
struct Setting {
    /// `None` if the device was not in reach yet.
    effect: Option<Effect>,
    brightness: Option<u8>,
    /// The settings say something about it.
    is_own: bool,
    /// The device shows [`CHARGE_LIGHT`] with this brightness instead.
    charge_brightness: Option<u8>,
}

impl Setting {
    fn of(state: &AppState, device: Device) -> Self {
        let mouse = state.naga.mouse.as_ref();
        let (own, stored) = match device {
            Device::Tartarus => {
                let lighting = &state.profile().lighting;
                return Setting {
                    effect: Some(lighting.effect.clone()),
                    brightness: Some(lighting.brightness),
                    is_own: true,
                    charge_brightness: None,
                };
            }
            Device::Naga => (
                &state.naga_profile().lighting,
                mouse.map(|mouse| &mouse.stored_light),
            ),
            Device::Dock => (
                &state.config.dock,
                state.dock.as_ref().map(|dock| &dock.stored_light),
            ),
        };
        Setting {
            effect: own.effect.clone().or_else(|| stored?.effect.clone()),
            brightness: own.brightness.or_else(|| stored?.brightness),
            is_own: !own.is_empty(),
            charge_brightness: stored
                .filter(|_| state.shows_charge())
                .map(|stored| stored.brightness.unwrap_or(FULL)),
        }
    }

    /// Picking an effect for an unknown brightness sets the full one.
    fn shown_brightness(&self) -> u8 {
        self.brightness.unwrap_or(FULL)
    }

    /// What the device shows now.
    fn light(&self, seconds: f32) -> Light<'_> {
        let (effect, brightness) = match self.charge_brightness {
            Some(brightness) => (&CHARGE_LIGHT, brightness),
            None => (
                self.effect.as_ref().unwrap_or(&Effect::None),
                self.shown_brightness(),
            ),
        };
        Light {
            effect,
            brightness: f32::from(brightness) / f32::from(FULL),
            seconds,
        }
    }
}

pub struct Lighting {
    store: Entity<AppState>,
    device: Device,
    /// The preview moves since then.
    opened: Instant,
    brightness: Entity<SliderState>,
    speed: Entity<SliderState>,
    /// The colours of the open effect as text.
    color_fields: [Entity<InputState>; 2],
    last_effects: EffectMemory,
    /// Draws the next frame of the preview, unless it is dropped before.
    next_frame: Option<Task<()>>,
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

        let [slowest, normal, fastest] = [
            EffectSpeed::SLOWEST,
            EffectSpeed::default(),
            EffectSpeed::FASTEST,
        ]
        .map(|speed| f32::from(u8::from(speed)));
        let speed = context.new(|_| {
            SliderState::new()
                .min(slowest)
                .max(fastest)
                .step(1.)
                .default_value(normal)
        });
        context
            .subscribe(&speed, |lighting: &mut Self, _, event, context| {
                if let SliderEvent::Change(value) = event {
                    lighting.set_speed(value.start() as u8, context);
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
        context
            .observe_window_activation(window, |_, _, context| context.notify())
            .detach();
        redraw_next_frame(context);

        let mut lighting = Self {
            store,
            device,
            opened: Instant::now(),
            brightness,
            speed,
            color_fields,
            last_effects: EffectMemory::default(),
            next_frame: None,
        };
        lighting.follow_settings(window, context);
        lighting
    }

    fn setting(&self, app_context: &App) -> Setting {
        Setting::of(self.store.read(app_context), self.device)
    }

    fn pick_effect(&mut self, kind: EffectKind, app_context: &mut App) {
        let setting = self.setting(app_context);
        let state = self.store.read(app_context);
        let device = match self.device {
            Device::Tartarus => Some(RemappedDevice::Tartarus),
            Device::Naga => Some(RemappedDevice::Naga),
            Device::Dock => None,
        };
        let profile = device.map(|device| state.view(device).opened_profile.clone());
        let effect = self.last_effects.pick(profile, setting.effect, kind);
        let needed_brightness = effect.needed_brightness(setting.brightness);
        self.set_effect(Some(effect), app_context);
        if let Some(brightness) = needed_brightness {
            self.set_brightness(brightness, app_context);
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

    fn set_speed(&self, picked: u8, app_context: &mut App) {
        let effect = self.setting(app_context).effect;
        if let (Some(effect), Ok(picked)) = (effect, EffectSpeed::try_from(picked))
            && speed(&effect).is_some_and(|speed| speed != picked)
        {
            self.set_effect(Some(with_speed(effect, picked)), app_context);
        }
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

    /// Moves the sliders and fills the fields after a change that was made elsewhere.
    fn follow_settings(&mut self, window: &mut Window, context: &mut Context<Self>) {
        let setting = self.setting(context);
        let speed = setting.effect.as_ref().and_then(speed).unwrap_or_default();
        for (slider, value) in [
            (&self.brightness, setting.shown_brightness()),
            (&self.speed, speed.into()),
        ] {
            if slider.read(context).value().start() as u8 != value {
                slider.update(context, |slider, context| {
                    slider.set_value(f32::from(value), window, context);
                });
            }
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
        let (Effect::Breathing { colors, .. } | Effect::Starlight { colors, .. }) = effect else {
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
                if let Effect::Breathing { colors, .. } | Effect::Starlight { colors, .. } =
                    &mut effect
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

    /// The direction or the duration.
    fn motion(&self, effect: &Effect, context: &Context<Self>) -> Option<AnyElement> {
        let (speeds, speed) = match effect {
            Effect::Wave { direction, speed } => {
                let speed = *speed;
                let control = SegmentedControl::new(
                    "wave-direction",
                    [
                        (WaveDirection::Left, "Left"),
                        (WaveDirection::Right, "Right"),
                    ],
                    *direction,
                    context.listener(move |lighting, direction: &WaveDirection, _, context| {
                        let direction = *direction;
                        lighting.set_effect(Some(Effect::Wave { direction, speed }), context);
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
                lighting.pick_effect(*kind, context);
            }),
        )
        .weight(FontWeight::MEDIUM);

        let mut sections: Vec<AnyElement> = Vec::new();
        if setting.charge_brightness.is_some() {
            let charging = row()
                .gap(scaled(8.))
                .child(status_led(Some(palette::live())))
                .child("Charging");
            sections.push(charging.into_any_element());
        }
        sections.push(kinds.into_any_element());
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
            sections.extend(speed(effect).map(|speed| {
                let factor = (speed.factor() * 10.).round() / 10.;
                column()
                    .gap(scaled(5.))
                    .child(field_label("Speed"))
                    .child(SliderRow::with_text(&self.speed, format!("{factor}×")))
                    .into_any_element()
            }));
        }
        let percent = f32::from(setting.shown_brightness()) / f32::from(FULL) * 100.;
        let percent = format!("{percent:.0}%");
        sections.push(
            column()
                .gap(scaled(5.))
                .child(field_label("Brightness"))
                .child(SliderRow::with_text(&self.brightness, percent))
                .into_any_element(),
        );
        if self.device != Device::Tartarus && setting.is_own {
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

    fn preview(&self, setting: &Setting, light: &Light, app_context: &App) -> Div {
        match self.device {
            Device::Tartarus => {
                let picture = DevicePicture::new("light-preview", Drawing::TartarusTop)
                    .lamps(preview::keypad(light));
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
                stage().child(picture.upright(555.))
            }
            Device::Naga => {
                let [top, side] = preview::MOUSE_DRAWINGS;
                let picture = |element_id: &'static str, drawing| {
                    DevicePicture::new(element_id, drawing).lamps(preview::mouse(drawing, light))
                };
                let side = div()
                    .flex_1()
                    .min_w_0()
                    .max_w(scaled(570.))
                    .h_full()
                    .child(picture("light-side", side));
                stage()
                    .child(picture("light-top", top).upright(495.))
                    .child(side)
            }
            Device::Dock => stage().child(dock_picture(light)),
        }
    }
}

fn dock_picture(light: &Light) -> Div {
    DevicePicture::new("dock", Drawing::DockTop)
        .ring(preview::dock(light))
        .upright(450.)
}

/// The dock with its light at rest, for other pages. A breath is at its height then.
pub fn dock_preview(state: &AppState) -> Div {
    let setting = Setting::of(state, Device::Dock);
    let speed = setting.effect.as_ref().and_then(speed).unwrap_or_default();
    dock_picture(&setting.light(preview::BREATH_SECONDS / 2. / speed.factor()))
}

impl PageView for Lighting {
    fn dismiss(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.follow_settings(window, context);
    }
}

impl Render for Lighting {
    fn render(&mut self, window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let setting = self.setting(context);
        let light = setting.light(self.opened.elapsed().as_secs_f32());
        // Nobody looks at a window in the background, and it would cost time while a game runs.
        let is_watched = window.is_window_active() && self.store.read(context).is_editable();
        self.next_frame = (light.is_moving() && is_watched).then(|| {
            context.spawn(async |lighting, context| {
                context.background_executor().timer(FRAME_PAUSE).await;
                let _ = lighting.update(context, |_, context| context.notify());
            })
        });
        page(
            bench(
                "lighting-bench",
                palette::line_soft(),
                None,
                self.preview(&setting, &light, context),
            ),
            self.panel(&setting, context),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tartarust_ipc::{MouseLink, NagaPresence};

    /// The mouse of the sample has stored a dark light, as the user's has.
    #[test]
    fn what_the_settings_leave_open_is_what_the_device_has_stored() {
        let mut state = AppState::sample();
        let profile = state.view(RemappedDevice::Naga).opened_profile.clone();
        let lighting = &mut state
            .config
            .naga
            .profiles
            .get_mut(&profile)
            .unwrap()
            .lighting;
        lighting.effect = None;
        lighting.brightness = None;
        let setting = Setting::of(&state, Device::Naga);
        assert_eq!(setting.effect, Some(Effect::default()));
        assert_eq!((setting.shown_brightness(), setting.is_own), (0, false));

        let lighting = &mut state
            .config
            .naga
            .profiles
            .get_mut(&profile)
            .unwrap()
            .lighting;
        lighting.effect = Some(Effect::None);
        let setting = Setting::of(&state, Device::Naga);
        assert_eq!(setting.effect, Some(Effect::None));
        assert_eq!((setting.shown_brightness(), setting.is_own), (0, true));

        // What each has stored counts for the charge, and the mouse has stored a dark light.
        state.naga.mouse.as_mut().unwrap().is_charging = true;
        let light = |state: &AppState, device| {
            let setting = Setting::of(state, device);
            let light = setting.light(0.);
            (light.effect == &CHARGE_LIGHT, light.brightness)
        };
        assert_eq!(light(&state, Device::Naga), (true, 0.));
        assert_eq!(light(&state, Device::Dock), (true, 1.));
        state.naga.presence = NagaPresence::Online {
            link: MouseLink::Cable,
        };
        assert!(!light(&state, Device::Naga).0, "not on its cable");

        state.dock = None;
        state.config.dock = Default::default();
        let unknown = Setting::of(&state, Device::Dock);
        assert_eq!((unknown.effect, unknown.brightness), (None, None));
    }
}
