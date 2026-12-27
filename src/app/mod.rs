//! Native application lifecycle: one winit window hosting one Servo WebView.

use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use servo::{
    Code as ServoCode, Cursor, Key as ServoKey, KeyState, KeyboardEvent, Location as ServoLocation,
    Modifiers as ServoModifiers, MouseButton as ServoMouseButton, MouseButtonAction,
    NamedKey as ServoNamedKey, WheelMode,
};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{
    Key as WinitKey, KeyCode, KeyLocation as WinitLocation, ModifiersState,
    NamedKey as WinitNamedKey, PhysicalKey,
};
use winit::window::{CursorIcon, Window, WindowAttributes, WindowId};

use crate::reader::Session;
use crate::renderer::{ServoHost, UserEvent};

const INITIAL_WIDTH: f64 = 1120.0;
const INITIAL_HEIGHT: f64 = 780.0;
const MIN_WIDTH: f64 = 560.0;
const MIN_HEIGHT: f64 = 400.0;

pub fn run(session: Session) -> Result<()> {
    // Servo's networking stack expects a process-wide rustls crypto provider.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .context("creating the window event loop")?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();

    let mut app = App {
        session: Some(session),
        proxy,
        running: None,
    };
    event_loop
        .run_app(&mut app)
        .context("running the reader window")?;
    Ok(())
}

struct App {
    session: Option<Session>,
    proxy: EventLoopProxy<UserEvent>,
    running: Option<Running>,
}

struct Running {
    // Field order matters: the WebView must be released before the window.
    host: ServoHost,
    window: Arc<Window>,
    _session: Session,
    proxy: EventLoopProxy<UserEvent>,
    selftest_pending: bool,
    modifiers: ModifiersState,
    last_cursor: Option<CursorIcon>,
}

const SELFTEST_SCRIPT: &str = r#"window.__newepubSelfTest
  ? window.__newepubSelfTest.run()
  : JSON.stringify({ ok: false, error: "self-test API missing" })"#;

impl Running {
    fn update_cursor(&mut self) {
        let icon = cursor_icon(self.host.cursor());
        if self.last_cursor != Some(icon) {
            self.window.set_cursor(icon);
            self.last_cursor = Some(icon);
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.running.is_some() {
            return;
        }
        let Some(session) = self.session.take() else {
            return;
        };

        let attributes = WindowAttributes::default()
            .with_title(session.window_title())
            .with_inner_size(LogicalSize::new(INITIAL_WIDTH, INITIAL_HEIGHT))
            .with_min_inner_size(LogicalSize::new(MIN_WIDTH, MIN_HEIGHT));

        match start_reader(event_loop, &self.proxy, &session, attributes) {
            Ok((window, host)) => {
                let selftest_pending = session.test_mode();
                let running = Running {
                    host,
                    window,
                    _session: session,
                    proxy: self.proxy.clone(),
                    selftest_pending,
                    modifiers: ModifiersState::empty(),
                    last_cursor: None,
                };
                running.window.request_redraw();
                running.host.spin();
                self.running = Some(running);
            }
            Err(error) => {
                eprintln!("newepub: failed to start the reader: {error:#}");
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        let Some(state) = &mut self.running else {
            return;
        };

        if let UserEvent::SelfTestResult(report) = event {
            println!("{report}");
            event_loop.exit();
            return;
        }

        state.host.spin();

        if matches!(event, UserEvent::LoadComplete) && state.selftest_pending {
            state.selftest_pending = false;
            let proxy = state.proxy.clone();
            state.host.evaluate_javascript(SELFTEST_SCRIPT, move |result| {
                let report = match result {
                    Ok(servo::JSValue::String(report)) => report,
                    Ok(other) => format!(
                        "{{\"ok\":false,\"error\":\"unexpected self-test result: {other:?}\"}}"
                    ),
                    Err(error) => {
                        format!("{{\"ok\":false,\"error\":\"self-test evaluation failed: {error:?}\"}}")
                    }
                };
                let _ = proxy.send_event(UserEvent::SelfTestResult(report));
            });
        }

        state.update_cursor();
        state.window.request_redraw();
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(state) = &mut self.running else {
            return;
        };

        // Let Servo finish pending work before dispatching the next event, as in
        // the canonical Servo winit embedding example.
        state.host.spin();
        state.update_cursor();

        match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
            }
            WindowEvent::RedrawRequested => {
                state.host.paint_and_present();
                state.update_cursor();
            }
            WindowEvent::Resized(size) => {
                state.host.resize(size);
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                state.host.set_scale_factor(scale_factor);
            }
            WindowEvent::Focused(focused) => {
                state.host.set_focused(focused);
            }
            WindowEvent::CursorMoved { position, .. } => {
                let scale = state.window.scale_factor();
                state.host.pointer_moved(position, scale);
            }
            WindowEvent::CursorLeft { .. } => {
                state.host.pointer_left();
            }
            WindowEvent::MouseInput {
                state: button_state,
                button,
                ..
            } => {
                let action = match button_state {
                    ElementState::Pressed => MouseButtonAction::Down,
                    ElementState::Released => MouseButtonAction::Up,
                };
                state.host.mouse_button(action, servo_mouse_button(button));
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y, mode) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => {
                        // One wheel notch is roughly three text lines; 76 CSS px
                        // per line matches the Servo embedding examples.
                        (x as f64 * 76.0, y as f64 * 76.0, WheelMode::DeltaPixel)
                    }
                    MouseScrollDelta::PixelDelta(PhysicalPosition { x, y }) => {
                        (x, y, WheelMode::DeltaPixel)
                    }
                };
                state
                    .host
                    .wheel(x, y, mode, servo_modifiers(state.modifiers));
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                state.modifiers = modifiers.state();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let keyboard_event = KeyboardEvent::new_without_event(
                    match event.state {
                        ElementState::Pressed => KeyState::Down,
                        ElementState::Released => KeyState::Up,
                    },
                    servo_key(&event.logical_key),
                    servo_code(event.physical_key),
                    servo_location(event.location),
                    servo_modifiers(state.modifiers),
                    event.repeat,
                    false,
                );
                state.host.keyboard(keyboard_event);
            }
            _ => {}
        }
    }
}

fn start_reader(
    event_loop: &ActiveEventLoop,
    proxy: &EventLoopProxy<UserEvent>,
    session: &Session,
    attributes: WindowAttributes,
) -> Result<(Arc<Window>, ServoHost)> {
    let window = Arc::new(
        event_loop
            .create_window(attributes)
            .map_err(|error| anyhow!("creating the reader window: {error}"))?,
    );
    let host = ServoHost::new(&window, proxy.clone(), session.entry_url().clone())?;
    Ok((window, host))
}

fn servo_mouse_button(button: MouseButton) -> ServoMouseButton {
    match button {
        MouseButton::Left => ServoMouseButton::Primary,
        MouseButton::Right => ServoMouseButton::Secondary,
        MouseButton::Middle => ServoMouseButton::Auxiliary,
        MouseButton::Back => ServoMouseButton::Back,
        MouseButton::Forward => ServoMouseButton::Forward,
        MouseButton::Other(number) => ServoMouseButton::Other(number),
    }
}

fn servo_modifiers(modifiers: ModifiersState) -> ServoModifiers {
    let mut result = ServoModifiers::empty();
    if modifiers.shift_key() {
        result |= ServoModifiers::SHIFT;
    }
    if modifiers.control_key() {
        result |= ServoModifiers::CONTROL;
    }
    if modifiers.alt_key() {
        result |= ServoModifiers::ALT;
    }
    if modifiers.super_key() {
        result |= ServoModifiers::META;
    }
    result
}

fn servo_key(key: &WinitKey) -> ServoKey {
    match key {
        WinitKey::Character(text) => ServoKey::Character(text.to_string()),
        WinitKey::Named(WinitNamedKey::Space) => ServoKey::Character(" ".to_string()),
        WinitKey::Named(named) => format!("{named:?}")
            .parse::<ServoNamedKey>()
            .map(ServoKey::Named)
            .unwrap_or(ServoKey::Named(ServoNamedKey::Unidentified)),
        _ => ServoKey::Named(ServoNamedKey::Unidentified),
    }
}

fn servo_code(key: PhysicalKey) -> ServoCode {
    let PhysicalKey::Code(code) = key else {
        return ServoCode::Unidentified;
    };
    match code {
        KeyCode::Space => ServoCode::Space,
        other => format!("{other:?}")
            .parse::<ServoCode>()
            .unwrap_or(ServoCode::Unidentified),
    }
}

fn servo_location(location: WinitLocation) -> ServoLocation {
    match location {
        WinitLocation::Standard => ServoLocation::Standard,
        WinitLocation::Left => ServoLocation::Left,
        WinitLocation::Right => ServoLocation::Right,
        WinitLocation::Numpad => ServoLocation::Numpad,
    }
}

fn cursor_icon(cursor: Cursor) -> CursorIcon {
    match cursor {
        Cursor::Pointer => CursorIcon::Pointer,
        Cursor::Text | Cursor::VerticalText => CursorIcon::Text,
        Cursor::Progress | Cursor::Wait => CursorIcon::Progress,
        Cursor::Crosshair => CursorIcon::Crosshair,
        Cursor::Grab => CursorIcon::Grab,
        Cursor::Grabbing => CursorIcon::Grabbing,
        Cursor::NotAllowed => CursorIcon::NotAllowed,
        Cursor::NoDrop => CursorIcon::NoDrop,
        Cursor::Help => CursorIcon::Help,
        Cursor::ZoomIn => CursorIcon::ZoomIn,
        Cursor::ZoomOut => CursorIcon::ZoomOut,
        Cursor::Cell => CursorIcon::Cell,
        Cursor::ContextMenu => CursorIcon::ContextMenu,
        Cursor::Alias => CursorIcon::Alias,
        Cursor::Copy => CursorIcon::Copy,
        Cursor::Move | Cursor::AllScroll => CursorIcon::Move,
        Cursor::EResize | Cursor::EwResize => CursorIcon::EResize,
        Cursor::WResize => CursorIcon::WResize,
        Cursor::NResize | Cursor::NsResize => CursorIcon::NResize,
        Cursor::SResize => CursorIcon::SResize,
        Cursor::NeResize | Cursor::NeswResize => CursorIcon::NeResize,
        Cursor::NwResize | Cursor::NwseResize => CursorIcon::NwResize,
        Cursor::SeResize => CursorIcon::SeResize,
        Cursor::SwResize => CursorIcon::SwResize,
        Cursor::ColResize => CursorIcon::ColResize,
        Cursor::RowResize => CursorIcon::RowResize,
        _ => CursorIcon::Default,
    }
}
