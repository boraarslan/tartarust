use gpui::{
    div, prelude::*, px, rgb, size, App, Application, Bounds, Context, Entity, SharedString,
    Window, WindowBounds, WindowOptions,
};
use gpui_component::input::{Input, InputState};
use gpui_component::Root;

struct HelloWorld {
    text: SharedString,
    input: Entity<InputState>,
}

impl HelloWorld {
    fn new(window: &mut Window, context: &mut Context<Self>) -> Self {
        let input = context.new(|context| {
            InputState::new(window, context).placeholder("gpui-component Input renders here")
        });
        Self {
            text: "World".into(),
            input,
        }
    }
}

impl Render for HelloWorld {
    fn render(&mut self, _window: &mut Window, _context: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .bg(rgb(0x131110))
            .size_full()
            .justify_center()
            .items_center()
            .text_xl()
            .text_color(rgb(0xffffff))
            .font_family("IBM Plex Sans")
            .child(format!("Hello, {}! (GPUI spike)", &self.text))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().size_8().bg(gpui::red()))
                    .child(div().size_8().bg(gpui::green()))
                    .child(div().size_8().bg(gpui::blue()))
                    .child(div().size_8().bg(gpui::yellow()))
                    .child(div().size_8().bg(gpui::black()))
                    .child(div().size_8().bg(gpui::white())),
            )
            .child(
                div()
                    .p_4()
                    .border_1()
                    .border_color(rgb(0xd97706))
                    .rounded_md()
                    .shadow_lg()
                    .text_sm()
                    .child("borders, radius, shadow"),
            )
            .child(
                div()
                    .text_sm()
                    .font_family("TX-02")
                    .child("mono check TX-02: 0O 1lI 0123456789"),
            )
            .child(
                div()
                    .text_sm()
                    .font_family("Berkeley Mono")
                    .child("mono check Berkeley Mono: 0O 1lI 0123456789"),
            )
            .child(div().w(px(420.)).child(Input::new(&self.input)))
    }
}

fn main() {
    Application::new().run(|app_context: &mut App| {
        gpui_component::init(app_context);
        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), app_context);
        app_context.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                app_id: Some("tartarust-ui".into()),
                ..Default::default()
            },
            |window, app_context| {
                let view = app_context.new(|context| HelloWorld::new(window, context));
                app_context.new(|context| Root::new(view, window, context))
            },
        )
        .unwrap();
    });
}
