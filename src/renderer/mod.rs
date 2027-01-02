//! Blitz embedding: one native window rendering the merged book page.
//!
//! Blitz does not execute JavaScript. The generated page is static HTML/CSS,
//! and resources are resolved through a local-only provider so a book cannot
//! trigger network requests. The host also owns the always-visible viewport
//! scrollbar, keyboard scrolling, and middle-button autoscroll because Blitz
//! only draws transient overlay scrollbars for non-viewport scroll containers.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Waker};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use anyrender_vello::VelloWindowRenderer;
use blitz_dom::traversal::TreeTraverser;
use blitz_dom::{
    BaseDocument, DocGuard, DocGuardMut, Document, DocumentConfig, EventDriver, LocalName, NodeId,
    NoopEventHandler, QualName, ScrollBehavior, UserAgentStylesheet, ns,
};
use blitz_html::HtmlDocument;
use blitz_shell::{
    BlitzApplication, BlitzShellEvent, BlitzShellProvider, BlitzShellProxy, View, WindowConfig,
    create_default_event_loop,
};
use blitz_traits::events::{
    BlitzKeyEvent, BlitzPointerId, BlitzWheelDelta, BlitzWheelEvent, MouseEventButton,
    MouseEventButtons, UiEvent, UiEventData,
};
use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use blitz_traits::time::Timestamp;
use keyboard_types::{Code, Key, Modifiers, NamedKey};
use percent_encoding::percent_decode_str;
use url::Url;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ButtonSource, ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{Key as WinitKey, NamedKey as WinitNamedKey};
use winit::monitor::Fullscreen;
use winit::window::{WindowAttributes, WindowId};

use crate::book_settings::BookSettingsStore;
use crate::positions::PositionStore;
use crate::reader::Session;
use crate::settings::SettingsStore;

mod dom;
mod line_size;
mod loading;
mod menu;
mod notes;
mod recent;
mod search;
mod selection;
mod text_selection;
mod welcome;

use line_size::{LineSizeControl, LineSizeDialogState};
use menu::{MENU_BAR_HEIGHT, MenuControl, MenuState};
use notes::{NoteControl, NotePopoverState};
use search::{FindControl, SearchState};
use selection::{SelectionControl, SelectionMenuState};
use text_selection::TextSelectionState;
use welcome::{WelcomeControl, WelcomeState};

const INITIAL_WIDTH: f64 = 1120.0;
const INITIAL_HEIGHT: f64 = 780.0;
const MIN_WIDTH: f64 = 560.0;
const MIN_HEIGHT: f64 = 400.0;
const SCROLLBAR_WIDTH: f64 = 12.0;
const MIN_THUMB_HEIGHT: f64 = 32.0;
const AUTOSCROLL_DEADZONE: f64 = 4.0;
const AUTOSCROLL_SPEED_PER_PIXEL: f64 = 1.8;
const WHEEL_SCROLL_FACTOR: f64 = 1.5;
const MIN_ZOOM: f32 = 0.5;
const MAX_ZOOM: f32 = 3.0;
const ZOOM_STEP: f32 = 0.1;
const RECENT_SYNC_INTERVAL: Duration = Duration::from_millis(350);
const RECENT_SYNC_THROTTLE: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenDestination {
    SpawnWindow,
    ReplaceInWindow,
}

struct PendingOpen {
    path: PathBuf,
    destination: OpenDestination,
}

static PENDING_OPEN: Mutex<Option<PendingOpen>> = Mutex::new(None);

struct ReaderChannels {
    history_requests: Arc<Mutex<Vec<isize>>>,
    search_wakeup: Arc<Mutex<Option<Instant>>>,
    selection_tick: Arc<Mutex<Option<Instant>>>,
    distraction_mode: Arc<AtomicBool>,
    pinch_requests: Arc<Mutex<Vec<f64>>>,
    fullscreen_requests: Arc<Mutex<Vec<bool>>>,
}

impl ReaderChannels {
    fn new() -> Self {
        Self {
            history_requests: Arc::new(Mutex::new(Vec::new())),
            search_wakeup: Arc::new(Mutex::new(None)),
            selection_tick: Arc::new(Mutex::new(None)),
            distraction_mode: Arc::new(AtomicBool::new(false)),
            pinch_requests: Arc::new(Mutex::new(Vec::new())),
            fullscreen_requests: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

struct LoadingBook {
    path: PathBuf,
    receiver: Receiver<std::result::Result<Session, String>>,
}

fn book_display_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "book".to_string())
}

fn spawn_book_loader(
    path: PathBuf,
    proxy: BlitzShellProxy,
) -> Receiver<std::result::Result<Session, String>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let result = Session::open(&path).map_err(|error| format!("{error:#}"));
        let _ = sender.send(result);
        proxy.wake_up();
    });
    receiver
}

fn window_attributes(title: &str) -> WindowAttributes {
    let attributes = WindowAttributes::default()
        .with_title(title)
        .with_surface_size(LogicalSize::new(INITIAL_WIDTH, INITIAL_HEIGHT))
        .with_min_surface_size(LogicalSize::new(MIN_WIDTH, MIN_HEIGHT));
    #[cfg(windows)]
    let attributes = attributes.with_window_icon(window_icon());
    attributes
}

#[cfg(windows)]
fn window_icon() -> Option<winit::icon::Icon> {
    let image = image::load_from_memory(include_bytes!("../../data/newepub.png"))
        .ok()?
        .to_rgba8();
    let (width, height) = image.dimensions();
    winit::icon::RgbaIcon::new(image.into_raw(), width, height)
        .ok()
        .map(Into::into)
}

fn static_document(html: &str) -> HtmlDocument {
    HtmlDocument::from_html(
        html,
        DocumentConfig {
            ua_stylesheets: vec![UserAgentStylesheet::default_sheet()],
            net_provider: Some(Arc::new(LocalNetProvider)),
            ..Default::default()
        },
    )
}

fn build_reader_document(
    html: &str,
    session: &Session,
    proxy: BlitzShellProxy,
    channels: &ReaderChannels,
) -> ReaderDocument {
    let pending_navigation = Arc::new(Mutex::new(Vec::<Url>::new()));
    let navigation_provider = Arc::new(ReaderNavigationProvider {
        pending: Arc::clone(&pending_navigation),
    });
    let document = HtmlDocument::from_html(
        html,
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
    ReaderDocument::new(
        document,
        proxy,
        session.position_key().to_string(),
        chapter_urls,
        session.toc_chapter(),
        pending_navigation,
        Arc::clone(&channels.history_requests),
        Arc::clone(&channels.search_wakeup),
        Arc::clone(&channels.selection_tick),
        Arc::clone(&channels.distraction_mode),
        Arc::clone(&channels.pinch_requests),
        Arc::clone(&channels.fullscreen_requests),
    )
}

fn replace_window_document(
    view: &mut View<VelloWindowRenderer>,
    document: Box<dyn Document>,
    proxy: BlitzShellProxy,
) {
    view.replace_document(document, false);
    let doc_id = view.doc.inner().id();
    view.doc
        .inner_mut()
        .set_shell_provider(Arc::new(BlitzShellProvider::new(
            view.window.clone(),
            proxy,
            doc_id,
        )));
    view.request_redraw();
}

/// Render a prepared session in a native Blitz window.
pub fn run(session: Session) -> Result<()> {
    let html = fs::read_to_string(session.page_path())
        .with_context(|| format!("reading generated page {}", session.page_path().display()))?;

    let event_loop = create_default_event_loop();
    let (proxy, receiver) = BlitzShellProxy::new(event_loop.create_proxy());
    let mut application = BlitzApplication::new(proxy.clone(), receiver);
    let channels = ReaderChannels::new();
    let document = build_reader_document(&html, &session, proxy, &channels);
    let window = WindowConfig::with_attributes(
        Box::new(document),
        VelloWindowRenderer::new(),
        window_attributes(session.window_title()),
    );
    application.add_window(window);

    let application = ReaderApplication {
        inner: application,
        channels,
        loading: None,
        last_recent_poll: Instant::now(),
    };
    event_loop
        .run_app(Box::new(application))
        .map_err(|error| anyhow!("running the reader window: {error}"))
}

/// Show a loading window immediately, then open the book in the background.
pub fn run_loading(path: PathBuf) -> Result<()> {
    let dark = SettingsStore::load().dark_mode();
    let loading_html = loading::loading_html(&path, dark);
    let name = book_display_name(&path);

    let event_loop = create_default_event_loop();
    let (proxy, receiver) = BlitzShellProxy::new(event_loop.create_proxy());
    let mut application = BlitzApplication::new(proxy.clone(), receiver);
    let channels = ReaderChannels::new();
    let document = static_document(&loading_html);
    let window = WindowConfig::with_attributes(
        Box::new(document),
        VelloWindowRenderer::new(),
        window_attributes(&format!("Opening {name} — Newepub")),
    );
    application.add_window(window);

    let receiver = spawn_book_loader(path.clone(), proxy);

    let application = ReaderApplication {
        inner: application,
        channels,
        loading: Some(LoadingBook { path, receiver }),
        last_recent_poll: Instant::now(),
    };
    event_loop
        .run_app(Box::new(application))
        .map_err(|error| anyhow!("running the reader window: {error}"))
}

/// Wraps Blitz's application so we can intercept mouse Back/Forward buttons
/// before Blitz's shell collapses them into the auxiliary (middle) button.
struct ReaderApplication {
    inner: BlitzApplication<VelloWindowRenderer>,
    channels: ReaderChannels,
    loading: Option<LoadingBook>,
    last_recent_poll: Instant,
}

impl ReaderApplication {
    fn apply_fullscreen_requests(&mut self) {
        let entering = {
            let mut requests = self
                .channels
                .fullscreen_requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let entering = requests.last().copied();
            requests.clear();
            entering
        };
        let Some(entering) = entering else {
            return;
        };
        self.channels
            .distraction_mode
            .store(entering, Ordering::Relaxed);
        for view in self.inner.windows.values_mut() {
            view.window.set_fullscreen(if entering {
                Some(Fullscreen::Borderless(None))
            } else {
                None
            });
            view.request_redraw();
        }
    }

    fn start_loading_in_window(&mut self, path: PathBuf) {
        if self.loading.is_some() {
            return;
        }
        self.channels
            .history_requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        *self
            .channels
            .search_wakeup
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        *self
            .channels
            .selection_tick
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        self.channels
            .pinch_requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();

        let dark = SettingsStore::load().dark_mode();
        let loading_html = loading::loading_html(&path, dark);
        let title = format!("Opening {} — Newepub", book_display_name(&path));
        let proxy = self.inner.proxy.clone();
        let document = static_document(&loading_html);
        let Some(view) = self.inner.windows.values_mut().next() else {
            return;
        };
        replace_window_document(view, Box::new(document), proxy.clone());
        view.window.set_title(&title);

        let receiver = spawn_book_loader(path.clone(), proxy);
        self.loading = Some(LoadingBook { path, receiver });
    }

    fn handle_loading_result(&mut self) {
        if self.inner.windows.is_empty() {
            return;
        }
        let received = match self.loading.as_ref() {
            Some(loading) => match loading.receiver.try_recv() {
                Ok(result) => Some((loading.path.clone(), result)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some((
                    loading.path.clone(),
                    Err("the book loader stopped unexpectedly".to_string()),
                )),
            },
            None => None,
        };
        let Some((path, result)) = received else {
            return;
        };
        self.loading = None;
        match result {
            Ok(session) => self.install_session(&path, session),
            Err(message) => self.show_open_error(&path, &message),
        }
    }

    fn install_session(&mut self, opened_path: &Path, session: Session) {
        if let Err(error) = SettingsStore::load().add_recent_book(opened_path) {
            eprintln!("newepub: could not save recent books: {error:#}");
        }
        let loaded = (|| -> Result<()> {
            let html = fs::read_to_string(session.page_path()).with_context(|| {
                format!("reading generated page {}", session.page_path().display())
            })?;
            let proxy = self.inner.proxy.clone();
            let document = build_reader_document(&html, &session, proxy.clone(), &self.channels);
            let view = self
                .inner
                .windows
                .values_mut()
                .next()
                .ok_or_else(|| anyhow!("reader window is no longer available"))?;
            replace_window_document(view, Box::new(document), proxy);
            view.window.set_title(session.window_title());
            Ok(())
        })();
        if let Err(error) = loaded {
            self.show_open_error(opened_path, &format!("{error:#}"));
        }
    }

    fn show_open_error(&mut self, path: &Path, message: &str) {
        let mut settings = SettingsStore::load();
        if let Err(error) = settings.remove_recent_book(path) {
            eprintln!("newepub: could not save recent books: {error:#}");
        }
        let html = loading::error_html(path, message, settings.dark_mode());
        let proxy = self.inner.proxy.clone();
        let document = static_document(&html);
        if let Some(view) = self.inner.windows.values_mut().next() {
            replace_window_document(view, Box::new(document), proxy);
            view.window.set_title("Could not open book — Newepub");
        } else {
            eprintln!("newepub: could not open {}: {message}", path.display());
        }
    }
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
        if let WindowEvent::PinchGesture { delta, .. } = &event {
            if delta.is_finite() && *delta != 0.0 {
                self.channels
                    .pinch_requests
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(*delta);
                if let Some(view) = self.inner.windows.get_mut(&window_id) {
                    view.request_redraw();
                }
            }
            return;
        }
        if let WindowEvent::KeyboardInput { event, .. } = &event
            && matches!(&event.logical_key, WinitKey::Named(WinitNamedKey::F11))
        {
            if event.state == ElementState::Pressed && !event.repeat {
                if let Some(view) = self.inner.windows.get_mut(&window_id) {
                    let entering = view.window.fullscreen().is_none();
                    view.window.set_fullscreen(if entering {
                        Some(Fullscreen::Borderless(None))
                    } else {
                        None
                    });
                    self.channels
                        .distraction_mode
                        .store(entering, Ordering::Relaxed);
                    view.request_redraw();
                }
            }
            return;
        }
        if let WindowEvent::PointerButton {
            state,
            button: ButtonSource::Mouse(button),
            ..
        } = &event
            && matches!(button, MouseButton::Back | MouseButton::Forward)
        {
            if *state == ElementState::Pressed {
                let delta = if *button == MouseButton::Back { -1 } else { 1 };
                self.channels
                    .history_requests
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
        self.handle_loading_result();
        self.apply_fullscreen_requests();
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.handle_loading_result();
        self.apply_fullscreen_requests();
        self.inner.about_to_wait(event_loop);
        let pending_open = PENDING_OPEN
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(request) = pending_open {
            match request.destination {
                OpenDestination::SpawnWindow => match spawn_book_window(&request.path) {
                    Ok(()) => {
                        event_loop.exit();
                        return;
                    }
                    Err(error) => {
                        eprintln!(
                            "newepub: could not open {}: {error}",
                            request.path.display()
                        );
                    }
                },
                OpenDestination::ReplaceInWindow => self.start_loading_in_window(request.path),
            }
        }

        let now = Instant::now();
        if now >= self.last_recent_poll + RECENT_SYNC_INTERVAL {
            self.last_recent_poll = now;
            for view in self.inner.windows.values() {
                view.request_redraw();
            }
        }
        let mut next_wakeup = self.last_recent_poll + RECENT_SYNC_INTERVAL;
        let deadline = *self
            .channels
            .search_wakeup
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(deadline) = deadline {
            if now >= deadline {
                for view in self.inner.windows.values() {
                    view.request_redraw();
                }
            } else if deadline < next_wakeup {
                next_wakeup = deadline;
            }
        }
        let selection_deadline = *self
            .channels
            .selection_tick
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(deadline) = selection_deadline {
            if now >= deadline {
                *self
                    .channels
                    .selection_tick
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                for view in self.inner.windows.values() {
                    view.request_redraw();
                }
            } else if deadline < next_wakeup {
                next_wakeup = deadline;
            }
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(next_wakeup));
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
    pending_initial_zoom: Option<f32>,
    pending_zoom_anchor: Option<f64>,
    chapter_urls: Vec<Url>,
    toc_chapter: Option<usize>,
    pending_navigation: Arc<Mutex<Vec<Url>>>,
    history_requests: Arc<Mutex<Vec<isize>>>,
    search_wakeup: Arc<Mutex<Option<Instant>>>,
    selection_tick: Arc<Mutex<Option<Instant>>>,
    distraction_mode: Arc<AtomicBool>,
    distraction_applied: bool,
    chrome_visible: bool,
    pinch_requests: Arc<Mutex<Vec<f64>>>,
    fullscreen_requests: Arc<Mutex<Vec<bool>>>,
    pinch_accum: f64,
    touch_tap: Option<TouchTapState>,
    history: Vec<ReadingPosition>,
    history_index: usize,
    search: SearchState,
    find_pointer: Option<FindControl>,
    menu: MenuState,
    menu_pointer: Option<MenuControl>,
    welcome: Option<WelcomeState>,
    welcome_pointer: Option<WelcomeControl>,
    history_back_id: Option<NodeId>,
    history_forward_id: Option<NodeId>,
    history_button_state: Option<(bool, String, bool, String)>,
    settings: SettingsStore,
    book_settings: BookSettingsStore,
    last_recent_sync: Instant,
    wheel_zoom_delta: f64,
    selection_menu: SelectionMenuState,
    selection_pointer: Option<SelectionControl>,
    selection_right_click: bool,
    notes: NotePopoverState,
    note_pointer: Option<NoteControl>,
    pending_note_click: Option<(NodeId, NodeId)>,
    fragment_click: Option<FragmentClick>,
    text_selection: TextSelectionState,
    last_selection_scroll_tick: Instant,
    line_size: LineSizeDialogState,
    line_pointer: Option<LineSizeControl>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZoomAction {
    In,
    Out,
    Reset,
}

fn scale_wheel_delta(delta: &mut BlitzWheelDelta) {
    match delta {
        BlitzWheelDelta::Lines(x, y) | BlitzWheelDelta::Pixels(x, y) => {
            *x *= WHEEL_SCROLL_FACTOR;
            *y *= WHEEL_SCROLL_FACTOR;
        }
    }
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

fn external_browser_url(url: &Url) -> Option<String> {
    match url.scheme() {
        "http" | "https" => Some(url.to_string()),
        _ => None,
    }
}

fn open_in_browser(target: &str) {
    if crate::platform::open_url(target) {
        return;
    }
    eprintln!("newepub: could not open external link in browser: {target}");
}

fn spawn_book_window(path: &Path) -> std::io::Result<()> {
    let executable = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok());
    let Some(executable) = executable else {
        return Err(std::io::Error::other(
            "cannot locate the Newepub executable",
        ));
    };
    Command::new(executable)
        .arg(path)
        .env_remove("APPDIR")
        .env_remove("APPIMAGE")
        .env_remove("OWD")
        .spawn()
        .map(|_| ())
}

fn apply_pending_initial_zoom(doc: &mut BaseDocument, pending: &mut Option<f32>) {
    let Some(zoom) = pending.take() else {
        return;
    };
    if !zoom.is_finite() || zoom <= 0.0 {
        return;
    }
    if (doc.viewport().zoom() - zoom).abs() > f32::EPSILON {
        doc.zoom_to(zoom);
    }
}

fn target_scroll_y(rect_y: f64, current_scroll_y: f64) -> f64 {
    (rect_y + current_scroll_y - MENU_BAR_HEIGHT).max(0.0)
}

fn same_document_fragment_target(doc: &BaseDocument, href: &str) -> Option<NodeId> {
    let trimmed = href.trim();
    if trimmed.is_empty() {
        return None;
    }
    let base = doc.base_url();
    let url = Url::parse(trimmed).or_else(|_| base.join(trimmed)).ok()?;
    let fragment = url.fragment()?.to_string();
    if fragment.is_empty() || fragment.eq_ignore_ascii_case("top") {
        return None;
    }
    let mut document_url = url;
    document_url.set_fragment(None);
    let mut base_url = base.clone();
    base_url.set_fragment(None);
    if document_url != base_url {
        return None;
    }
    if let Some(node_id) = doc.get_element_by_id(&fragment) {
        return Some(node_id);
    }
    let decoded = percent_decode_str(&fragment).decode_utf8_lossy();
    doc.get_element_by_id(&decoded)
}

fn dynamic_attr(name: &str) -> QualName {
    QualName::new(None, ns!(), LocalName::from(name))
}

fn reading_percent(y: f64, max_scroll: f64) -> i64 {
    ((y / max_scroll).clamp(0.0, 1.0) * 100.0).round() as i64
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

fn is_open_shortcut(key: &BlitzKeyEvent) -> bool {
    let modifiers = key.modifiers;
    let primary = modifiers.contains(Modifiers::CONTROL)
        && !modifiers.intersects(Modifiers::ALT | Modifiers::META | Modifiers::ALT_GRAPH);
    if !primary {
        return false;
    }
    matches!(&key.key, Key::Character(text) if text.eq_ignore_ascii_case("o"))
        || key.code == Code::KeyO
}

fn is_epub_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("epub"))
}

fn choose_epub_file() -> Option<PathBuf> {
    loop {
        let path = rfd::FileDialog::new()
            .set_title("Open EPUB")
            .add_filter("EPUB books", &["epub"])
            .pick_file()?;
        if is_epub_file(&path) {
            return Some(path);
        }
        rfd::MessageDialog::new()
            .set_title("Newepub")
            .set_description("Please select an EPUB file (.epub).")
            .set_level(rfd::MessageLevel::Warning)
            .show();
    }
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

struct TouchTapState {
    pointer_id: BlitzPointerId,
    start_x: f64,
    start_y: f64,
    moved: bool,
    started: Instant,
    interactive: bool,
}

struct FragmentClick {
    pointer_id: BlitzPointerId,
    target_id: NodeId,
    start_x: f64,
    start_y: f64,
}

impl ReaderDocument {
    fn new(
        mut inner: HtmlDocument,
        proxy: BlitzShellProxy,
        position_key: String,
        chapter_urls: Vec<Url>,
        toc_chapter: Option<usize>,
        pending_navigation: Arc<Mutex<Vec<Url>>>,
        history_requests: Arc<Mutex<Vec<isize>>>,
        search_wakeup: Arc<Mutex<Option<Instant>>>,
        selection_tick: Arc<Mutex<Option<Instant>>>,
        distraction_mode: Arc<AtomicBool>,
        pinch_requests: Arc<Mutex<Vec<f64>>>,
        fullscreen_requests: Arc<Mutex<Vec<bool>>>,
    ) -> Self {
        let thumb_id = inner.get_element_by_id("newepub-scrollbar-thumb");
        let indicator_id = inner.get_element_by_id("newepub-autoscroll-indicator");
        let positions = PositionStore::load();
        let settings = SettingsStore::load();
        let book_settings = BookSettingsStore::load();
        let force_dark_text = book_settings.force_dark_text(&position_key);
        let restore_scroll_y = Some(positions.scroll_y(&position_key));
        let search = SearchState::new(&inner);
        let selection_menu = SelectionMenuState::new(&inner);
        let notes = NotePopoverState::new(&inner);
        let line_size = LineSizeDialogState::new(&inner);
        let mut welcome = WelcomeState::new(&inner);
        if welcome.is_none() {
            line_size::apply_line_length(&mut inner, settings.line_length());
        }
        let mut menu = MenuState::new(&mut inner, settings.dark_mode(), force_dark_text);
        menu.set_recent_books(&mut inner, settings.recent_books());
        if let Some(welcome) = welcome.as_mut() {
            welcome.set_recent_books(&mut inner, settings.recent_books());
        }
        let pending_initial_zoom = if position_key.is_empty() {
            None
        } else {
            Some(settings.zoom().clamp(MIN_ZOOM, MAX_ZOOM))
        };
        let history_back_id = inner.get_element_by_id(menu::HISTORY_BACK_ID);
        let history_forward_id = inner.get_element_by_id(menu::HISTORY_FORWARD_ID);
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
            pending_initial_zoom,
            pending_zoom_anchor: None,
            chapter_urls,
            toc_chapter,
            pending_navigation,
            history_requests,
            search_wakeup,
            selection_tick,
            distraction_mode,
            distraction_applied: false,
            chrome_visible: true,
            pinch_requests,
            fullscreen_requests,
            pinch_accum: 0.0,
            touch_tap: None,
            history: Vec::new(),
            history_index: 0,
            search,
            find_pointer: None,
            menu,
            menu_pointer: None,
            welcome,
            welcome_pointer: None,
            history_back_id,
            history_forward_id,
            history_button_state: None,
            settings,
            book_settings,
            last_recent_sync: Instant::now(),
            wheel_zoom_delta: 0.0,
            selection_menu,
            selection_pointer: None,
            selection_right_click: false,
            notes,
            note_pointer: None,
            pending_note_click: None,
            fragment_click: None,
            text_selection: TextSelectionState::default(),
            last_selection_scroll_tick: Instant::now(),
            line_size,
            line_pointer: None,
        }
    }

    fn apply_line_size_dialog(&mut self) {
        let raw = self.line_size.read_value(&self.inner);
        match line_size::parse_line_length(&raw) {
            Ok(value) => {
                line_size::apply_line_length(&mut self.inner, value);
                if let Err(error) = self.settings.set_line_length(value) {
                    eprintln!("newepub: could not save line length: {error:#}");
                }
                self.line_size.close(&mut self.inner);
            }
            Err(message) => self.line_size.show_error(&mut self.inner, &message),
        }
        self.request_redraw();
    }

    fn finish_line_pointer(&mut self, x: f64, y: f64) -> bool {
        let Some(pressed) = self.line_pointer.take() else {
            return false;
        };
        if line_size::control_at(&self.inner, x as f32, y as f32) == Some(pressed) {
            match pressed {
                LineSizeControl::Apply => self.apply_line_size_dialog(),
                LineSizeControl::Cancel | LineSizeControl::Backdrop => {
                    self.line_size.close(&mut self.inner);
                    self.request_redraw();
                }
                LineSizeControl::Input | LineSizeControl::Dialog => {}
            }
        }
        true
    }

    fn footnote_link_at(&self, x: f32, y: f32) -> Option<(NodeId, NodeId)> {
        notes::find_footnote_link(&self.inner, &self.chapter_urls, self.inner.base_url(), x, y)
    }

    fn same_page_fragment_target_at(&self, x: f32, y: f32) -> Option<NodeId> {
        let mut current = self.inner.element_from_point(x, y);
        while let Some(node_id) = current {
            let node = self.inner.get_node(node_id)?;
            if let Some(element) = node.element_data()
                && element.name.local == blitz_dom::local_name!("a")
                && let Some(href) = element.attr(blitz_dom::local_name!("href"))
            {
                return same_document_fragment_target(&self.inner, href);
            }
            current = node.parent;
        }
        None
    }

    fn update_fragment_click(&mut self, event: &UiEvent) -> Option<NodeId> {
        match &event.data {
            UiEventData::PointerDown(pointer) => {
                let target = if pointer.button == MouseEventButton::Main {
                    self.same_page_fragment_target_at(pointer.client_x(), pointer.client_y())
                } else {
                    None
                };
                self.fragment_click = target.map(|target_id| FragmentClick {
                    pointer_id: pointer.id,
                    target_id,
                    start_x: f64::from(pointer.client_x()),
                    start_y: f64::from(pointer.client_y()),
                });
                None
            }
            UiEventData::PointerMove(pointer) => {
                if let Some(click) = &self.fragment_click
                    && click.pointer_id == pointer.id
                    && ((f64::from(pointer.client_x()) - click.start_x).abs() > 8.0
                        || (f64::from(pointer.client_y()) - click.start_y).abs() > 8.0)
                {
                    self.fragment_click = None;
                }
                None
            }
            UiEventData::PointerUp(pointer) => {
                let click = self.fragment_click.take()?;
                if click.pointer_id == pointer.id
                    && (f64::from(pointer.client_x()) - click.start_x).abs() <= 8.0
                    && (f64::from(pointer.client_y()) - click.start_y).abs() <= 8.0
                {
                    Some(click.target_id)
                } else {
                    None
                }
            }
            UiEventData::PointerCancel(pointer) => {
                if self
                    .fragment_click
                    .as_ref()
                    .is_some_and(|click| click.pointer_id == pointer.id)
                {
                    self.fragment_click = None;
                }
                None
            }
            _ => None,
        }
    }

    fn scroll_target_below_menu(&mut self, target_id: NodeId) -> bool {
        let (current_x, target_y) = {
            let doc: &BaseDocument = &self.inner;
            let current = doc.viewport_scroll();
            let Some(rect) = dom::client_bounding_rect(doc, target_id) else {
                return false;
            };
            (current.x, target_scroll_y(rect.y, current.y))
        };
        self.scroll_viewport_to(current_x, target_y);
        true
    }

    fn finish_note_pointer(&mut self, x: f64, y: f64) -> bool {
        let Some(pressed) = self.note_pointer.take() else {
            return false;
        };
        if notes::control_at(&self.inner, x as f32, y as f32) == Some(pressed) {
            match pressed {
                NoteControl::Back => {
                    if let Some(source) = self.notes.close_and_source(&mut self.inner) {
                        self.scroll_node_to_center(source);
                    }
                }
                NoteControl::Close => {
                    self.notes.close(&mut self.inner);
                }
                NoteControl::Popover => {}
            }
            self.request_redraw();
        }
        true
    }

    fn scroll_node_to_center(&mut self, node_id: NodeId) {
        let current = self.inner.viewport_scroll();
        let Some(rect) = dom::client_bounding_rect(&self.inner, node_id) else {
            return;
        };
        let viewport_height = f64::from(self.inner.viewport().logical_size().1);
        let top_inset = MENU_BAR_HEIGHT + 24.0;
        let target = (current.y + rect.y
            - (viewport_height * 0.5 - rect.height * 0.5).max(top_inset))
        .max(0.0);
        self.scroll_viewport_to(current.x, target);
        self.update_scrollbar();
    }

    fn update_history_buttons(&mut self) {
        let back_enabled = !self.history.is_empty() && self.history_index > 0;
        let forward_enabled =
            !self.history.is_empty() && self.history_index + 1 < self.history.len();
        let max_scroll = self.max_viewport_scroll().1.max(1.0);
        let back_title = if back_enabled {
            format!(
                "Back to {}% of book (Alt+Left)",
                reading_percent(self.history[self.history_index - 1].y, max_scroll)
            )
        } else {
            "Back (Alt+Left)".to_string()
        };
        let forward_title = if forward_enabled {
            format!(
                "Forward to {}% of book (Alt+Right)",
                reading_percent(self.history[self.history_index + 1].y, max_scroll)
            )
        } else {
            "Forward (Alt+Right)".to_string()
        };
        let state = (
            back_enabled,
            back_title.clone(),
            forward_enabled,
            forward_title.clone(),
        );
        if self.history_button_state.as_ref() == Some(&state) {
            return;
        }
        self.history_button_state = Some(state);

        let mut mutations = self.inner.mutate();
        for (id, enabled, title) in [
            (self.history_back_id, back_enabled, back_title.as_str()),
            (
                self.history_forward_id,
                forward_enabled,
                forward_title.as_str(),
            ),
        ] {
            let Some(id) = id else {
                continue;
            };
            if enabled {
                mutations.clear_attribute(id, blitz_dom::qual_name!("disabled"));
                mutations.set_attribute(id, blitz_dom::qual_name!("aria-disabled"), "false");
            } else {
                mutations.set_attribute(id, blitz_dom::qual_name!("disabled"), "");
                mutations.set_attribute(id, blitz_dom::qual_name!("aria-disabled"), "true");
            }
            mutations.set_attribute(id, blitz_dom::qual_name!("title"), title);
        }
        mutations.flush();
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
            if self.navigate_to_book_url(&url) {
                navigated = true;
                continue;
            }
            if let Some(target) = external_browser_url(&url) {
                open_in_browser(&target);
                navigated = true;
            }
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

        self.navigate_to_chapter_target(chapter_index, fragment.as_deref())
    }

    fn navigate_to_toc(&mut self) -> bool {
        let Some(chapter_index) = self.toc_chapter else {
            return false;
        };
        self.navigate_to_chapter_target(chapter_index, None)
    }

    fn navigate_to_chapter_target(&mut self, chapter_index: usize, fragment: Option<&str>) -> bool {
        let section_id = format!("newepub-chapter-{chapter_index}");
        let Some(section_node) = self.inner.get_element_by_id(&section_id) else {
            return false;
        };
        let target_id = fragment
            .filter(|fragment| !fragment.is_empty())
            .and_then(|fragment| {
                let decoded = percent_decode_str(fragment).decode_utf8_lossy();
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
            let Some(rect) = dom::client_bounding_rect(doc, target_id) else {
                return false;
            };
            (current.x, target_scroll_y(rect.y, current.y))
        };
        self.scroll_viewport_to(current_x, target_y);
        let after = self.viewport_position();
        self.record_navigation(before, after);
        self.persist_position_at(after.y);
        self.update_scrollbar();
        true
    }

    fn persist_position_at(&mut self, scroll_y: f64) {
        if self.position_key.is_empty() {
            return;
        }
        if let Err(error) = self.positions.record(&self.position_key, scroll_y) {
            eprintln!("newepub: could not save reading position: {error:#}");
        }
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
        self.update_history_buttons();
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
        self.persist_position_at(target.y);
        self.update_scrollbar();
        self.update_history_buttons();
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

        self.pending_initial_zoom = None;
        if self.pending_zoom_anchor.is_none() {
            let viewport_height = f64::from(self.inner.viewport().logical_size().1);
            let scroll_y = self.inner.viewport_scroll().y;
            self.pending_zoom_anchor = Some(scroll_y + viewport_height * 0.5);
        }
        {
            let doc: &mut BaseDocument = &mut self.inner;
            doc.zoom_to(next);
        }
        if let Err(error) = self.settings.set_zoom(next) {
            eprintln!("newepub: could not save zoom level: {error:#}");
        }
        self.request_redraw();
    }

    fn toggle_fullscreen(&mut self) {
        let entering = !self.distraction_applied;
        self.fullscreen_requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(entering);
        self.proxy.wake_up();
    }

    fn apply_pinch_requests(&mut self) {
        let requests = {
            let mut queue = self
                .pinch_requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *queue)
        };
        for delta in requests {
            self.pinch_accum += delta;
        }
        const PINCH_STEP: f64 = 0.06;
        while self.pinch_accum.abs() >= PINCH_STEP {
            let action = if self.pinch_accum > 0.0 {
                ZoomAction::In
            } else {
                ZoomAction::Out
            };
            self.pinch_accum -= self.pinch_accum.signum() * PINCH_STEP;
            self.apply_zoom(action);
        }
    }

    fn apply_distraction_mode(&mut self) {
        let active = self.distraction_mode.load(Ordering::Relaxed);
        if active == self.distraction_applied {
            return;
        }
        self.distraction_applied = active;
        if active {
            self.menu.close(&mut self.inner);
            self.selection_menu.close(&mut self.inner);
        }
        let root_id = self.inner.root_element().id;
        {
            let mut mutations = self.inner.mutate();
            if active {
                mutations.set_attribute(root_id, dynamic_attr("data-newepub-distraction"), "true");
                mutations.set_attribute(
                    root_id,
                    dynamic_attr("data-newepub-chrome-hidden"),
                    "true",
                );
            } else {
                mutations.clear_attribute(root_id, dynamic_attr("data-newepub-distraction"));
                mutations.clear_attribute(root_id, dynamic_attr("data-newepub-chrome-hidden"));
            }
            mutations.flush();
        }
        self.menu.set_fullscreen_state(&mut self.inner, active);
        self.chrome_visible = !active;
        self.request_redraw();
    }

    fn set_chrome_visible(&mut self, visible: bool) {
        if !self.distraction_applied || self.chrome_visible == visible {
            return;
        }
        self.chrome_visible = visible;
        let root_id = self.inner.root_element().id;
        {
            let mut mutations = self.inner.mutate();
            if visible {
                mutations.clear_attribute(root_id, dynamic_attr("data-newepub-chrome-hidden"));
            } else {
                mutations.set_attribute(
                    root_id,
                    dynamic_attr("data-newepub-chrome-hidden"),
                    "true",
                );
            }
            mutations.flush();
        }
        self.request_redraw();
    }

    fn scroll_page(&mut self, direction: f64) {
        let page = f64::from(self.inner.viewport().logical_size().1) * 0.88;
        let current = self.inner.viewport_scroll();
        self.scroll_viewport_to(current.x, current.y + direction * page.max(48.0));
        self.update_scrollbar();
    }

    fn is_interactive_at(&self, x: f32, y: f32) -> bool {
        let mut current = self.inner.element_from_point(x, y);
        while let Some(node_id) = current {
            let Some(node) = self.inner.get_node(node_id) else {
                break;
            };
            if let Some(el) = node.element_data() {
                let tag: &str = el.name.local.as_ref();
                if matches!(
                    tag,
                    "a" | "button" | "input" | "select" | "textarea" | "label" | "summary"
                ) {
                    return true;
                }
            }
            current = node.parent;
        }
        false
    }

    fn perform_tap_zone(&mut self, x: f64, y: f64) {
        let width = f64::from(self.inner.viewport().logical_size().0);
        if width <= 0.0 {
            return;
        }
        if x < width * 0.3 {
            self.scroll_page(-1.0);
        } else if x > width * 0.7 {
            self.scroll_page(1.0);
        } else if self.distraction_applied {
            let visible = self.chrome_visible;
            self.set_chrome_visible(!visible);
        }
        let _ = y;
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
        if self.search.sync_input(&mut self.inner) {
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
            if self.search.start_pending_progressive(&mut self.inner) {
                self.record_current_search();
            }
            self.clear_search_debounce();
        }
    }

    fn record_current_search(&mut self) {
        let query = self.search.current_query().trim();
        if query.is_empty() {
            return;
        }
        if let Err(error) = self.settings.add_recent_search(query) {
            eprintln!("newepub: could not save search history: {error:#}");
        }
    }

    fn handle_key(&mut self, key: &BlitzKeyEvent) -> bool {
        if self.line_size.is_open() {
            match &key.key {
                Key::Named(NamedKey::Escape) => {
                    self.line_size.close(&mut self.inner);
                    self.request_redraw();
                    return true;
                }
                Key::Named(NamedKey::Enter) => {
                    self.apply_line_size_dialog();
                    return true;
                }
                _ => {}
            }
            return !self.line_size.input_is_focused(&self.inner);
        }
        if self.menu.is_open() && matches!(&key.key, Key::Named(NamedKey::Escape)) {
            self.menu.close(&mut self.inner);
            self.request_redraw();
            return true;
        }
        if self.selection_menu.is_open() && matches!(&key.key, Key::Named(NamedKey::Escape)) {
            self.selection_menu.close(&mut self.inner);
            self.request_redraw();
            return true;
        }
        if self.notes.is_open() && matches!(&key.key, Key::Named(NamedKey::Escape)) {
            self.notes.close(&mut self.inner);
            self.request_redraw();
            return true;
        }

        if is_dark_mode_shortcut(key) {
            self.menu.close(&mut self.inner);
            self.toggle_dark_mode();
            return true;
        }
        if is_open_shortcut(key) {
            self.menu.close(&mut self.inner);
            self.choose_and_queue_book();
            return true;
        }

        let text_input_focused = self.search.is_open() && self.search.input_is_focused(&self.inner);
        let primary_modifier = key
            .modifiers
            .intersects(Modifiers::CONTROL | Modifiers::META)
            && !key.modifiers.contains(Modifiers::ALT);
        let is_c = matches!(&key.key, Key::Character(text) if text.eq_ignore_ascii_case("c"))
            || key.code == Code::KeyC;
        if primary_modifier && is_c && !text_input_focused && self.copy_selection() {
            return true;
        }
        let is_a = matches!(&key.key, Key::Character(text) if text.eq_ignore_ascii_case("a"))
            || key.code == Code::KeyA;
        if primary_modifier && is_a && !text_input_focused && self.welcome.is_none() {
            let viewport = self.inner.viewport().logical_size();
            let x = f64::from(viewport.0) * 0.5;
            let y = f64::from(viewport.1) * 0.5;
            let selected =
                self.text_selection
                    .select_chapter_at(&mut self.inner, x as f32, y as f32)
                    || self.text_selection.select_all_chapters(&mut self.inner);
            if selected {
                self.selection_menu.close(&mut self.inner);
                self.clear_selection_scroll_timer();
                self.request_redraw();
            }
            return true;
        }

        let find_modifier = primary_modifier;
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
                    if self.search.is_history_open() {
                        self.search.hide_history(&mut self.inner);
                    } else {
                        self.search.close(&mut self.inner);
                        self.clear_search_debounce();
                    }
                    self.request_redraw();
                    return true;
                }
                Key::Named(NamedKey::Enter) => {
                    let direction = if key.modifiers.contains(Modifiers::SHIFT) {
                        -1
                    } else {
                        1
                    };
                    self.search.sync_input(&mut self.inner);
                    self.search.step(&mut self.inner, direction);
                    self.clear_search_debounce();
                    self.record_current_search();
                    self.request_redraw();
                    return true;
                }
                _ => {}
            }
            if self.search.input_is_focused(&self.inner) {
                return false;
            }
        }

        if matches!(&key.key, Key::Named(NamedKey::Escape))
            && (self.inner.has_text_selection()
                || self.text_selection.active_pointer().is_some()
                || self.selection_right_click)
        {
            self.text_selection.clear(&mut self.inner);
            self.clear_selection_scroll_timer();
            self.selection_pointer = None;
            self.selection_right_click = false;
            self.selection_menu.close(&mut self.inner);
            self.request_redraw();
            return true;
        }

        self.handle_scroll_key(key)
    }

    fn choose_and_queue_book(&mut self) {
        if let Some(path) = choose_epub_file() {
            self.queue_open_book(path, OpenDestination::SpawnWindow);
        }
    }

    fn queue_open_book(&self, path: PathBuf, destination: OpenDestination) {
        *PENDING_OPEN
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some(PendingOpen { path, destination });
        self.request_redraw();
    }

    fn refresh_recent_views(&mut self) {
        let recent = self.settings.recent_books().to_vec();
        self.menu.set_recent_books(&mut self.inner, &recent);
        if let Some(welcome) = self.welcome.as_mut() {
            welcome.set_recent_books(&mut self.inner, &recent);
        }
    }

    fn open_recent_book(&mut self, index: usize) -> bool {
        let Some(path) = self.settings.recent_books().get(index).map(PathBuf::from) else {
            return false;
        };
        if !path.is_file() {
            if let Err(error) = self.settings.remove_recent_book(&path) {
                eprintln!("newepub: could not save recent books: {error:#}");
            }
            self.refresh_recent_views();
            return false;
        }
        if let Err(error) = self.settings.add_recent_book(&path) {
            eprintln!("newepub: could not save recent books: {error:#}");
        }
        self.refresh_recent_views();
        self.queue_open_book(path, OpenDestination::ReplaceInWindow);
        true
    }

    fn delete_recent_book(&mut self, index: usize) {
        let Some(path) = self.settings.recent_books().get(index).map(PathBuf::from) else {
            return;
        };
        if let Err(error) = self.settings.remove_recent_book(&path) {
            eprintln!("newepub: could not save recent books: {error:#}");
        }
        self.refresh_recent_views();
    }

    fn welcome_control_at(&self, x: f32, y: f32) -> Option<WelcomeControl> {
        self.welcome.as_ref()?;
        welcome::control_at(&self.inner, x, y)
    }

    fn welcome_confirm_delete(&mut self, index: usize) -> bool {
        let Some(welcome) = self.welcome.as_mut() else {
            return false;
        };
        welcome.confirm_delete(&mut self.inner, index)
    }

    fn toggle_dark_mode(&mut self) {
        self.menu.toggle_dark(&mut self.inner);
        if let Err(error) = self.settings.set_dark_mode(self.menu.is_dark()) {
            eprintln!("newepub: could not save settings: {error:#}");
        }
        self.request_redraw();
    }

    fn toggle_force_dark_text(&mut self) {
        if self.position_key.is_empty() {
            return;
        }
        self.menu.toggle_force_dark(&mut self.inner);
        if let Err(error) = self
            .book_settings
            .set_force_dark_text(&self.position_key, self.menu.is_force_dark())
        {
            eprintln!("newepub: could not save book settings: {error:#}");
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
        self.selection_menu.close(&mut self.inner);
        self.stop_autoscroll();
        self.menu_pointer = Some(control);
        true
    }

    fn start_text_selection(
        &mut self,
        pointer: &blitz_traits::events::BlitzPointerEvent,
        timestamp: Timestamp,
    ) -> bool {
        if self.welcome.is_some() {
            self.text_selection.reset_click_chain();
            return false;
        }
        let allow =
            pointer.is_mouse() && !self.is_interactive_at(pointer.client_x(), pointer.client_y());
        if !allow {
            self.text_selection.reset_click_chain();
            return false;
        }
        let started = self
            .text_selection
            .begin_left(&mut self.inner, pointer, timestamp, true);
        if started {
            self.last_selection_scroll_tick = Instant::now();
            self.request_redraw();
        }
        started
    }

    fn copy_selection(&self) -> bool {
        if let Some(text) = self.inner.get_selected_text()
            && !text.is_empty()
        {
            self.proxy
                .send_event(BlitzShellEvent::SetClipboardText { text });
            true
        } else {
            false
        }
    }

    fn finish_selection_pointer(&mut self, x: f64, y: f64) -> bool {
        let Some(pressed) = self.selection_pointer.take() else {
            return false;
        };
        if selection::control_at(&self.inner, x as f32, y as f32) == Some(pressed) {
            match pressed {
                SelectionControl::Copy => {
                    if let Some(text) = self.inner.get_selected_text()
                        && !text.is_empty()
                    {
                        self.proxy
                            .send_event(BlitzShellEvent::SetClipboardText { text });
                    }
                }
                SelectionControl::Menu => {}
            }
            self.selection_menu.close(&mut self.inner);
            self.request_redraw();
        }
        true
    }

    fn finish_menu_pointer(&mut self, x: f64, y: f64) -> bool {
        let Some(pressed) = self.menu_pointer.take() else {
            return false;
        };
        if menu::control_at(&self.inner, x as f32, y as f32) == Some(pressed) {
            match pressed {
                MenuControl::Bar | MenuControl::Popup => {
                    self.menu.reset_recent_delete_confirmation(&mut self.inner);
                }
                MenuControl::HistoryBack => {
                    self.menu.close(&mut self.inner);
                    self.travel_history(-1);
                }
                MenuControl::HistoryForward => {
                    self.menu.close(&mut self.inner);
                    self.travel_history(1);
                }
                MenuControl::File => self.menu.toggle_file(&mut self.inner),
                MenuControl::View => self.menu.toggle_view(&mut self.inner),
                MenuControl::Edit => self.menu.toggle_edit(&mut self.inner),
                MenuControl::Toc => {
                    self.menu.close(&mut self.inner);
                    self.navigate_to_toc();
                }
                MenuControl::Open => {
                    self.menu.close(&mut self.inner);
                    self.choose_and_queue_book();
                }
                MenuControl::Recent => {
                    let recent = self.settings.recent_books().to_vec();
                    self.menu.toggle_recent(&mut self.inner, &recent);
                }
                MenuControl::RecentBook(index) => {
                    if self.open_recent_book(index) {
                        self.menu.close(&mut self.inner);
                    }
                }
                MenuControl::RecentDelete(index) => {
                    if self.menu.confirm_recent_delete(&mut self.inner, index) {
                        self.delete_recent_book(index);
                    }
                }
                MenuControl::DarkMode => {
                    self.menu.close(&mut self.inner);
                    self.toggle_dark_mode();
                }
                MenuControl::ForceDarkText => {
                    self.menu.close(&mut self.inner);
                    self.toggle_force_dark_text();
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
                MenuControl::Fullscreen => {
                    self.menu.close(&mut self.inner);
                    self.toggle_fullscreen();
                }
                MenuControl::LineSize => {
                    self.menu.close(&mut self.inner);
                    self.stop_autoscroll();
                    self.line_size
                        .open(&mut self.inner, self.settings.line_length());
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
        self.selection_menu.close(&mut self.inner);
        match control {
            FindControl::Input => {
                self.search.hide_history(&mut self.inner);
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
                    self.search.hide_history(&mut self.inner);
                    self.search.sync_input(&mut self.inner);
                    self.search.step(&mut self.inner, -1);
                    self.record_current_search();
                }
                FindControl::Next => {
                    self.search.hide_history(&mut self.inner);
                    self.search.sync_input(&mut self.inner);
                    self.search.step(&mut self.inner, 1);
                    self.record_current_search();
                }
                FindControl::Case => {
                    self.search.hide_history(&mut self.inner);
                    self.search.sync_input(&mut self.inner);
                    self.search.toggle_case(&mut self.inner);
                }
                FindControl::Word => {
                    self.search.hide_history(&mut self.inner);
                    self.search.sync_input(&mut self.inner);
                    self.search.toggle_word(&mut self.inner);
                }
                FindControl::Cancel => {
                    self.search.cancel_active_search(&mut self.inner);
                }
                FindControl::History => {
                    let recent = self.settings.recent_searches().to_vec();
                    self.search.toggle_history(&mut self.inner, &recent);
                }
                FindControl::HistoryItem => {
                    if let Some(index) =
                        search::history_item_index_at(&self.inner, x as f32, y as f32)
                        && let Some(query) = self.settings.recent_searches().get(index).cloned()
                    {
                        self.search.apply_history_query(&mut self.inner, &query);
                        self.record_current_search();
                    }
                }
                FindControl::HistoryDelete => {
                    if let Some(index) =
                        search::history_delete_index_at(&self.inner, x as f32, y as f32)
                        && self.search.confirm_history_delete(&mut self.inner, index)
                    {
                        let query = self.settings.recent_searches().get(index).cloned();
                        if let Some(query) = query
                            && let Err(error) = self.settings.remove_recent_search(&query)
                        {
                            eprintln!("newepub: could not save search history: {error:#}");
                        }
                        let recent = self.settings.recent_searches().to_vec();
                        self.search.refresh_history(&mut self.inner, &recent);
                    }
                }
                FindControl::HistoryPopup => {}
                FindControl::Close => {
                    self.search.close(&mut self.inner);
                }
                FindControl::Input | FindControl::Bar => {}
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
                let direction = if *named == NamedKey::PageDown {
                    1.0
                } else {
                    -1.0
                };
                self.scroll_page(direction);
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

    fn update_selection_scroll_timer(&mut self) {
        let viewport_height = f64::from(self.inner.viewport().logical_size().1);
        let velocity = self.text_selection.scroll_velocity(viewport_height);
        let mut tick = self
            .selection_tick
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if velocity.abs() > 1.0 {
            let now = Instant::now();
            self.last_selection_scroll_tick = now;
            *tick = Some(now + Duration::from_millis(16));
            drop(tick);
            self.proxy.wake_up();
        } else {
            *tick = None;
        }
    }

    fn clear_selection_scroll_timer(&mut self) {
        *self
            .selection_tick
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    fn apply_selection_autoscroll(&mut self) {
        let viewport_height = f64::from(self.inner.viewport().logical_size().1);
        let velocity = self.text_selection.scroll_velocity(viewport_height);
        if velocity.abs() <= 1.0 {
            self.clear_selection_scroll_timer();
            return;
        }
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_selection_scroll_tick)
            .as_secs_f64()
            .clamp(0.0, 0.05);
        self.last_selection_scroll_tick = now;
        if dt > 0.0 {
            let current = self.inner.viewport_scroll();
            let max_scroll = self.max_viewport_scroll().1;
            let target = (current.y + velocity * dt).clamp(0.0, max_scroll);
            if (target - current.y).abs() > 0.01 {
                self.scroll_viewport_to(current.x, target);
                self.text_selection.extend_after_scroll(&mut self.inner);
                self.update_scrollbar();
            }
        }
        *self
            .selection_tick
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some(now + Duration::from_millis(16));
        self.proxy.wake_up();
    }

    fn sync_recent_books_from_disk(&mut self) {
        if self.last_recent_sync.elapsed() < RECENT_SYNC_THROTTLE {
            return;
        }
        self.last_recent_sync = Instant::now();
        if !self.settings.refresh_recent_books() {
            return;
        }
        self.refresh_recent_views();
        self.request_redraw();
    }
}

impl Document for ReaderDocument {
    fn inner(&self) -> DocGuard<'_> {
        DocGuard::Ref(&self.inner)
    }

    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        DocGuardMut::Ref(&mut self.inner)
    }

    fn handle_ui_event(&mut self, mut event: UiEvent) {
        if let UiEventData::Wheel(wheel) = &mut event.data
            && !wheel.mods.contains(Modifiers::CONTROL)
        {
            scale_wheel_delta(&mut wheel.delta);
        }
        let mut pending_touch_tap = None;
        let handled = match &event.data {
            UiEventData::Wheel(wheel) if wheel.mods.contains(Modifiers::CONTROL) => {
                self.handle_wheel_zoom(wheel)
            }
            UiEventData::PointerDown(pointer) if self.line_size.is_open() => {
                let control = if pointer.button == MouseEventButton::Main {
                    line_size::control_at(&self.inner, pointer.client_x(), pointer.client_y())
                } else {
                    None
                };
                if control == Some(LineSizeControl::Input) {
                    false
                } else {
                    if let Some(control) = control {
                        self.line_pointer = Some(control);
                    }
                    true
                }
            }
            UiEventData::PointerUp(pointer) if self.line_size.is_open() => {
                if self.line_pointer.is_some() {
                    self.finish_line_pointer(
                        f64::from(pointer.client_x()),
                        f64::from(pointer.client_y()),
                    )
                } else {
                    false
                }
            }
            UiEventData::PointerCancel(_) if self.line_size.is_open() => {
                self.line_pointer = None;
                true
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
                let selection_control = if pointer.button == MouseEventButton::Main {
                    selection::control_at(&self.inner, pointer.client_x(), pointer.client_y())
                } else {
                    None
                };
                let note_control = if pointer.button == MouseEventButton::Main {
                    notes::control_at(&self.inner, pointer.client_x(), pointer.client_y())
                } else {
                    None
                };
                let welcome_control = if pointer.button == MouseEventButton::Main {
                    self.welcome_control_at(pointer.client_x(), pointer.client_y())
                } else {
                    None
                };
                if self.welcome.is_some()
                    && !matches!(welcome_control, Some(WelcomeControl::RecentDelete(_)))
                    && let Some(welcome) = self.welcome.as_mut()
                {
                    welcome.reset_delete_confirmation(&mut self.inner);
                }
                let on_ui = menu_control.is_some()
                    || find_control.is_some()
                    || selection_control.is_some()
                    || note_control.is_some()
                    || welcome_control.is_some()
                    || self.welcome.is_some()
                    || self.menu.is_open()
                    || self.search.is_history_open()
                    || self.selection_menu.is_open()
                    || self.notes.is_open();
                if pointer.is_finger() && !on_ui {
                    self.touch_tap = Some(TouchTapState {
                        pointer_id: pointer.id,
                        start_x: x,
                        start_y: y,
                        moved: false,
                        started: Instant::now(),
                        interactive: self.is_interactive_at(pointer.client_x(), pointer.client_y()),
                    });
                }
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
                } else if pointer.button == MouseEventButton::Main && self.search.is_history_open()
                {
                    self.search.hide_history(&mut self.inner);
                    self.request_redraw();
                    true
                } else if let Some(control) = selection_control {
                    self.stop_autoscroll();
                    self.selection_pointer = Some(control);
                    true
                } else if let Some(control) = note_control {
                    self.stop_autoscroll();
                    self.note_pointer = Some(control);
                    true
                } else if pointer.button == MouseEventButton::Main && self.notes.is_open() {
                    self.notes.close(&mut self.inner);
                    self.request_redraw();
                    true
                } else if let Some(control) = welcome_control {
                    self.stop_autoscroll();
                    self.welcome_pointer = Some(control);
                    true
                } else if pointer.button == MouseEventButton::Secondary {
                    self.text_selection.begin_right(pointer.id);
                    self.clear_selection_scroll_timer();
                    self.stop_autoscroll();
                    self.selection_pointer = None;
                    if self.inner.has_text_selection() && self.inner.get_selected_text().is_some() {
                        self.selection_menu.show(&mut self.inner, x, y);
                    } else {
                        self.selection_menu.close(&mut self.inner);
                    }
                    self.selection_right_click = true;
                    self.request_redraw();
                    true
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
                    if self.selection_menu.is_open() {
                        self.selection_menu.close(&mut self.inner);
                        self.request_redraw();
                    }
                    if let Some((source, target)) = self.footnote_link_at(x as f32, y as f32) {
                        self.stop_autoscroll();
                        self.pending_note_click = Some((source, target));
                        true
                    } else if self.begin_scrollbar_drag(x, y) {
                        true
                    } else {
                        self.start_text_selection(pointer, event.timestamp)
                    }
                } else if pointer.button != MouseEventButton::Main {
                    self.text_selection.reset_click_chain();
                    true
                } else {
                    false
                }
            }
            UiEventData::PointerMove(pointer) => {
                let x = f64::from(pointer.client_x());
                let y = f64::from(pointer.client_y());
                if pointer.is_finger()
                    && let Some(tap) = &mut self.touch_tap
                    && tap.pointer_id == pointer.id
                    && ((x - tap.start_x).abs() > 8.0 || (y - tap.start_y).abs() > 8.0)
                {
                    tap.moved = true;
                }
                if self.distraction_applied {
                    if y <= 28.0 {
                        self.set_chrome_visible(true);
                    } else if y > 46.0 && !self.menu.is_open() {
                        self.set_chrome_visible(false);
                    }
                }
                if self.text_selection.active_pointer() == Some(pointer.id) {
                    if pointer.is_mouse() && pointer.buttons.contains(MouseEventButtons::Primary) {
                        self.text_selection.pointer_move(&mut self.inner, pointer);
                        self.update_selection_scroll_timer();
                        self.request_redraw();
                    }
                    true
                } else if self.text_selection.right_is_active(pointer.id) {
                    true
                } else if self.scrollbar.drag_grab.is_some() && self.autoscroll.is_none() {
                    self.drag_scrollbar(y)
                } else if self.autoscroll.is_some() {
                    self.update_autoscroll_pointer(x, y);
                    true
                } else if pointer.is_mouse()
                    && pointer.buttons != MouseEventButtons::None
                    && !pointer.buttons.contains(MouseEventButtons::Primary)
                {
                    true
                } else {
                    false
                }
            }
            UiEventData::PointerUp(pointer) => {
                let x = f64::from(pointer.client_x());
                let y = f64::from(pointer.client_y());
                if pointer.is_finger()
                    && self
                        .touch_tap
                        .as_ref()
                        .is_some_and(|tap| tap.pointer_id == pointer.id)
                {
                    let tap = self.touch_tap.take().expect("checked above");
                    if !tap.moved
                        && !tap.interactive
                        && tap.started.elapsed() <= std::time::Duration::from_millis(350)
                    {
                        pending_touch_tap = Some((tap.start_x, tap.start_y));
                    }
                }
                if self.text_selection.active_pointer() == Some(pointer.id) {
                    self.text_selection.end_left(pointer.id);
                    self.clear_selection_scroll_timer();
                    self.request_redraw();
                    true
                } else if self.text_selection.right_is_active(pointer.id) {
                    self.text_selection.end_right(pointer.id);
                    self.selection_right_click = false;
                    true
                } else if let Some(pressed) = self.welcome_pointer.take() {
                    if self.welcome_control_at(x as f32, y as f32) == Some(pressed) {
                        match pressed {
                            WelcomeControl::Open => self.choose_and_queue_book(),
                            WelcomeControl::RecentBook(index) => {
                                self.open_recent_book(index);
                            }
                            WelcomeControl::RecentDelete(index) => {
                                if self.welcome_confirm_delete(index) {
                                    self.delete_recent_book(index);
                                }
                            }
                        }
                    }
                    self.request_redraw();
                    true
                } else if self.menu_pointer.is_some() {
                    self.finish_menu_pointer(x, y)
                } else if self.find_pointer.is_some() {
                    self.finish_find_pointer(x, y)
                } else if self.selection_pointer.is_some() {
                    self.finish_selection_pointer(x, y)
                } else if self.selection_right_click {
                    self.selection_right_click = false;
                    true
                } else if self.note_pointer.is_some() {
                    self.finish_note_pointer(x, y)
                } else if let Some((source, target)) = self.pending_note_click.take() {
                    self.selection_menu.close(&mut self.inner);
                    self.notes.open(&mut self.inner, source, target);
                    self.request_redraw();
                    true
                } else if self.autoscroll.is_some() {
                    // Releasing middle mouse keeps Firefox-style autoscroll active;
                    // any later click or Escape stops it.
                    true
                } else if self.scrollbar.drag_grab.is_some() {
                    self.scrollbar.drag_grab = None;
                    true
                } else if pointer.button != MouseEventButton::Main {
                    true
                } else {
                    false
                }
            }
            UiEventData::PointerCancel(pointer) => {
                if self
                    .touch_tap
                    .as_ref()
                    .is_some_and(|tap| tap.pointer_id == pointer.id)
                {
                    self.touch_tap = None;
                    true
                } else if self.text_selection.cancel_left(&mut self.inner, pointer.id) {
                    self.clear_selection_scroll_timer();
                    self.request_redraw();
                    true
                } else if self.text_selection.cancel_right(pointer.id) {
                    self.selection_right_click = false;
                    true
                } else if self.welcome_pointer.take().is_some() {
                    true
                } else if self.menu_pointer.take().is_some() {
                    true
                } else if self.find_pointer.take().is_some() {
                    true
                } else if self.selection_pointer.take().is_some() {
                    true
                } else if self.selection_right_click {
                    self.selection_right_click = false;
                    true
                } else if self.note_pointer.take().is_some()
                    || self.pending_note_click.take().is_some()
                {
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

        if handled {
            if matches!(
                &event.data,
                UiEventData::PointerDown(_) | UiEventData::PointerCancel(_)
            ) {
                self.fragment_click = None;
            }
            if matches!(&event.data, UiEventData::PointerDown(_))
                && self.text_selection.active_pointer().is_none()
            {
                self.text_selection.reset_click_chain();
            }
        } else {
            let fragment_target = self.update_fragment_click(&event);
            let before_fragment_position = self.viewport_position();
            {
                let doc: &mut BaseDocument = &mut self.inner;
                EventDriver::new(&mut *doc, NoopEventHandler).handle_ui_event(event);
            }
            if let Some(target_id) = fragment_target
                && self.scroll_target_below_menu(target_id)
            {
                let after = self.viewport_position();
                self.record_navigation(before_fragment_position, after);
                self.persist_position_at(after.y);
                self.update_scrollbar();
            }
        }

        if !handled && let Some((x, y)) = pending_touch_tap {
            self.perform_tap_zone(x, y);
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
        apply_pending_initial_zoom(&mut self.inner, &mut self.pending_initial_zoom);
        self.sync_recent_books_from_disk();
        self.apply_selection_autoscroll();
        self.apply_distraction_mode();
        self.apply_pinch_requests();
        self.sync_search_input();
        self.apply_due_search();
        if self.search.step_progressive_search(&mut self.inner) {
            self.request_redraw();
        }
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
        self.update_history_buttons();
    }
}

impl Drop for ReaderDocument {
    fn drop(&mut self) {
        if self.restore_scroll_y.is_some() || self.position_key.is_empty() {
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
    fn recognizes_open_shortcut_and_epub_extension() {
        let open = key_event(Key::Character("o".into()), Code::KeyO, Modifiers::CONTROL);
        let alt = key_event(
            Key::Character("o".into()),
            Code::KeyO,
            Modifiers::CONTROL | Modifiers::ALT,
        );
        assert!(is_open_shortcut(&open));
        assert!(!is_open_shortcut(&alt));
        assert!(is_epub_file(Path::new("/books/Lantern.EPUB")));
        assert!(is_epub_file(Path::new("book.epub")));
        assert!(!is_epub_file(Path::new("book.pdf")));
        assert!(!is_epub_file(Path::new("book")));
    }

    #[test]
    fn only_http_links_open_in_the_default_browser() {
        let https = Url::parse("https://example.com/book").unwrap();
        let http = Url::parse("http://example.com/").unwrap();
        let file = Url::parse("file:///tmp/book/chapter.xhtml").unwrap();
        let script = Url::parse("javascript:alert(1)").unwrap();
        assert_eq!(
            external_browser_url(&https),
            Some("https://example.com/book".to_string())
        );
        assert_eq!(
            external_browser_url(&http),
            Some("http://example.com/".to_string())
        );
        assert_eq!(external_browser_url(&file), None);
        assert_eq!(external_browser_url(&script), None);
    }

    #[test]
    fn applies_saved_zoom_after_the_window_viewport_replaces_it() {
        let mut doc = HtmlDocument::from_html(
            "<!doctype html><html><body>Book</body></html>",
            DocumentConfig {
                viewport: Some(blitz_traits::shell::Viewport::new(
                    800,
                    600,
                    1.0,
                    blitz_traits::shell::ColorScheme::Light,
                )),
                ..Default::default()
            },
        );
        doc.resolve_at_time_origin();
        let mut pending = Some(1.4);
        apply_pending_initial_zoom(&mut doc, &mut pending);
        assert!((doc.viewport().zoom() - 1.4).abs() < f32::EPSILON);
        assert!(pending.is_none());

        doc.zoom_to(1.0);
        apply_pending_initial_zoom(&mut doc, &mut pending);
        assert!((doc.viewport().zoom() - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn scales_non_control_wheel_scroll_delta() {
        let mut lines = BlitzWheelDelta::Lines(1.0, -2.0);
        scale_wheel_delta(&mut lines);
        assert!(matches!(lines, BlitzWheelDelta::Lines(x, y) if x == 1.5 && y == -3.0));

        let mut pixels = BlitzWheelDelta::Pixels(10.0, 20.0);
        scale_wheel_delta(&mut pixels);
        assert!(matches!(pixels, BlitzWheelDelta::Pixels(x, y) if x == 15.0 && y == 30.0));
    }

    #[test]
    fn same_page_fragment_targets_land_below_the_menu_bar() {
        let doc = HtmlDocument::from_html(
            r##"<!doctype html><html><body>
                <a id="ref" href="#citation-1">1</a>
                <p id="citation-1">Citation</p>
            </body></html>"##,
            DocumentConfig {
                base_url: Some("file:///tmp/book/reader.html".to_string()),
                ..Default::default()
            },
        );
        let target = doc.get_element_by_id("citation-1").unwrap();
        assert_eq!(
            same_document_fragment_target(&doc, "#citation-1"),
            Some(target)
        );
        assert_eq!(
            same_document_fragment_target(&doc, "reader.html#citation-1"),
            Some(target)
        );
        assert_eq!(same_document_fragment_target(&doc, "#missing"), None);
        assert_eq!(
            same_document_fragment_target(&doc, "chapter.xhtml#citation-1"),
            None
        );
        assert_eq!(target_scroll_y(120.0, 500.0), 590.0);
        assert_eq!(target_scroll_y(10.0, 0.0), 0.0);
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
