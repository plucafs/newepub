//! Blitz embedding: one native window rendering the merged book page.
//!
//! Blitz does not execute JavaScript. The generated page is static HTML/CSS,
//! and resources are resolved through a local-only provider so a book cannot
//! trigger network requests. The host also owns the always-visible viewport
//! scrollbar, keyboard scrolling, and middle-button autoscroll because Blitz
//! only draws transient overlay scrollbars for non-viewport scroll containers.

use std::fs;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Waker};
use std::time::Instant;

use anyhow::{Context, Result, anyhow};
use anyrender_vello::VelloWindowRenderer;
use blitz_dom::traversal::TreeTraverser;
use blitz_dom::{
    BaseDocument, DocGuard, DocGuardMut, Document, DocumentConfig, EventDriver, NoopEventHandler,
    ScrollBehavior, UserAgentStylesheet,
};
use blitz_html::HtmlDocument;
use blitz_shell::{
    BlitzApplication, BlitzShellEvent, BlitzShellProxy, WindowConfig, create_default_event_loop,
};
use blitz_traits::events::{BlitzKeyEvent, MouseEventButton, UiEvent, UiEventData};
use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use blitz_traits::node_id::NodeId;
use blitz_traits::time::Timestamp;
use keyboard_types::{Key, Modifiers, NamedKey};
use percent_encoding::percent_decode_str;
use url::Url;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ButtonSource, ElementState, MouseButton, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::window::{WindowAttributes, WindowId};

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
    let history_requests = Arc::new(Mutex::new(Vec::<isize>::new()));

    let pending_navigation = Arc::new(Mutex::new(Vec::<Url>::new()));
    let navigation_provider = Arc::new(ReaderNavigationProvider {
        pending: Arc::clone(&pending_navigation),
    });
    let document = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            base_url: Some(session.entry_url().to_string()),
            ua_stylesheets: vec![UserAgentStylesheet::default_sheet()],
            net_provider: Some(Arc::new(LocalNetProvider)),
            navigation_provider: Some(navigation_provider),
            ..Default::default()
        },
    );
    let chapter_urls = session
        .chapter_urls()
        .iter()
        .filter_map(|url| Url::parse(url).ok())
        .collect();
    let document = ReaderDocument::new(
        document,
        proxy,
        session.position_key().to_string(),
        chapter_urls,
        pending_navigation,
        Arc::clone(&history_requests),
    );

    let renderer = VelloWindowRenderer::new();
    let attributes = WindowAttributes::default()
        .with_title(session.window_title())
        .with_surface_size(LogicalSize::new(INITIAL_WIDTH, INITIAL_HEIGHT))
        .with_min_surface_size(LogicalSize::new(MIN_WIDTH, MIN_HEIGHT));
    let window = WindowConfig::with_attributes(Box::new(document), renderer, attributes);
    application.add_window(window);

    let application = ReaderApplication {
        inner: application,
        history_requests,
    };
    event_loop
        .run_app(Box::new(application))
        .map_err(|error| anyhow!("running the reader window: {error}"))
}

/// Wraps Blitz's application so we can intercept mouse Back/Forward buttons
/// before Blitz's shell collapses them into the auxiliary (middle) button.
struct ReaderApplication {
    inner: BlitzApplication<VelloWindowRenderer>,
    history_requests: Arc<Mutex<Vec<isize>>>,
}

impl ApplicationHandler for ReaderApplication {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.inner.can_create_surfaces(event_loop);
    }

    fn destroy_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.inner.destroy_surfaces(event_loop);
    }

    fn window_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if let WindowEvent::PointerButton {
            state,
            button: ButtonSource::Mouse(button),
            ..
        } = &event
            && matches!(button, MouseButton::Back | MouseButton::Forward)
        {
            if *state == ElementState::Pressed {
                let delta = if *button == MouseButton::Back { -1 } else { 1 };
                self.history_requests
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(delta);
                if let Some(view) = self.inner.windows.get_mut(&window_id) {
                    view.request_redraw();
                }
            }
            return;
        }
        self.inner.window_event(event_loop, window_id, event);
    }

    fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.inner.proxy_wake_up(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.inner.about_to_wait(event_loop);
    }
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
    chapter_urls: Vec<Url>,
    pending_navigation: Arc<Mutex<Vec<Url>>>,
    history_requests: Arc<Mutex<Vec<isize>>>,
    history: Vec<ReadingPosition>,
    history_index: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ReadingPosition {
    x: f64,
    y: f64,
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
    fn new(
        inner: HtmlDocument,
        proxy: BlitzShellProxy,
        position_key: String,
        chapter_urls: Vec<Url>,
        pending_navigation: Arc<Mutex<Vec<Url>>>,
        history_requests: Arc<Mutex<Vec<isize>>>,
    ) -> Self {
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
            chapter_urls,
            pending_navigation,
            history_requests,
            history: Vec::new(),
            history_index: 0,
        }
    }

    fn viewport_position(&self) -> ReadingPosition {
        let scroll = self.inner.viewport_scroll();
        ReadingPosition {
            x: scroll.x,
            y: scroll.y,
        }
    }

    fn flush_navigation(&mut self) -> bool {
        let pending = {
            let mut queue = self
                .pending_navigation
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *queue)
        };
        let mut navigated = false;
        for url in pending {
            navigated |= self.navigate_to_book_url(&url);
        }
        navigated
    }

    fn navigate_to_book_url(&mut self, url: &Url) -> bool {
        let mut base = url.clone();
        let fragment = base.fragment().map(str::to_string);
        base.set_fragment(None);
        let Some(chapter_index) = self
            .chapter_urls
            .iter()
            .position(|chapter_url| *chapter_url == base)
        else {
            return false;
        };

        let section_id = format!("newepub-chapter-{chapter_index}");
        let Some(section_node) = self.inner.get_element_by_id(&section_id) else {
            return false;
        };
        let target_id = fragment
            .filter(|fragment| !fragment.is_empty())
            .and_then(|fragment| {
                let decoded = percent_decode_str(&fragment).decode_utf8_lossy();
                let doc: &BaseDocument = &self.inner;
                TreeTraverser::new_with_root(doc, section_node).find(|&node_id| {
                    doc.get_node(node_id)
                        .and_then(|node| node.attr(blitz_dom::local_name!("id")))
                        .is_some_and(|id| id == decoded)
                })
            })
            .unwrap_or(section_node);

        let before = self.viewport_position();
        let (current_x, target_y) = {
            let doc: &BaseDocument = &self.inner;
            let current = doc.viewport_scroll();
            let Some(rect) = doc.get_client_bounding_rect(target_id) else {
                return false;
            };
            (current.x, (rect.y + current.y).max(0.0))
        };
        self.scroll_viewport_to(current_x, target_y);
        let after = self.viewport_position();
        self.record_navigation(before, after);
        self.update_scrollbar();
        true
    }

    fn record_navigation(&mut self, from: ReadingPosition, to: ReadingPosition) {
        if (from.x - to.x).abs() < 0.5 && (from.y - to.y).abs() < 0.5 {
            return;
        }
        if self.history.is_empty() {
            self.history.push(from);
            self.history_index = 0;
        } else if let Some(current) = self.history.get_mut(self.history_index) {
            *current = from;
        }
        self.history.truncate(self.history_index + 1);
        self.history.push(to);
        self.history_index = self.history.len() - 1;
    }

    fn travel_history(&mut self, delta: isize) -> bool {
        if self.history.is_empty() {
            return false;
        }
        self.stop_autoscroll();
        let target_index = if delta < 0 {
            self.history_index.checked_sub(delta.unsigned_abs())
        } else {
            self.history_index.checked_add(delta as usize)
        };
        let Some(target_index) = target_index.filter(|index| *index < self.history.len()) else {
            return false;
        };

        let current = self.viewport_position();
        if let Some(slot) = self.history.get_mut(self.history_index) {
            *slot = current;
        }
        self.history_index = target_index;
        let target = self.history[target_index];
        self.scroll_viewport_to(target.x, target.y);
        self.update_scrollbar();
        true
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
        let alt = key.modifiers.contains(Modifiers::ALT);
        let Key::Named(named) = &key.key else {
            return false;
        };
        match named {
            NamedKey::ArrowLeft if alt => self.travel_history(-1),
            NamedKey::ArrowRight if alt => self.travel_history(1),
            NamedKey::BrowserBack | NamedKey::GoBack => self.travel_history(-1),
            NamedKey::BrowserForward => self.travel_history(1),
            NamedKey::PageDown | NamedKey::PageUp => {
                let page = f64::from(self.inner.viewport().logical_size().1) * 0.88;
                let direction = if *named == NamedKey::PageDown {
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
                let y = if *named == NamedKey::Home {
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

        self.flush_navigation();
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
        let before_position = self.viewport_position();
        {
            let doc: &mut BaseDocument = &mut self.inner;
            EventDriver::new(&mut *doc, NoopEventHandler).flush_pending_events();
        }
        let navigated = self.flush_navigation();
        if !navigated {
            let after_position = self.viewport_position();
            self.record_navigation(before_position, after_position);
            self.update_scrollbar();
        }
        true
    }

    fn resolve_and_settle(&mut self, now: Timestamp, waker: Option<&Waker>) {
        let history_requests = {
            let mut queue = self
                .history_requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *queue)
        };
        for delta in history_requests {
            self.travel_history(delta);
        }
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
            if self.history.is_empty() {
                self.history.push(self.viewport_position());
                self.history_index = 0;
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

struct ReaderNavigationProvider {
    pending: Arc<Mutex<Vec<Url>>>,
}

impl NavigationProvider for ReaderNavigationProvider {
    fn navigate_to(&self, options: NavigationOptions) {
        let mut queue = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.push(options.url);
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
