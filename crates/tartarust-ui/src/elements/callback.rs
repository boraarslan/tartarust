use gpui::{App, Context, Window};

pub trait ViewCallback<View> {
    /// `Context::listener` for handlers that ignore the event, so a method can be
    /// passed directly: `context.callback(Self::add_delay)`.
    fn callback<Event: ?Sized>(
        &self,
        handler: impl Fn(&mut View, &mut Window, &mut Context<View>) + 'static,
    ) -> impl Fn(&Event, &mut Window, &mut App) + 'static;
}

impl<View: 'static> ViewCallback<View> for Context<'_, View> {
    fn callback<Event: ?Sized>(
        &self,
        handler: impl Fn(&mut View, &mut Window, &mut Context<View>) + 'static,
    ) -> impl Fn(&Event, &mut Window, &mut App) + 'static {
        let view = self.entity().downgrade();
        move |_, window, app_context| {
            let _ = view.update(app_context, |view, context| handler(view, window, context));
        }
    }
}
