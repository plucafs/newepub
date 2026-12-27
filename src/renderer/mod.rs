//! Servo embedding: one window, one WebView, no framework in between.

use std::cell::RefCell;
use std::rc::Rc;

use anyhow::{Result, anyhow};
use euclid::{Point2D, Scale};
use servo::{
    CSSPixel, Cursor, EventLoopWaker, InputEvent, JSValue, JavaScriptEvaluationError,
    KeyboardEvent, LoadStatus, MouseButton, MouseButtonAction, MouseButtonEvent,
    MouseLeftViewportEvent, MouseMoveEvent, RenderingContext, Servo, ServoBuilder, WebView,
    WebViewBuilder, WebViewDelegate, WebViewPoint, WheelDelta, WheelEvent, WheelMode,
    WindowRenderingContext,
};
use url::Url;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event_loop::EventLoopProxy;
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::Window;

/// Events sent back to the winit event loop from Servo.
#[derive(Debug, Clone)]
pub enum UserEvent {
    /// Servo needs its event loop pumped (network, timers, load events, …).
    Wake,
    /// Servo has a freshly painted frame ready.
    Redraw,
    /// The page and all of its resources finished loading.
    LoadComplete,
    /// The optional startup self-test produced its JSON report.
    SelfTestResult(String),
}

#[derive(Clone)]
struct Waker {
    proxy: EventLoopProxy<UserEvent>,
}

impl Waker {
    fn new(proxy: EventLoopProxy<UserEvent>) -> Self {
        Self { proxy }
    }
}

impl EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }

    fn wake(&self) {
        let _ = self.proxy.send_event(UserEvent::Wake);
    }
}

struct FrameDelegate {
    proxy: EventLoopProxy<UserEvent>,
}

impl WebViewDelegate for FrameDelegate {
    fn notify_new_frame_ready(&self, _webview: WebView) {
        let _ = self.proxy.send_event(UserEvent::Redraw);
    }

    fn notify_load_status_changed(&self, _webview: WebView, status: LoadStatus) {
        if status == LoadStatus::Complete {
            let _ = self.proxy.send_event(UserEvent::LoadComplete);
        }
    }
}

/// Owns the Servo instance, its single WebView, and the window rendering context.
///
/// Field order is significant: Rust drops fields in declaration order, so the
/// WebView and its rendering context are torn down before the engine and the
/// native window they depend on.
pub struct ServoHost {
    webview: WebView,
    rendering_context: Rc<WindowRenderingContext>,
    servo: Servo,
    pointer: RefCell<Option<WebViewPoint>>,
}

impl ServoHost {
    pub fn new(window: &Window, proxy: EventLoopProxy<UserEvent>, entry_url: Url) -> Result<Self> {
        let display_handle = window
            .display_handle()
            .map_err(|error| anyhow!("getting display handle: {error}"))?;
        let window_handle = window
            .window_handle()
            .map_err(|error| anyhow!("getting window handle: {error}"))?;

        let rendering_context = Rc::new(
            WindowRenderingContext::new(display_handle, window_handle, window.inner_size())
                .map_err(|error| anyhow!("creating browser rendering context: {error:?}"))?,
        );
        rendering_context
            .make_current()
            .map_err(|error| anyhow!("activating browser rendering context: {error:?}"))?;

        let servo = ServoBuilder::default()
            .event_loop_waker(Box::new(Waker::new(proxy.clone())))
            .build();
        // Respects RUST_LOG when set; otherwise stays quiet unless Servo logs an error.
        servo.setup_logging();

        let webview = WebViewBuilder::new(&servo, rendering_context.clone())
            .url(entry_url)
            .hidpi_scale_factor(Scale::new(window.scale_factor() as f32))
            .delegate(Rc::new(FrameDelegate { proxy }))
            .build();

        Ok(Self {
            webview,
            rendering_context,
            servo,
            pointer: RefCell::new(None),
        })
    }

    /// Let Servo process pending engine work.
    pub fn spin(&self) {
        self.servo.spin_event_loop();
    }

    /// Paint the current WebView into the window surface.
    pub fn paint_and_present(&self) {
        self.webview.paint();
        self.rendering_context.present();
    }

    pub fn resize(&self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.rendering_context.resize(size);
        self.webview.resize(size);
    }

    pub fn set_scale_factor(&self, scale: f64) {
        self.webview
            .set_hidpi_scale_factor(Scale::new(scale as f32));
    }

    pub fn set_focused(&self, focused: bool) {
        self.webview.set_focused(focused);
    }

    pub fn cursor(&self) -> Cursor {
        self.webview.cursor()
    }

    /// Forward a cursor move. `position` and `scale` use winit's physical pixels.
    pub fn pointer_moved(&self, position: PhysicalPosition<f64>, scale: f64) {
        let point = page_point(position.x, position.y, scale);
        *self.pointer.borrow_mut() = Some(point);
        self.webview
            .notify_input_event(InputEvent::MouseMove(MouseMoveEvent::new(point)));
    }

    pub fn pointer_left(&self) {
        *self.pointer.borrow_mut() = None;
        self.webview
            .notify_input_event(InputEvent::MouseLeftViewport(
                MouseLeftViewportEvent::default(),
            ));
    }

    pub fn mouse_button(&self, action: MouseButtonAction, button: MouseButton) {
        let point = self
            .pointer
            .borrow()
            .unwrap_or_else(|| WebViewPoint::Page(Point2D::<f32, CSSPixel>::new(0.0, 0.0)));
        self.webview
            .notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                action, button, point,
            )));
    }

    pub fn wheel(&self, delta_x: f64, delta_y: f64, mode: WheelMode, modifiers: servo::Modifiers) {
        let Some(point) = *self.pointer.borrow() else {
            return;
        };
        let delta = WheelDelta {
            x: delta_x,
            y: delta_y,
            z: 0.0,
            mode,
        };
        self.webview
            .notify_input_event(InputEvent::Wheel(WheelEvent::new(delta, point, modifiers)));
    }

    pub fn keyboard(&self, event: KeyboardEvent) {
        self.webview.notify_input_event(InputEvent::Keyboard(event));
    }

    /// Evaluate a trusted host-side script in the page and return its result.
    pub fn evaluate_javascript(
        &self,
        script: &str,
        callback: impl FnOnce(Result<JSValue, JavaScriptEvaluationError>) + 'static,
    ) {
        self.webview.evaluate_javascript(script, callback);
    }
}

fn page_point(x: f64, y: f64, scale: f64) -> WebViewPoint {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    WebViewPoint::Page(Point2D::<f32, CSSPixel>::new(
        (x / scale) as f32,
        (y / scale) as f32,
    ))
}
