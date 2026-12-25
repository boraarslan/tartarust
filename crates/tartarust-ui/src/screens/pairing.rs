//! The mice that the dock remembers.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, Entity, Window, div};
use tartarust_ipc::{MouseProduct, PairedMouse, Pairing, Request};

use super::PageView;
use super::lighting::dock_preview;
use crate::elements::{
    Button, InstrumentStyle, ViewCallback, bench, card, column, empty_panel, page, remove_button,
    row, spacer, stage, status_led,
};
use crate::model::AppState;
use crate::store;
use crate::theme::{palette, scaled};

const SLOT_HEIGHT: f32 = 44.0;

pub struct PairingPage {
    store: Entity<AppState>,
    /// The mouse whose removal has to be confirmed. The dock forgets it at once.
    removed: Option<MouseProduct>,
}

fn outcome(pairing: Pairing) -> Option<&'static str> {
    match pairing {
        Pairing::Idle
        | Pairing::Searching
        | Pairing::Connecting { .. }
        | Pairing::Paired { .. } => None,
        Pairing::NotFound => Some("No mouse in pairing mode found"),
        Pairing::Failed { .. } => Some("The mouse was found, but did not connect"),
    }
}

impl PairingPage {
    pub fn new(store: Entity<AppState>, context: &mut Context<Self>) -> Self {
        context
            .observe(&store, |_, _, context| context.notify())
            .detach();
        Self {
            store,
            removed: None,
        }
    }

    fn request(&mut self, request: Request, context: &mut Context<Self>) {
        self.removed = None;
        store::request(&self.store, request, context);
        context.notify();
    }

    fn paired(
        &self,
        index: usize,
        paired: &PairedMouse,
        state: &AppState,
        context: &Context<Self>,
    ) -> Div {
        let product = paired.product;
        let is_naga = product == MouseProduct::NAGA_V3_PRO;
        let name = match is_naga {
            true => "Naga V3 Pro".into(),
            false => format!("Mouse {product}"),
        };
        let mouse = state.naga.mouse.as_ref();
        let battery = mouse
            .filter(|_| is_naga)
            .and_then(|mouse| mouse.battery_percent);
        let slot = row()
            .gap(scaled(10.))
            .h(scaled(SLOT_HEIGHT))
            .pl(scaled(14.))
            .pr(scaled(10.))
            .control_corners()
            .bg(palette::panel_0())
            .outlined(palette::line())
            .child(status_led(paired.is_linked.then(palette::live)))
            .child(name)
            .child(spacer());
        if self.removed == Some(product) {
            return slot
                .child(
                    Button::quiet(("unpair-keep", index), "Keep").on_click(context.callback(
                        |pairing: &mut Self, _, context| {
                            pairing.removed = None;
                            context.notify();
                        },
                    )),
                )
                .child(
                    Button::danger(("unpair-confirm", index), "Unpair").on_click(context.callback(
                        move |pairing: &mut Self, _, context| {
                            pairing.request(Request::UnpairMouse { mouse: product }, context);
                        },
                    )),
                );
        }
        slot.children(battery.map(|percent| {
            div()
                .monospace()
                .text_scaled(11.)
                .text_color(palette::dim())
                .child(format!("{percent}%"))
        }))
        .child(
            remove_button(("unpair", index), "×", 17.).on_click(context.callback(
                move |pairing: &mut Self, _, context| {
                    pairing.removed = Some(product);
                    context.notify();
                },
            )),
        )
    }

    fn free_slot(&self, index: usize, pairing: Pairing, context: &Context<Self>) -> AnyElement {
        let slot = row()
            .id(("pair", index))
            .justify_center()
            .h(scaled(SLOT_HEIGHT))
            .control_corners()
            .outlined(palette::line())
            .border_dashed()
            .text_color(palette::dim());
        match pairing {
            Pairing::Searching => slot.child("Searching…").into_any_element(),
            Pairing::Connecting { .. } => slot.child("Connecting…").into_any_element(),
            _ => slot
                .cursor_pointer()
                .hover(|style| {
                    style
                        .border_color(palette::rust())
                        .text_color(palette::ink())
                })
                .on_click(context.callback(|pairing: &mut Self, _, context| {
                    pairing.request(Request::PairMouse, context);
                }))
                .child("+ Pair a mouse")
                .into_any_element(),
        }
    }

    fn panel(&self, state: &AppState, context: &Context<Self>) -> Div {
        let Some(dock) = &state.dock else {
            return empty_panel("No dock is plugged in");
        };
        let mut has_free_slot = false;
        let slots = dock.slots.iter().enumerate().filter_map(|(index, slot)| {
            match slot {
                Some(paired) => {
                    let paired = self.paired(index, paired, state, context);
                    Some(paired.into_any_element())
                }
                // One search is enough.
                None if std::mem::replace(&mut has_free_slot, true) => None,
                None => Some(self.free_slot(index, dock.pairing, context)),
            }
        });
        let slots: Vec<AnyElement> = slots.collect();
        card()
            .child(column().gap(scaled(6.)).children(slots))
            .children(
                outcome(dock.pairing)
                    .map(|outcome| div().text_color(palette::amber()).child(outcome)),
            )
    }
}

impl PageView for PairingPage {
    fn dismiss(&mut self, _window: &mut Window, context: &mut Context<Self>) {
        self.removed = None;
        context.notify();
    }
}

impl Render for PairingPage {
    fn render(&mut self, _window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let state = self.store.read(context);
        let stage = stage().child(dock_preview(state));
        page(
            bench("pairing-bench", palette::line_soft(), None, stage),
            self.panel(state, context),
        )
    }
}
