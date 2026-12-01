//! A web view and nothing else: a winit window filled by one WKWebView, with no editor, no
//! GPU surface under it and no injected script.
//!
//! It is the baseline for "is the web view slow, or is it what edom puts around it?". Try
//! the trackpad here (scroll, pinch, swipe back and forward) and in edom on the same page.
//! Run: `cargo run --release -p edom-webview --example bare -- https://en.wikipedia.org/wiki/WebKit`.
//! Close the window to quit.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use edom_webview::{Config, Event, WebViews};
    use winit::application::ApplicationHandler;
    use winit::event::{StartCause, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
    use winit::window::{Window, WindowId};

    struct App {
        url: String,
        proxy: EventLoopProxy<()>,
        window: Option<Window>,
        web: Option<WebViews>,
    }

    impl App {
        fn fill(&mut self) {
            let (Some(window), Some(web)) = (self.window.as_ref(), self.web.as_mut()) else {
                return;
            };
            let size = window.inner_size().to_logical::<f64>(window.scale_factor());
            web.place(1, 0.0, 0.0, size.width, size.height, true);
        }

        fn pump(&mut self) {
            let Some(web) = self.web.as_mut() else { return };
            for event in web.take_events() {
                if let Event::Policy { request, .. } = event {
                    web.decide(request, true);
                }
            }
        }
    }

    impl ApplicationHandler for App {
        fn new_events(&mut self, event_loop: &ActiveEventLoop, _cause: StartCause) {
            self.pump();
            event_loop.set_control_flow(ControlFlow::Wait);
        }

        fn user_event(&mut self, _event_loop: &ActiveEventLoop, (): ()) {
            self.pump();
        }

        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            if self.window.is_some() {
                return;
            }
            let window = event_loop
                .create_window(Window::default_attributes().with_title("bare web view"))
                .expect("a window");
            let proxy = self.proxy.clone();
            let mut web = WebViews::new(Config::default(), move || {
                let _ = proxy.send_event(());
            })
            .expect("the main thread and a window");
            // An in-memory store with no cookies (WV-0024).
            web.create(1, "default", "");
            web.open_profile("default", &[]);
            web.load(1, &self.url);
            web.focus(Some(1));
            self.web = Some(web);
            self.window = Some(window);
            self.fill();
        }

        fn window_event(
            &mut self,
            event_loop: &ActiveEventLoop,
            _id: WindowId,
            event: WindowEvent,
        ) {
            match event {
                WindowEvent::Resized(_) => self.fill(),
                WindowEvent::CloseRequested => event_loop.exit(),
                _ => {}
            }
        }
    }

    pub fn main() {
        let url = std::env::args()
            .nth(1)
            .unwrap_or_else(|| "https://en.wikipedia.org/wiki/WebKit".to_owned());
        let event_loop = EventLoop::<()>::with_user_event()
            .build()
            .expect("an event loop");
        let mut app = App {
            url,
            proxy: event_loop.create_proxy(),
            window: None,
            web: None,
        };
        event_loop.run_app(&mut app).expect("the loop runs");
    }
}
