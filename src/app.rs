//! Window, event loop and presentation.

use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Instant;

use nokhwa::utils::CameraFormat;
use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Fullscreen, Window};

use crate::capture::{CaptureEvent, Command, Shared};
use crate::frame::Frame;
use crate::modes::mode_label;
use crate::render::{blit, Fit};

/// Events delivered to the winit event loop from the capture thread.
#[derive(Debug)]
pub enum UserEvent {
    Capture(CaptureEvent),
}

pub const KEY_HELP: &str = "\
Keys:
  Tab / → / R      next camera mode
  ← / [            previous camera mode
  S                toggle aspect fit (contain / stretch)
  F / F11          toggle fullscreen
  H                show this help
  Q / Esc          quit";

pub struct App {
    shared: Arc<Shared>,
    modes: Arc<Vec<CameraFormat>>,
    /// Index of the confirmed active mode.
    current: usize,
    /// Index of a mode switch that is in flight.
    pending: Option<usize>,
    commands: mpsc::Sender<Command>,
    fit: Fit,
    start_fullscreen: bool,
    stats: bool,

    window: Option<Rc<Window>>,
    // The context must outlive the surface.
    _context: Option<Context<Rc<Window>>>,
    surface: Option<Surface<Rc<Window>, Rc<Window>>>,
    surface_size: (u32, u32),
    frame: Option<Arc<Frame>>,

    // Statistics, sampled once per second.
    presented: u64,
    last_presented: u64,
    last_captured: u64,
    last_stats_at: Instant,
    display_fps: f64,
    capture_fps: f64,
}

impl App {
    pub fn new(
        shared: Arc<Shared>,
        modes: Arc<Vec<CameraFormat>>,
        initial_mode: usize,
        commands: mpsc::Sender<Command>,
        fit: Fit,
        start_fullscreen: bool,
        stats: bool,
    ) -> Self {
        Self {
            shared,
            modes,
            current: initial_mode,
            pending: None,
            commands,
            fit,
            start_fullscreen,
            stats,
            window: None,
            _context: None,
            surface: None,
            surface_size: (0, 0),
            frame: None,
            presented: 0,
            last_presented: 0,
            last_captured: 0,
            last_stats_at: Instant::now(),
            display_fps: 0.0,
            capture_fps: 0.0,
        }
    }

    fn title(&self) -> String {
        let mut title = format!("wcamera — {}", mode_label(&self.modes[self.current]));
        if self.stats {
            title.push_str(&format!(" • {:.1} fps", self.display_fps));
        }
        title
    }

    fn update_title(&self) {
        if let Some(window) = &self.window {
            window.set_title(&self.title());
        }
    }

    /// Initial window size: the camera resolution, shrunk to fit the monitor.
    fn initial_window_size(&self, event_loop: &ActiveEventLoop) -> LogicalSize<f64> {
        let mode = &self.modes[self.current];
        let (fw, fh) = (f64::from(mode.width()), f64::from(mode.height()));
        let Some(monitor) = event_loop
            .primary_monitor()
            .or_else(|| event_loop.available_monitors().next())
        else {
            return LogicalSize::new(fw, fh);
        };
        let scale = monitor.scale_factor();
        let max_w = f64::from(monitor.size().width) / scale * 0.88;
        let max_h = f64::from(monitor.size().height) / scale * 0.82;
        let factor = (max_w / fw).min(max_h / fh).min(1.0);
        LogicalSize::new(
            (fw * factor).round().max(160.0),
            (fh * factor).round().max(90.0),
        )
    }

    fn switch_relative(&mut self, delta: i32) {
        if self.modes.len() < 2 {
            return;
        }
        let base = self.pending.unwrap_or(self.current) as i32;
        let next = (base + delta).rem_euclid(self.modes.len() as i32) as usize;
        if self.pending == Some(next) {
            return;
        }
        self.pending = Some(next);
        // If the capture thread is gone the app is exiting anyway.
        let _ = self.commands.send(Command::SwitchMode(next));
    }

    fn toggle_fullscreen(&self) {
        let Some(window) = &self.window else { return };
        if window.fullscreen().is_some() {
            window.set_fullscreen(None);
        } else {
            window.set_fullscreen(Some(Fullscreen::Borderless(None)));
        }
    }

    fn on_key(&mut self, key: PhysicalKey, event_loop: &ActiveEventLoop) {
        let PhysicalKey::Code(code) = key else { return };
        match code {
            KeyCode::Escape | KeyCode::KeyQ => event_loop.exit(),
            KeyCode::KeyF | KeyCode::F11 => self.toggle_fullscreen(),
            KeyCode::Tab | KeyCode::ArrowRight | KeyCode::KeyR | KeyCode::BracketRight => {
                self.switch_relative(1);
            }
            KeyCode::ArrowLeft | KeyCode::BracketLeft => self.switch_relative(-1),
            KeyCode::KeyS => {
                self.fit = self.fit.toggled();
                if self.stats {
                    println!("fit → {}", self.fit.name());
                }
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            KeyCode::KeyH => println!("{KEY_HELP}"),
            _ => {}
        }
    }

    fn on_capture_event(&mut self, event: CaptureEvent, event_loop: &ActiveEventLoop) {
        match event {
            CaptureEvent::Frame => {
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            CaptureEvent::ModeSwitched { index, format } => {
                self.current = index;
                if self.pending == Some(index) {
                    self.pending = None;
                }
                self.update_title();
                if self.stats {
                    println!("mode → {}", mode_label(&format));
                }
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            CaptureEvent::ModeSwitchFailed { index, error } => {
                if self.pending == Some(index) {
                    self.pending = None;
                }
                self.update_title();
                let label = self
                    .modes
                    .get(index)
                    .map(mode_label)
                    .unwrap_or_else(|| format!("#{index}"));
                eprintln!("wcamera: could not switch to {label}: {error}");
            }
            CaptureEvent::CameraLost(error) => {
                eprintln!("wcamera: {error}");
                event_loop.exit();
            }
        }
    }

    fn tick_stats(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_stats_at).as_secs_f64();
        if elapsed < 1.0 {
            return;
        }
        let captured = self.shared.frames_captured();
        self.capture_fps = (captured - self.last_captured) as f64 / elapsed;
        self.display_fps = (self.presented - self.last_presented) as f64 / elapsed;
        self.last_captured = captured;
        self.last_presented = self.presented;
        self.last_stats_at = now;

        if self.stats {
            println!(
                "{:<28} capture {:5.1} fps | display {:5.1} fps | convert {:.2} ms",
                mode_label(&self.modes[self.current]),
                self.capture_fps,
                self.display_fps,
                self.shared.convert_nanos() as f64 / 1e6,
            );
            self.update_title();
        }
    }

    /// Copy the newest frame into the surface and present it.
    fn draw(&mut self) {
        // Pick up the latest frame published by the capture thread.
        if let Some(latest) = self.shared.latest() {
            let is_new = self.frame.as_ref().is_none_or(|f| f.seq != latest.seq);
            if is_new {
                self.frame = Some(latest);
            }
        }

        let (Some(window), Some(surface)) = (self.window.as_ref(), self.surface.as_mut()) else {
            return;
        };
        let size = window.inner_size();
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return;
        };
        let size_key = (width.get(), height.get());
        if self.surface_size != size_key {
            if let Err(err) = surface.resize(width, height) {
                eprintln!("wcamera: could not resize surface: {err}");
                return;
            }
            self.surface_size = size_key;
        }

        let mut buffer = match surface.buffer_mut() {
            Ok(buffer) => buffer,
            Err(err) => {
                eprintln!("wcamera: could not acquire window buffer: {err}");
                return;
            }
        };
        match self.frame.as_deref() {
            Some(frame) => blit(
                frame,
                &mut buffer,
                size_key.0 as usize,
                size_key.1 as usize,
                self.fit,
            ),
            None => buffer.fill(0),
        }
        window.pre_present_notify();
        match buffer.present() {
            Ok(()) => self.presented += 1,
            Err(err) => eprintln!("wcamera: could not present frame: {err}"),
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            if let Some(window) = &self.window {
                window.request_redraw();
            }
            return;
        }

        let attributes = Window::default_attributes()
            .with_title(self.title())
            .with_inner_size(self.initial_window_size(event_loop))
            .with_min_inner_size(LogicalSize::new(160.0, 90.0));
        let window = match event_loop.create_window(attributes) {
            Ok(window) => window,
            Err(err) => {
                eprintln!("wcamera: could not create window: {err}");
                event_loop.exit();
                return;
            }
        };
        if self.start_fullscreen {
            window.set_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        let window = Rc::new(window);
        let context = match Context::new(Rc::clone(&window)) {
            Ok(context) => context,
            Err(err) => {
                eprintln!("wcamera: could not connect to the display: {err}");
                event_loop.exit();
                return;
            }
        };
        let surface = match Surface::new(&context, Rc::clone(&window)) {
            Ok(surface) => surface,
            Err(err) => {
                eprintln!("wcamera: could not create drawing surface: {err}");
                event_loop.exit();
                return;
            }
        };

        self.frame = self.shared.latest();
        self.last_stats_at = Instant::now();
        window.request_redraw();
        self.window = Some(window);
        self._context = Some(context);
        self.surface = Some(surface);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Capture(event) => self.on_capture_event(event, event_loop),
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(_) => {
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && !event.repeat =>
            {
                self.on_key(event.physical_key, event_loop);
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // Sleep until the next event; frames arrive through the event proxy.
        event_loop.set_control_flow(ControlFlow::Wait);
        self.tick_stats();
    }
}
