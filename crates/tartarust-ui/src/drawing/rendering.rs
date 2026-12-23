//! Turns SVG into images of exactly the size at which they are shown.

use std::sync::Arc;

use gpui::{App, DevicePixels, Global, RenderImage, Size, SvgSize};

/// More than one page shows at two window sizes, thumbnails included.
const KEPT_BODIES: usize = 24;

struct RenderedBody {
    svg: &'static str,
    size: Size<DevicePixels>,
    image: Arc<RenderImage>,
}

/// The bodies of the drawings. Rendering one takes too long for a frame, so it happens in the
/// background.
#[derive(Default)]
pub struct Bodies {
    /// The most recently used one is the last.
    rendered: Vec<RenderedBody>,
    /// One at a time for each file. While a window is resized, most sizes are never rendered.
    in_progress: Vec<&'static str>,
}

impl Global for Bodies {}

impl Bodies {
    /// Until the size is ready, another size of the same drawing, if there is one. The windows are
    /// drawn again as soon as it is.
    pub fn get(
        svg: &'static str,
        size: Size<DevicePixels>,
        app_context: &mut App,
    ) -> Option<Arc<RenderImage>> {
        let is_free = |bodies: &Bodies| !bodies.in_progress.contains(&svg);
        let bodies = app_context.default_global::<Bodies>();
        let is_wanted = |body: &RenderedBody| body.svg == svg && body.size == size;
        if let Some(index) = bodies.rendered.iter().position(is_wanted) {
            let body = bodies.rendered.remove(index);
            let image = body.image.clone();
            bodies.rendered.push(body);
            return Some(image);
        }

        let stand_in = bodies.rendered.iter().rev().find(|body| body.svg == svg);
        let stand_in = stand_in.map(|body| body.image.clone());
        if is_free(bodies) {
            bodies.in_progress.push(svg);
            Self::render(svg, size, app_context);
        }
        stand_in
    }

    fn render(svg: &'static str, size: Size<DevicePixels>, app_context: &mut App) {
        let renderer = app_context.svg_renderer();
        let rendering = app_context.background_executor().spawn(async move {
            let parsed = renderer.parse_svg(svg.as_bytes())?;
            renderer.render_parsed(&parsed, SvgSize::ExactSize(size))
        });
        app_context
            .spawn(async move |context| {
                let outcome = rendering.await;
                context.update_global(|bodies: &mut Bodies, app_context| {
                    bodies.in_progress.retain(|other| *other != svg);
                    match outcome {
                        Ok(image) => bodies.rendered.push(RenderedBody { svg, size, image }),
                        Err(error) => tracing::error!(%error, "cannot render a drawing"),
                    }
                    let surplus = bodies.rendered.len().saturating_sub(KEPT_BODIES);
                    bodies.rendered.drain(..surplus);
                    app_context.refresh_windows();
                });
            })
            .detach();
    }
}

/// What lies over or under a body and changes with the settings. Rendered at once, because it has to
/// change together with them; its text and its few shapes take a few milliseconds.
#[derive(Default)]
pub struct Layer {
    rendered: Option<(String, Size<DevicePixels>, Arc<RenderImage>)>,
}

impl Layer {
    pub fn get(
        &mut self,
        svg: String,
        size: Size<DevicePixels>,
        app_context: &App,
    ) -> Option<Arc<RenderImage>> {
        if let Some((known, known_size, image)) = &self.rendered
            && *known == svg
            && *known_size == size
        {
            return Some(image.clone());
        }

        let renderer = app_context.svg_renderer();
        let outcome = renderer
            .parse_svg(svg.as_bytes())
            .and_then(|parsed| renderer.render_parsed(&parsed, SvgSize::ExactSize(size)));
        match outcome {
            Ok(image) => {
                self.rendered = Some((svg, size, image.clone()));
                Some(image)
            }
            Err(error) => {
                tracing::error!(%error, "cannot render the labels of a drawing");
                None
            }
        }
    }
}
