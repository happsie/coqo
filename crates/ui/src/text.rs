// SPDX-License-Identifier: Apache-2.0

//! Rich text: Markdown rendered with the zen theme (gpui-component's text
//! view, wrapped so views never use it directly).

use std::{path::PathBuf, sync::Arc};

use gpui_kit::component::text::TextView;
use gpui_kit::{
    App, ElementId, ImageSource, IntoElement, Resource, SharedString, SharedUri, Styled as _,
    Window,
};

/// Markdown `source`, selectable. Keep `id` stable across renders so a
/// streaming message re-parses in place instead of starting over.
pub fn markdown(id: impl Into<ElementId>, source: impl Into<SharedString>) -> impl IntoElement {
    TextView::markdown(id, source).selectable(true).w_full()
}

/// Markdown `source` inside a control (a choice, a row that is clicked):
/// [`markdown`] without text selection, so a click on the words is the
/// control's. Links still open.
pub fn markdown_label(
    id: impl Into<ElementId>,
    source: impl Into<SharedString>,
) -> impl IntoElement {
    TextView::markdown(id, source).w_full()
}

type LinkFn = Arc<dyn Fn(&str, &mut Window, &mut App) + Send + Sync>;
type ImageFn = Arc<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>;

/// What a rendered Markdown document asks of its host: where its links go
/// and where its relative images live.
#[derive(Clone, Default)]
pub struct MarkdownHost {
    on_link: Option<LinkFn>,
    image: Option<ImageFn>,
}

impl std::fmt::Debug for MarkdownHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarkdownHost")
            .field("on_link", &self.on_link.is_some())
            .field("image", &self.image.is_some())
            .finish()
    }
}

impl MarkdownHost {
    /// Handle a clicked link's destination instead of opening it as a URL.
    pub fn on_link(
        mut self,
        f: impl Fn(&str, &mut Window, &mut App) + Send + Sync + 'static,
    ) -> Self {
        self.on_link = Some(Arc::new(f));
        self
    }

    /// Map an image's destination to a local file; `None` leaves it to load
    /// as a URL.
    pub fn image_path(
        mut self,
        f: impl Fn(&str) -> Option<PathBuf> + Send + Sync + 'static,
    ) -> Self {
        self.image = Some(Arc::new(f));
        self
    }
}

/// Markdown `source` of a document (a file's preview): [`markdown`] with the
/// host's link and image handling.
pub fn markdown_document(
    id: impl Into<ElementId>,
    source: impl Into<SharedString>,
    host: &MarkdownHost,
) -> impl IntoElement {
    let mut view = TextView::markdown(id, source).selectable(true).w_full();
    if let Some(on_link) = host.on_link.clone() {
        view = view.on_link_click(move |url, _, window, cx| on_link(url, window, cx));
    }
    if let Some(image) = host.image.clone() {
        view = view.image_source(move |uri: &SharedUri| match image(uri.as_ref()) {
            Some(path) => ImageSource::Resource(Resource::Path(path.into())),
            None => uri.clone().into(),
        });
    }
    view
}
