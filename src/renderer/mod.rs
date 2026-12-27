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
use blitz_traits::events::{
    BlitzKeyEvent, BlitzWheelEvent, MouseEventButton, UiEvent, UiEventData,
};
use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use blitz_traits::node_id::NodeId;
use blitz_traits::time::Timestamp;
use keyboard_types::{Code, Key, Modifiers, NamedKey};
use percent_encoding::percent_decode_str;
use url::Url;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ButtonSource, ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::window::{WindowAttributes, WindowId};

use crate::positions::PositionStore;
use crate::reader::Session;
use crate::settings::SettingsStore;

mod menu;
mod search;

use menu::{MENU_BAR_HEIGHT, MenuControl, MenuState};
use search::{FindControl, SearchState};

const INITIAL_WIDTH: f64 = 1120.0;
const INITIAL_HEIGHT: f64 = 780.0;
const MIN_WIDTH: f64 = 560.0;
const MIN_HEIGHT: f64 = 400.0;
const SCROLLBAR_WIDTH: f64 = 12.0;
const MIN_THUMB_HEIGHT: f64 = 32.0;
const AUTOSCROLL_DEADZONE: f64 = 4.0;
const AUTOSCROLL_SPEED_PER_PIXEL: f64 = 1.8;
const MIN_ZOOM: f32 = 0.5;
const MAX_ZOOM: f32 = 3.0;
const ZOOM_STEP: f32 = 0.1;

/// Render a prepared session in a native Blitz window.
pub fn run(session: Session) -> Result<()> {
    let html = fs::read_to_string(session.page_path())
        .with_context(|| format!("reading generated page {}", session.page_path().display()))?;

    let event_loop = create_default_event_loop();
    let (proxy, receiver) = BlitzShellProxy::new(event_loop.create_proxy());
    let mut application = BlitzApplication::new(proxy.clone(), receiver);
    let history_requests = Arc::new(Mutex::new(Vec::<isize>::new()));
    let search_wakeup = Arc::new(Mutex::new(None::<Instant>));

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
        Arc::clone(&search_wakeup),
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
        search_wakeup,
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
    search_wakeup: Arc<Mutex<Option<Instant>>>,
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
        let deadline = *self
            .search_wakeup
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(deadline) = deadline {
            if Instant::now() >= deadline {
                for view in self.inner.windows.values() {
                    view.request_redraw();
                }
            } else {
                event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
            }
        }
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
    pending_zoom_anchor: Option<f64>,
    chapter_urls: Vec<Url>,
    pending_navigation: Arc<Mutex<Vec<Url>>>,
    history_requests: Arc<Mutex<Vec<isize>>>,
    search_wakeup: Arc<Mutex<Option<Instant>>>,
    history: Vec<ReadingPosition>,
    history_index: usize,
    search: SearchState,
    find_pointer: Option<FindControl>,
    menu: MenuState,
    menu_pointer: Option<MenuControl>,
    settings: SettingsStore,
    wheel_zoom_delta: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZoomAction {
    In,
    Out,
    Reset,
}

fn zoom_action_for_key(key: &BlitzKeyEvent) -> Option<ZoomAction> {
    if let Key::Named(named) = &key.key {
        match named {
            NamedKey::ZoomIn => return Some(ZoomAction::In),
            NamedKey::ZoomOut => return Some(ZoomAction::Out),
            _ => {}
        }
    }

    let primary = key.modifiers.contains(Modifiers::CONTROL)
        && !key
            .modifiers
            .intersects(Modifiers::ALT | Modifiers::META | Modifiers::ALT_GRAPH);
    if !primary {
        return None;
    }

    if let Key::Character(text) = &key.key {
        match text.as_str() {
            "+" | "=" => return Some(ZoomAction::In),
            "-" | "_" => return Some(ZoomAction::Out),
            "0" => return Some(ZoomAction::Reset),
            _ => {}
        }
    }

    match key.code {
        Code::Equal | Code::NumpadAdd => Some(ZoomAction::In),
        Code::Minus | Code::NumpadSubtract => Some(ZoomAction::Out),
        Code::Digit0 | Code::Numpad0 => Some(ZoomAction::Reset),
        _ => None,
    }
}

fn zoom_target(current: f32, action: ZoomAction) -> f32 {
    let next = match action {
        ZoomAction::In => ((current + ZOOM_STEP) * 10.0).round() / 10.0,
        ZoomAction::Out => ((current - ZOOM_STEP) * 10.0).round() / 10.0,
        ZoomAction::Reset => 1.0,
    };
    next.clamp(MIN_ZOOM, MAX_ZOOM)
}

fn is_dark_mode_shortcut(key: &BlitzKeyEvent) -> bool {
    let modifiers = key.modifiers;
    let primary = modifiers.contains(Modifiers::CONTROL)
        && modifiers.contains(Modifiers::SHIFT)
        && !modifiers.intersects(Modifiers::ALT | Modifiers::META | Modifiers::ALT_GRAPH);
    if !primary {
        return false;
    }
    matches!(&key.key, Key::Character(text) if text.eq_ignore_ascii_case("d"))
        || key.code == Code::KeyD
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
        mut inner: HtmlDocument,
        proxy: BlitzShellProxy,
        position_key: String,
        chapter_urls: Vec<Url>,
        pending_navigation: Arc<Mutex<Vec<Url>>>,
        history_requests: Arc<Mutex<Vec<isize>>>,
        search_wakeup: Arc<Mutex<Option<Instant>>>,
    ) -> Self {
        let thumb_id = inner.get_element_by_id("newepub-scrollbar-thumb");
        let indicator_id = inner.get_element_by_id("newepub-autoscroll-indicator");
        let positions = PositionStore::load();
        let settings = SettingsStore::load();
        let restore_scroll_y = Some(positions.scroll_y(&position_key));
        let search = SearchState::new(&inner);
        let menu = MenuState::new(&mut inner, settings.dark_mode());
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
            pending_zoom_anchor: None,
            chapter_urls,
            pending_navigation,
            history_requests,
            search_wakeup,
            history: Vec::new(),
            history_index: 0,
            search,
            find_pointer: None,
            menu,
            menu_pointer: None,
            settings,
            wheel_zoom_delta: 0.0,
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
            (current.x, (rect.y + current.y - MENU_BAR_HEIGHT).max(0.0))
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

    fn apply_zoom(&mut self, action: ZoomAction) {
        let current = self.inner.viewport().zoom();
        let next = zoom_target(current, action);
        if (next - current).abs() < f32::EPSILON {
            return;
        }

        if self.pending_zoom_anchor.is_none() {
            let viewport_height = f64::from(self.inner.viewport().logical_size().1);
            let scroll_y = self.inner.viewport_scroll().y;
            self.pending_zoom_anchor = Some(scroll_y + viewport_height * 0.5);
        }
        let doc: &mut BaseDocument = &mut self.inner;
        doc.zoom_to(next);
        self.request_redraw();
    }

    fn apply_pending_zoom_scroll(&mut self) {
        let Some(anchor) = self.pending_zoom_anchor.take() else {
            return;
        };
        let viewport_height = f64::from(self.inner.viewport().logical_size().1);
        let max_scroll = self.max_viewport_scroll().1;
        let target = (anchor - viewport_height * 0.5).clamp(0.0, max_scroll);
        let scroll_x = self.inner.viewport_scroll().x;
        self.scroll_viewport_to(scroll_x, target);
        self.update_scrollbar();
    }

    fn schedule_search_debounce(&mut self) {
        let due = Instant::now() + search::SEARCH_DEBOUNCE;
        *self
            .search_wakeup
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(due);
        self.proxy.wake_up();
    }

    fn clear_search_debounce(&mut self) {
        *self
            .search_wakeup
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    fn sync_search_input(&mut self) {
        if self.search.sync_input(&self.inner) {
            if self.search.has_pending() {
                self.schedule_search_debounce();
            } else {
                self.clear_search_debounce();
            }
        }
    }

    fn apply_due_search(&mut self) {
        if !self.search.has_pending() {
            return;
        }
        let due = *self
            .search_wakeup
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if due.is_some_and(|due| Instant::now() >= due) {
            self.search.flush_pending_query(&mut self.inner);
            self.clear_search_debounce();
        }
    }

    fn handle_key(&mut self, key: &BlitzKeyEvent) -> bool {
        if self.menu.is_open() && matches!(&key.key, Key::Named(NamedKey::Escape)) {
            self.menu.close(&mut self.inner);
            self.request_redraw();
            return true;
        }

        if is_dark_mode_shortcut(key) {
            self.menu.close(&mut self.inner);
            self.toggle_dark_mode();
            return true;
        }

        let find_modifier = key
            .modifiers
            .intersects(Modifiers::CONTROL | Modifiers::META)
            && !key.modifiers.contains(Modifiers::ALT);
        let is_f = matches!(&key.key, Key::Character(text) if text.eq_ignore_ascii_case("f"))
            || key.code == Code::KeyF;
        if find_modifier && is_f {
            self.menu.close(&mut self.inner);
            self.stop_autoscroll();
            self.search.open(&mut self.inner);
            self.clear_search_debounce();
            self.request_redraw();
            return true;
        }

        if let Some(action) = zoom_action_for_key(key) {
            self.menu.close(&mut self.inner);
            self.apply_zoom(action);
            return true;
        }

        if self.search.is_open() {
            match &key.key {
                Key::Named(NamedKey::Escape) => {
                    self.search.close(&mut self.inner);
                    self.clear_search_debounce();
                    self.request_redraw();
                    return true;
                }
                Key::Named(NamedKey::Enter) => {
                    let direction = if key.modifiers.contains(Modifiers::SHIFT) {
                        -1
                    } else {
                        1
                    };
                    self.search.sync_input(&self.inner);
                    self.search.step(&mut self.inner, direction);
                    self.clear_search_debounce();
                    self.request_redraw();
                    return true;
                }
                _ => {}
            }
            if self.search.input_is_focused(&self.inner) {
                return false;
            }
        }

        self.handle_scroll_key(key)
    }

    fn toggle_dark_mode(&mut self) {
        self.menu.toggle_dark(&mut self.inner);
        if let Err(error) = self.settings.set_dark_mode(self.menu.is_dark()) {
            eprintln!("newepub: could not save settings: {error:#}");
        }
        self.request_redraw();
    }

    fn handle_wheel_zoom(&mut self, wheel: &BlitzWheelEvent) -> bool {
        let (_, delta_y) = wheel.delta.to_pixels(48.0);
        if delta_y.is_finite() && delta_y != 0.0 {
            if self.wheel_zoom_delta.signum() != delta_y.signum() {
                self.wheel_zoom_delta = 0.0;
            }
            self.wheel_zoom_delta += delta_y;
            const WHEEL_ZOOM_THRESHOLD: f64 = 36.0;
            while self.wheel_zoom_delta.abs() >= WHEEL_ZOOM_THRESHOLD {
                let action = if self.wheel_zoom_delta > 0.0 {
                    ZoomAction::In
                } else {
                    ZoomAction::Out
                };
                self.wheel_zoom_delta -= self.wheel_zoom_delta.signum() * WHEEL_ZOOM_THRESHOLD;
                self.menu.close(&mut self.inner);
                self.apply_zoom(action);
            }
        }
        true
    }

    fn handle_menu_pointer_down(&mut self, control: MenuControl) -> bool {
        self.stop_autoscroll();
        self.menu_pointer = Some(control);
        true
    }

    fn finish_menu_pointer(&mut self, x: f64, y: f64) -> bool {
        let Some(pressed) = self.menu_pointer.take() else {
            return false;
        };
        if menu::control_at(&self.inner, x as f32, y as f32) == Some(pressed) {
            match pressed {
                MenuControl::Bar | MenuControl::Popup => {}
                MenuControl::View => self.menu.toggle_view(&mut self.inner),
                MenuControl::Edit => self.menu.toggle_edit(&mut self.inner),
                MenuControl::DarkMode => {
                    self.menu.close(&mut self.inner);
                    self.toggle_dark_mode();
                }
                MenuControl::ZoomIn => {
                    self.menu.close(&mut self.inner);
                    self.apply_zoom(ZoomAction::In);
                }
                MenuControl::ZoomOut => {
                    self.menu.close(&mut self.inner);
                    self.apply_zoom(ZoomAction::Out);
                }
                MenuControl::ZoomReset => {
                    self.menu.close(&mut self.inner);
                    self.apply_zoom(ZoomAction::Reset);
                }
                MenuControl::Find => {
                    self.menu.close(&mut self.inner);
                    self.stop_autoscroll();
                    self.search.open(&mut self.inner);
                    self.clear_search_debounce();
                }
            }
            self.request_redraw();
        }
        true
    }

    fn handle_find_pointer_down(&mut self, control: FindControl) -> bool {
        match control {
            FindControl::Input => {
                self.stop_autoscroll();
                false
            }
            FindControl::Bar => {
                self.find_pointer = Some(FindControl::Bar);
                true
            }
            other => {
                self.find_pointer = Some(other);
                true
            }
        }
    }

    fn finish_find_pointer(&mut self, x: f64, y: f64) -> bool {
        let Some(pressed) = self.find_pointer.take() else {
            return false;
        };
        if pressed != FindControl::Bar
            && search::control_at(&self.inner, x as f32, y as f32) == Some(pressed)
        {
            match pressed {
                FindControl::Prev => {
                    self.search.sync_input(&self.inner);
                    self.search.step(&mut self.inner, -1);
                }
                FindControl::Next => {
                    self.search.sync_input(&self.inner);
                    self.search.step(&mut self.inner, 1);
                }
                FindControl::Case => {
                    self.search.sync_input(&self.inner);
                    self.search.toggle_case(&mut self.inner);
                }
                FindControl::Word => {
                    self.search.sync_input(&self.inner);
                    self.search.toggle_word(&mut self.inner);
                }
                FindControl::Close => self.search.close(&mut self.inner),
                _ => {}
            }
            self.clear_search_debounce();
            self.request_redraw();
        }
        true
    }

    fn handle_scroll_key(&mut self, key: &BlitzKeyEvent) -> bool {
        if let Some(action) = zoom_action_for_key(key) {
            self.apply_zoom(action);
            return true;
        }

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
            UiEventData::Wheel(wheel) if wheel.mods.contains(Modifiers::CONTROL) => {
                self.handle_wheel_zoom(wheel)
            }
            UiEventData::PointerDown(pointer) => {
                let x = f64::from(pointer.client_x());
                let y = f64::from(pointer.client_y());
                let menu_control = if pointer.button == MouseEventButton::Main {
                    menu::control_at(&self.inner, pointer.client_x(), pointer.client_y())
                } else {
                    None
                };
                let find_control = if pointer.button == MouseEventButton::Main {
                    search::control_at(&self.inner, pointer.client_x(), pointer.client_y())
                } else {
                    None
                };
                if let Some(control) = menu_control {
                    self.handle_menu_pointer_down(control)
                } else if pointer.button == MouseEventButton::Main
                    && self.menu.is_open()
                    && find_control.is_none()
                {
                    self.menu.close(&mut self.inner);
                    self.request_redraw();
                    true
                } else if let Some(control) = find_control {
                    self.handle_find_pointer_down(control)
                } else if pointer.button == MouseEventButton::Auxiliary {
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
            UiEventData::PointerUp(pointer) => {
                let x = f64::from(pointer.client_x());
                let y = f64::from(pointer.client_y());
                if self.menu_pointer.is_some() {
                    self.finish_menu_pointer(x, y)
                } else if self.find_pointer.is_some() {
                    self.finish_find_pointer(x, y)
                } else if self.autoscroll.is_some() {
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
                if self.menu_pointer.take().is_some() {
                    true
                } else if self.find_pointer.take().is_some() {
                    true
                } else if self.scrollbar.drag_grab.take().is_some() {
                    true
                } else if self.autoscroll.is_some() {
                    self.stop_autoscroll();
                    true
                } else {
                    false
                }
            }
            UiEventData::KeyDown(key) => self.handle_key(key),
            _ => false,
        };

        if !handled {
            let doc: &mut BaseDocument = &mut self.inner;
            EventDriver::new(&mut *doc, NoopEventHandler).handle_ui_event(event);
        }

        self.flush_navigation();
        self.sync_search_input();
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
        self.sync_search_input();
        if !navigated {
            let after_position = self.viewport_position();
            self.record_navigation(before_position, after_position);
            self.update_scrollbar();
        }
        true
    }

    fn resolve_and_settle(&mut self, now: Timestamp, waker: Option<&Waker>) {
        self.sync_search_input();
        self.apply_due_search();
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

        self.apply_pending_zoom_scroll();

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
        self.search.scroll_to_active(&mut self.inner);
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

#[cfg(test)]
mod tests {
    use super::*;
    use blitz_traits::events::KeyState;
    use keyboard_types::Location;

    fn key_event(key: Key, code: Code, modifiers: Modifiers) -> BlitzKeyEvent {
        BlitzKeyEvent {
            key,
            code,
            modifiers,
            location: Location::Standard,
            is_auto_repeating: false,
            is_composing: false,
            state: KeyState::Pressed,
            text: None,
        }
    }

    #[test]
    fn recognizes_zoom_shortcuts() {
        let ctrl = Modifiers::CONTROL;
        let plus = key_event(
            Key::Character("+".into()),
            Code::Equal,
            ctrl | Modifiers::SHIFT,
        );
        let equals = key_event(Key::Character("=".into()), Code::Equal, ctrl);
        let minus = key_event(Key::Character("-".into()), Code::Minus, ctrl);
        let reset = key_event(Key::Character("0".into()), Code::Digit0, ctrl);
        let numpad = key_event(Key::Named(NamedKey::Unidentified), Code::NumpadAdd, ctrl);

        assert_eq!(zoom_action_for_key(&plus), Some(ZoomAction::In));
        assert_eq!(zoom_action_for_key(&equals), Some(ZoomAction::In));
        assert_eq!(zoom_action_for_key(&minus), Some(ZoomAction::Out));
        assert_eq!(zoom_action_for_key(&reset), Some(ZoomAction::Reset));
        assert_eq!(zoom_action_for_key(&numpad), Some(ZoomAction::In));
    }

    #[test]
    fn ignores_unmodified_and_modified_zoom_keys() {
        let none = Modifiers::empty();
        let plus = key_event(Key::Character("+".into()), Code::Equal, none);
        let alt_plus = key_event(
            Key::Character("+".into()),
            Code::Equal,
            Modifiers::CONTROL | Modifiers::ALT,
        );
        let ctrl_f = key_event(Key::Character("f".into()), Code::KeyF, Modifiers::CONTROL);

        assert_eq!(zoom_action_for_key(&plus), None);
        assert_eq!(zoom_action_for_key(&alt_plus), None);
        assert_eq!(zoom_action_for_key(&ctrl_f), None);
    }

    #[test]
    fn recognizes_dark_mode_shortcut() {
        let shortcut = key_event(
            Key::Character("d".into()),
            Code::KeyD,
            Modifiers::CONTROL | Modifiers::SHIFT,
        );
        let uppercase = key_event(
            Key::Character("D".into()),
            Code::KeyD,
            Modifiers::CONTROL | Modifiers::SHIFT,
        );
        let ctrl_d = key_event(Key::Character("d".into()), Code::KeyD, Modifiers::CONTROL);
        let alt = key_event(
            Key::Character("d".into()),
            Code::KeyD,
            Modifiers::CONTROL | Modifiers::SHIFT | Modifiers::ALT,
        );

        assert!(is_dark_mode_shortcut(&shortcut));
        assert!(is_dark_mode_shortcut(&uppercase));
        assert!(!is_dark_mode_shortcut(&ctrl_d));
        assert!(!is_dark_mode_shortcut(&alt));
    }

    #[test]
    fn zoom_steps_are_clamped_and_reset_to_one() {
        assert!((zoom_target(1.0, ZoomAction::In) - 1.1).abs() < 1e-6);
        assert!((zoom_target(1.0, ZoomAction::Out) - 0.9).abs() < 1e-6);
        assert_eq!(zoom_target(MAX_ZOOM, ZoomAction::In), MAX_ZOOM);
        assert_eq!(zoom_target(MIN_ZOOM, ZoomAction::Out), MIN_ZOOM);
        assert_eq!(zoom_target(2.4, ZoomAction::Reset), 1.0);
    }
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
