//! Who gets a key press when a WKWebView is a subview of a winit window?
//!
//! Opens a window with a web view in it, posts synthetic key presses through AppKit's
//! queue and prints which side saw each: winit (`host: <key>`) or the page (`page: <key>`).
//! This is the experiment behind WV-0003 in `docs/design/decisions/webview.md`.
//! Run: `cargo run -p edom-webview --example keys`.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use edom_webview::{Config, Event, Key, KeyTarget, WebViews};
    use winit::application::ApplicationHandler;
    use winit::event::{ElementState, StartCause, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
    use winit::window::{Window, WindowId};

    const PAGE: &str = "data:text/html,<body><input id=i autofocus><p>hello</p></body>";
    const SCRIPT: &str = "document.addEventListener('keydown', e => \
        window.webkit.messageHandlers.edom.postMessage('page: ' + e.key), true);";

    struct App {
        window: Option<Window>,
        web: Option<WebViews>,
        /// Whether the filter sends plain keys to the page.
        page_mode: Rc<Cell<bool>>,
        step: usize,
        next: Instant,
    }

    fn key(characters: &str, key_code: u16) -> Key {
        Key {
            characters: characters.to_owned(),
            key_code,
            ..Key::default()
        }
    }

    impl App {
        fn step(&mut self, event_loop: &ActiveEventLoop) {
            let Some(web) = self.web.as_mut() else { return };
            println!("   key window: {}", web.is_key_window());
            match self.step {
                0 => {
                    println!("-- 1: host has the keyboard, filter says host; typing a");
                    web.post_key(&key("a", 0));
                }
                1 => {
                    println!("-- 2: web view made first responder, filter says host; typing b");
                    web.focus(Some(1));
                    println!("   focused: {:?}", web.focused());
                    web.post_key(&key("b", 11));
                }
                2 => {
                    println!("   focused after: {:?}", web.focused());
                    println!("-- 3: filter says page; typing c");
                    self.page_mode.set(true);
                    web.post_key(&key("c", 8));
                }
                3 => {
                    println!("   focused after: {:?}", web.focused());
                    println!("-- 4: page mode, Escape is kept by the host");
                    web.post_key(&key("\u{1b}", 53));
                }
                4 => {
                    println!("   focused after: {:?}", web.focused());
                    println!("-- 5: page mode, Cmd-h is kept by the host");
                    web.focus(Some(1));
                    web.post_key(&Key {
                        command: true,
                        ..key("h", 4)
                    });
                }
                5 => {
                    println!("-- 6: page mode, typing d into the page again");
                    web.post_key(&key("d", 2));
                }
                _ => {
                    println!(
                        "   focused at the end: {:?}, key window: {}",
                        web.focused(),
                        web.is_key_window()
                    );
                    event_loop.exit();
                    return;
                }
            }
            self.step += 1;
            self.next = Instant::now() + Duration::from_millis(120);
        }
    }

    impl ApplicationHandler for App {
        fn new_events(&mut self, event_loop: &ActiveEventLoop, _cause: StartCause) {
            if let Some(web) = self.web.as_mut() {
                for event in web.take_events() {
                    match event {
                        Event::Message { body, .. } => println!("   {body}"),
                        Event::Policy { request, .. } => web.decide(request, true),
                        _ => {}
                    }
                }
            }
            if self.web.is_some() && Instant::now() >= self.next {
                self.step(event_loop);
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(20),
            ));
        }

        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            if self.window.is_some() {
                return;
            }
            let window = event_loop
                .create_window(Window::default_attributes().with_title("keys spike"))
                .expect("a window");
            let mut web = WebViews::new(
                Config {
                    user_script: SCRIPT.to_owned(),
                    ..Config::default()
                },
                || {},
            )
            .expect("the main thread and a window");
            // An in-memory store with no cookies (WV-0024).
            web.create(1, "default", "");
            web.open_profile("default", &[]);
            web.place(1, 20.0, 20.0, 400.0, 200.0, true);
            web.load(1, PAGE);
            let page_mode = self.page_mode.clone();
            web.set_key_filter(move |key, focused| {
                println!("   filter: {key:?} focused {focused:?}");
                let kept = key.key_code == 53 || key.command;
                if page_mode.get() && !kept {
                    KeyTarget::View(1)
                } else {
                    KeyTarget::Host
                }
            });
            self.next = Instant::now() + Duration::from_millis(600);
            self.web = Some(web);
            self.window = Some(window);
        }

        fn window_event(
            &mut self,
            event_loop: &ActiveEventLoop,
            _id: WindowId,
            event: WindowEvent,
        ) {
            match event {
                WindowEvent::KeyboardInput { event, .. }
                    if event.state == ElementState::Pressed =>
                {
                    println!("   host: {:?}", event.logical_key);
                }
                WindowEvent::ModifiersChanged(mods) => {
                    println!("   host mods: {:?}", mods.state());
                }
                WindowEvent::CloseRequested => event_loop.exit(),
                _ => {}
            }
        }
    }

    pub fn main() {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        // No default menu, as in the shell: with it Cmd-h is the menu's Hide.
        let event_loop = EventLoop::builder()
            .with_default_menu(false)
            .build()
            .expect("an event loop");
        let mut app = App {
            window: None,
            web: None,
            page_mode: Rc::default(),
            step: 0,
            next: Instant::now(),
        };
        event_loop.run_app(&mut app).expect("the loop runs");
    }
}
