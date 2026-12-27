//! Blitz embedding: one native window rendering the merged book page.
//!
//! Blitz does not execute JavaScript. The generated page is static HTML/CSS,
//! and resources are resolved through a local-only provider so a book cannot
//! trigger network requests. The host also owns the always-visible viewport
//! scrollbar, keyboard scrolling, and middle-button autoscroll because Blitz
//! only draws transient overlay scrollbars for non-viewport scroll containers.

use std::fs;
use std::sync::Arc;
use std::task::{Context as TaskContext, Waker};
use std::time::Instant;

use anyhow::{Context, Result, anyhow};
use anyrender_vello::VelloWindowRenderer;
use blitz_dom::{
    BaseDocument, DocGuard, DocGuardMut, Document, DocumentConfig, EventDriver, NoopEventHandler,
    ScrollBehavior, UserAgentStylesheet,
};
use blitz_html::HtmlDocument;
use blitz_shell::{
    BlitzApplication, BlitzShellEvent, BlitzShellProxy, WindowConfig, create_default_event_loop,
};
use blitz_traits::events::{BlitzKeyEvent, MouseEventButton, UiEvent, UiEventData};
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use blitz_traits::node_id::NodeId;
use blitz_traits::time::Timestamp;
use keyboard_types::{Key, NamedKey};
use winit::dpi::LogicalSize;
use winit::window::WindowAttributes;

use crate::positions::PositionStore;
use crate::reader::Session;

const INITIAL_WIDTH: f64 = 1120.0;
const INITIAL_HEIGHT: f64 = 780.0;
const MIN_WIDTH: f64 = 560.0;
const MIN_HEIGHT: f64 = 400.0;
const SCROLLBAR_WIDTH: f64 = 12.0;
const MIN_THUMB_HEIGHT: f64 = 32.0;
const AUTOSCROLL_DEADZONE: f64 = 4.0;
const AUTOSCROLL_SPEED_PER_PIXEL: f64 = 1.8;

/// Render a prepared session in a native Blitz window.
pub fn run(session: Session) -> Result<()> {
    let html = fs::read_to_string(session.page_path())
        .with_context(|| format!("reading generated page {}", session.page_path().display()))?;

    let event_loop = create_default_event_loop();
    let (proxy, receiver) = BlitzShellProxy::new(event_loop.create_proxy());
    let mut application = BlitzApplication::new(proxy.clone(), receiver);

    let document = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            base_url: Some(session.entry_url().to_string()),
            ua_stylesheets: vec![UserAgentStylesheet::default_sheet()],
            net_provider: Some(Arc::new(LocalNetProvider)),
            ..Default::default()
        },
    );
    let document = ReaderDocument::new(document, proxy, session.position_key().to_string());

    let renderer = VelloWindowRenderer::new();
    let attributes = WindowAttributes::default()
        .with_title(session.window_title())
        .with_surface_size(LogicalSize::new(INITIAL_WIDTH, INITIAL_HEIGHT))
        .with_min_surface_size(LogicalSize::new(MIN_WIDTH, MIN_HEIGHT));
    let window = WindowConfig::with_attributes(Box::new(document), renderer, attributes);
    application.add_window(window);

    event_loop
        .run_app(Box::new(application))
        .map_err(|error| anyhow!("running the reader window: {error}"))
}

struct ReaderDocument {
    inner: HtmlDocument,
    proxy: BlitzShellProxy,
    thumb_id: Option<NodeId>,
    indicator_id: Option<NodeId>,
    scrollbar: ScrollbarState,
    autoscroll: Option<AutoscrollState>,
    last_autoscroll_tick: Instant,
    positions: PositionStore,
    position_key: String,
    restore_scroll_y: Option<f64>,
}

#[derive(Default)]
struct ScrollbarState {
    thumb_top: f64,
    thumb_height: f64,
    track_height: f64,
    max_scroll: f64,
    drag_grab: Option<f64>,
}

struct AutoscrollState {
    anchor_x: f64,
    anchor_y: f64,
    pointer_x: f64,
    pointer_y: f64,
}

impl ReaderDocument {
    fn new(inner: HtmlDocument, proxy: BlitzShellProxy, position_key: String) -> Self {
        let thumb_id = inner.get_element_by_id("newepub-scrollbar-thumb");
        let indicator_id = inner.get_element_by_id("newepub-autoscroll-indicator");
        let positions = PositionStore::load();
        let restore_scroll_y = Some(positions.scroll_y(&position_key));
        Self {
            inner,
            proxy,
            thumb_id,
            indicator_id,
            scrollbar: ScrollbarState::default(),
            autoscroll: None,
            last_autoscroll_tick: Instant::now(),
            positions,
            position_key,
            restore_scroll_y,
        }
    }

    fn request_redraw(&self) {
        self.proxy.send_event(BlitzShellEvent::RequestRedraw {
            doc_id: self.inner.id(),
        });
    }

    fn update_scrollbar(&mut self) {
        let Some(thumb_id) = self.thumb_id else {
            return;
        };

        let (track_height, max_scroll, scroll_y) = {
            let doc: &BaseDocument = &self.inner;
            let viewport_height = f64::from(doc.viewport().logical_size().1);
            let root = doc.root_element();
            let content_height =
                f64::from(root.final_layout().size.height.max(root.scroll_height()));
            let max_scroll = (content_height - viewport_height).max(0.0);
            (viewport_height, max_scroll, doc.viewport_scroll().y)
        };

        if track_height <= 0.0 {
            return;
        }

        let thumb_height = if max_scroll <= 0.0 {
            track_height
        } else {
            (track_height * track_height / (track_height + max_scroll))
                .clamp(MIN_THUMB_HEIGHT.min(track_height), track_height)
        };
        let track_play = (track_height - thumb_height).max(0.0);
        let thumb_top = if max_scroll > 0.0 {
            (scroll_y.clamp(0.0, max_scroll) / max_scroll) * track_play
        } else {
            0.0
        };

        self.scrollbar.track_height = track_height;
        self.scrollbar.max_scroll = max_scroll;

        let changed = (self.scrollbar.thumb_top - thumb_top).abs() > 0.05
            || (self.scrollbar.thumb_height - thumb_height).abs() > 0.05;
        self.scrollbar.thumb_top = thumb_top;
        self.scrollbar.thumb_height = thumb_height;

        if changed {
            let top = format!("{thumb_top:.2}px");
            let height = format!("{thumb_height:.2}px");
            let doc: &mut BaseDocument = &mut self.inner;
            doc.set_style_property(thumb_id, "top", &top);
            doc.set_style_property(thumb_id, "height", &height);
            self.request_redraw();
        }
    }

    fn begin_scrollbar_drag(&mut self, x: f64, y: f64) -> bool {
        let viewport_width = {
            let doc: &BaseDocument = &self.inner;
            f64::from(doc.viewport().logical_size().0)
        };
        if x < viewport_width - SCROLLBAR_WIDTH || self.scrollbar.track_height <= 0.0 {
            return false;
        }
        if y < 0.0 || y > self.scrollbar.track_height {
            return false;
        }

        let grab = if y >= self.scrollbar.thumb_top
            && y <= self.scrollbar.thumb_top + self.scrollbar.thumb_height
        {
            y - self.scrollbar.thumb_top
        } else {
            self.scrollbar.thumb_height / 2.0
        };
        self.scrollbar.drag_grab = Some(grab);
        self.scroll_to_thumb_top(y - grab);
        true
    }

    fn drag_scrollbar(&mut self, y: f64) -> bool {
        let Some(grab) = self.scrollbar.drag_grab else {
            return false;
        };
        self.scroll_to_thumb_top(y - grab);
        true
    }

    fn scroll_to_thumb_top(&mut self, thumb_top: f64) {
        let track_play = self.scrollbar.track_height - self.scrollbar.thumb_height;
        if track_play <= 0.0 || self.scrollbar.max_scroll <= 0.0 {
            return;
        }
        let fraction = (thumb_top / track_play).clamp(0.0, 1.0);
        let target = fraction * self.scrollbar.max_scroll;
        let scroll_x = self.inner.viewport_scroll().x;
        self.scroll_viewport_to(scroll_x, target);
        self.update_scrollbar();
    }

    fn scroll_viewport_to(&mut self, x: f64, y: f64) {
        let root_id = self.inner.root_element().id;
        let doc: &mut BaseDocument = &mut self.inner;
        doc.scroll_to(root_id, x, y, ScrollBehavior::Instant);
    }

    fn max_viewport_scroll(&self) -> (f64, f64) {
        let doc: &BaseDocument = &self.inner;
        let viewport = doc.viewport().logical_size();
        let root = doc.root_element();
        let content_width = f64::from(root.final_layout().size.width.max(root.scroll_width()));
        let content_height = f64::from(root.final_layout().size.height.max(root.scroll_height()));
        (
            (content_width - f64::from(viewport.0)).max(0.0),
            (content_height - f64::from(viewport.1)).max(0.0),
        )
    }

    fn handle_scroll_key(&mut self, key: &BlitzKeyEvent) -> bool {
        let Key::Named(named) = key.key else {
            return false;
        };
        match named {
            NamedKey::PageDown | NamedKey::PageUp => {
                let page = f64::from(self.inner.viewport().logical_size().1) * 0.88;
                let direction = if named == NamedKey::PageDown {
                    1.0
                } else {
                    -1.0
                };
                let current = self.inner.viewport_scroll();
                self.scroll_viewport_to(current.x, current.y + direction * page.max(48.0));
                self.update_scrollbar();
                true
            }
            NamedKey::Home | NamedKey::End => {
                let current = self.inner.viewport_scroll();
                let y = if named == NamedKey::Home {
                    0.0
                } else {
                    self.max_viewport_scroll().1
                };
                self.scroll_viewport_to(current.x, y);
                self.update_scrollbar();
                true
            }
            NamedKey::Escape if self.autoscroll.is_some() => {
                self.stop_autoscroll();
                true
            }
            _ => false,
        }
    }

    fn start_autoscroll(&mut self, x: f64, y: f64) {
        self.autoscroll = Some(AutoscrollState {
            anchor_x: x,
            anchor_y: y,
            pointer_x: x,
            pointer_y: y,
        });
        self.last_autoscroll_tick = Instant::now();
        if let Some(indicator_id) = self.indicator_id {
            let left = format!("{x:.1}px");
            let top = format!("{y:.1}px");
            let doc: &mut BaseDocument = &mut self.inner;
            doc.set_style_property(indicator_id, "left", &left);
            doc.set_style_property(indicator_id, "top", &top);
            doc.set_style_property(indicator_id, "display", "block");
        }
        self.request_redraw();
    }

    fn stop_autoscroll(&mut self) {
        if self.autoscroll.take().is_none() {
            return;
        }
        if let Some(indicator_id) = self.indicator_id {
            let doc: &mut BaseDocument = &mut self.inner;
            doc.set_style_property(indicator_id, "display", "none");
        }
        self.request_redraw();
    }

    fn update_autoscroll_pointer(&mut self, x: f64, y: f64) {
        if let Some(state) = &mut self.autoscroll {
            state.pointer_x = x;
            state.pointer_y = y;
            self.request_redraw();
        }
    }

    fn apply_autoscroll(&mut self) {
        let Some(state) = &self.autoscroll else {
            return;
        };
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_autoscroll_tick)
            .as_secs_f64()
            .clamp(0.0, 0.05);
        self.last_autoscroll_tick = now;
        if dt <= 0.0 {
            return;
        }

        let axis_velocity = |delta: f64| {
            let excess = delta.abs() - AUTOSCROLL_DEADZONE;
            if excess <= 0.0 {
                0.0
            } else {
                delta.signum() * excess * AUTOSCROLL_SPEED_PER_PIXEL
            }
        };
        let scroll_x = axis_velocity(state.pointer_x - state.anchor_x) * dt;
        let scroll_y = axis_velocity(state.pointer_y - state.anchor_y) * dt;
        if scroll_x.abs() < 1e-4 && scroll_y.abs() < 1e-4 {
            return;
        }

        let root_id = self.inner.root_element().id;
        let doc: &mut BaseDocument = &mut self.inner;
        doc.scroll_by(root_id, scroll_x, scroll_y, ScrollBehavior::Instant);
    }
}

impl Document for ReaderDocument {
    fn inner(&self) -> DocGuard<'_> {
        DocGuard::Ref(&self.inner)
    }

    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        DocGuardMut::Ref(&mut self.inner)
    }

    fn handle_ui_event(&mut self, event: UiEvent) {
        let handled = match &event.data {
            UiEventData::PointerDown(pointer) => {
                let x = f64::from(pointer.client_x());
                let y = f64::from(pointer.client_y());
                if pointer.button == MouseEventButton::Auxiliary {
                    if self.autoscroll.is_some() {
                        self.stop_autoscroll();
                    } else {
                        self.start_autoscroll(x, y);
                    }
                    true
                } else if self.autoscroll.is_some() {
                    self.stop_autoscroll();
                    true
                } else if pointer.button == MouseEventButton::Main
                    && self.scrollbar.drag_grab.is_none()
                {
                    self.begin_scrollbar_drag(x, y)
                } else {
                    false
                }
            }
            UiEventData::PointerMove(pointer) => {
                let x = f64::from(pointer.client_x());
                let y = f64::from(pointer.client_y());
                if self.scrollbar.drag_grab.is_some() && self.autoscroll.is_none() {
                    self.drag_scrollbar(y)
                } else if self.autoscroll.is_some() {
                    self.update_autoscroll_pointer(x, y);
                    true
                } else {
                    false
                }
            }
            UiEventData::PointerUp(_) => {
                if self.autoscroll.is_some() {
                    // Releasing middle mouse keeps Firefox-style autoscroll active;
                    // any later click or Escape stops it.
                    true
                } else if self.scrollbar.drag_grab.is_some() {
                    self.scrollbar.drag_grab = None;
                    true
                } else {
                    false
                }
            }
            UiEventData::PointerCancel(_) => {
                if self.scrollbar.drag_grab.take().is_some() {
                    true
                } else if self.autoscroll.is_some() {
                    self.stop_autoscroll();
                    true
                } else {
                    false
                }
            }
            UiEventData::KeyDown(key) => self.handle_scroll_key(key),
            _ => false,
        };

        if !handled {
            let doc: &mut BaseDocument = &mut self.inner;
            EventDriver::new(&mut *doc, NoopEventHandler).handle_ui_event(event);
        }

        self.update_scrollbar();
    }

    fn poll(&mut self, task_context: Option<TaskContext>) -> bool {
        let _ = task_context;
        let has_events = {
            let doc: &BaseDocument = &self.inner;
            doc.has_pending_events()
        };
        if !has_events {
            return false;
        }
        let doc: &mut BaseDocument = &mut self.inner;
        EventDriver::new(&mut *doc, NoopEventHandler).flush_pending_events();
        true
    }

    fn resolve_and_settle(&mut self, now: Timestamp, waker: Option<&Waker>) {
        self.apply_autoscroll();

        let mut has_pending_events = {
            let doc: &mut BaseDocument = &mut self.inner;
            doc.resolve_frame(now);
            doc.has_pending_events()
        };

        let mut settle_passes = 0;
        while has_pending_events {
            if settle_passes == 3 {
                if let Some(waker) = waker {
                    waker.wake_by_ref();
                }
                break;
            }
            let changed = self.poll(waker.map(TaskContext::from_waker));
            if !changed && self.inner.has_pending_events() {
                break;
            }
            has_pending_events = {
                let doc: &mut BaseDocument = &mut self.inner;
                doc.resolve_at_frame_time();
                doc.has_pending_events()
            };
            settle_passes += 1;
        }

        if let Some(target) = self.restore_scroll_y.take() {
            let max_scroll = self.max_viewport_scroll().1;
            let target = target.clamp(0.0, max_scroll);
            let current = self.inner.viewport_scroll();
            if (current.y - target).abs() > 0.05 {
                self.scroll_viewport_to(current.x, target);
            }
        }
        self.update_scrollbar();
    }
}

impl Drop for ReaderDocument {
    fn drop(&mut self) {
        if self.restore_scroll_y.is_some() {
            return;
        }
        let scroll_y = self.inner.viewport_scroll().y;
        let _ = self.positions.record(&self.position_key, scroll_y);
    }
}

/// Serves only local book files and `data:` URIs. HTTP(S), forms and other
/// external schemes are rejected.
struct LocalNetProvider;

impl NetProvider for LocalNetProvider {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url;
        match url.scheme() {
            "file" => {
                let path = match url.to_file_path() {
                    Ok(path) => path,
                    Err(()) => {
                        handler.error(url.to_string(), "invalid file URL".to_string());
                        return;
                    }
                };
                match fs::read(&path) {
                    Ok(bytes) => {
                        handler.bytes(url.to_string(), Bytes::from(bytes));
                    }
                    Err(error) => {
                        handler.error(
                            url.to_string(),
                            format!("reading {}: {error}", path.display()),
                        );
                    }
                }
            }
            "data" => match data_url::DataUrl::process(url.as_str()) {
                Ok(data_url) => match data_url.decode_to_vec() {
                    Ok((bytes, _)) => {
                        handler.bytes(url.to_string(), Bytes::from(bytes));
                    }
                    Err(error) => {
                        handler.error(url.to_string(), format!("decoding data URI: {error:?}"));
                    }
                },
                Err(error) => {
                    handler.error(url.to_string(), format!("parsing data URI: {error:?}"));
                }
            },
            _ => {
                handler.error(
                    url.to_string(),
                    format!("blocked scheme `{}`", url.scheme()),
                );
            }
        }
    }
}
