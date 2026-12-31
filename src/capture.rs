//! Capture thread, decoder worker pool and the shared "latest frame" mailbox.
//!
//! The camera is opened, configured and read on one dedicated thread. Each
//! raw buffer is handed to a small pool of decoder threads, so JPEG decoding
//! (or YUV conversion) of several frames runs in parallel across CPU cores.
//! Decoded frames are published into a single-slot mailbox: the UI thread
//! always picks up the newest frame and stale ones are dropped, which keeps
//! latency low even when the display cannot keep up.
//!
//! The camera never leaves the capture thread; nokhwa's `Camera` handle is not
//! `Send`, and this design also keeps all blocking camera calls off the UI.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nokhwa::utils::{CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType};
use nokhwa::{Buffer, Camera};

use crate::convert::decode_frame;
use crate::frame::Frame;
use crate::modes::{mode_label, normalize_modes};

/// Every pixel format nokhwa can negotiate on any platform.
pub const ALL_FORMATS: &[FrameFormat] = &[
    FrameFormat::MJPEG,
    FrameFormat::YUYV,
    FrameFormat::NV12,
    FrameFormat::RAWRGB,
    FrameFormat::RAWBGR,
    FrameFormat::GRAY,
];

/// How many failed reads/decodes in a row before the camera is declared lost.
const MAX_CONSECUTIVE_ERRORS: u32 = 30;

/// State shared between the capture/decoder threads and the UI thread.
pub struct Shared {
    latest: Mutex<Option<Arc<Frame>>>,
    frames_captured: AtomicU64,
    convert_nanos: AtomicU64,
    consecutive_errors: AtomicU32,
    lost: AtomicBool,
}

impl Shared {
    pub fn new() -> Self {
        Self {
            latest: Mutex::new(None),
            frames_captured: AtomicU64::new(0),
            convert_nanos: AtomicU64::new(0),
            consecutive_errors: AtomicU32::new(0),
            lost: AtomicBool::new(false),
        }
    }

    /// Make `frame` the newest frame. Frames that finish decoding out of order
    /// are discarded; any frame not yet displayed is simply overwritten, so
    /// the UI always shows the freshest picture. Returns `true` if the frame
    /// was newer than the one already stored.
    fn publish(&self, frame: Frame) -> bool {
        let mut slot = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|old| old.seq >= frame.seq) {
            return false;
        }
        *slot = Some(Arc::new(frame));
        self.frames_captured.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Borrow the newest frame, if any.
    pub fn latest(&self) -> Option<Arc<Frame>> {
        self.latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Total number of frames decoded and published so far.
    pub fn frames_captured(&self) -> u64 {
        self.frames_captured.load(Ordering::Relaxed)
    }

    /// Time spent decoding/converting the most recently finished frame, in ns.
    pub fn convert_nanos(&self) -> u64 {
        self.convert_nanos.load(Ordering::Relaxed)
    }

    fn record_success(&self) {
        self.consecutive_errors.store(0, Ordering::Relaxed);
    }

    /// Count a failed read or decode and report the camera as lost once too
    /// many failures happen in a row.
    fn record_error(&self, on_event: &dyn Fn(CaptureEvent), message: String) {
        let failures = self.consecutive_errors.fetch_add(1, Ordering::Relaxed) + 1;
        if failures >= MAX_CONSECUTIVE_ERRORS && !self.lost.swap(true, Ordering::Relaxed) {
            on_event(CaptureEvent::CameraLost(message));
        }
    }

    fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }
}

impl Default for Shared {
    fn default() -> Self {
        Self::new()
    }
}

/// Everything the capture thread needs to open the camera.
#[derive(Debug, Clone)]
pub struct CaptureConfig {
    pub device: CameraIndex,
    /// Number of decoder worker threads (at least 1).
    pub threads: usize,
}

/// Startup handshake messages sent from the capture thread to `main`.
#[derive(Debug)]
pub enum Setup {
    /// The camera is open and these are all its modes.
    Modes {
        camera_name: String,
        modes: Vec<CameraFormat>,
    },
    /// The stream is running with this mode (index into `modes`).
    Started { index: usize, format: CameraFormat },
}

/// Commands sent from the UI thread to the capture thread.
#[derive(Debug)]
pub enum Command {
    /// Open the stream using the mode at this index in the normalized list.
    Start { index: usize },
    /// Switch to the mode at this index in the normalized list.
    SwitchMode(usize),
}

/// Notifications sent from the capture thread back to the UI thread.
#[derive(Debug)]
pub enum CaptureEvent {
    /// A fresh frame is waiting in [`Shared::latest`].
    Frame,
    /// The camera switched to a new mode.
    ModeSwitched { index: usize, format: CameraFormat },
    /// Switching modes failed; the previous mode is still active.
    ModeSwitchFailed { index: usize, error: String },
    /// The camera stopped delivering frames; the capture thread has exited.
    CameraLost(String),
}

/// Request the exact mode `mode` from nokhwa.
pub fn exact_request(mode: CameraFormat) -> RequestedFormat<'static> {
    RequestedFormat::with_formats(RequestedFormatType::Exact(mode), ALL_FORMATS)
}

/// Start the capture thread and its decoder workers.
///
/// Startup is synchronous through the `setup` channel:
/// 1. the thread opens the camera, enumerates its modes and sends
///    [`Setup::Modes`];
/// 2. it waits for [`Command::Start`], applies the mode, opens the stream and
///    sends [`Setup::Started`].
///
/// Errors during either step are reported as `Err(String)` on `setup`.
pub fn spawn_capture_thread(
    config: CaptureConfig,
    shared: Arc<Shared>,
    commands: mpsc::Receiver<Command>,
    setup: mpsc::Sender<Result<Setup, String>>,
    on_event: impl Fn(CaptureEvent) + Send + Clone + 'static,
) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("wcamera-capture".into())
        .spawn(move || {
            capture_thread(config, shared, commands, setup, on_event);
        })
}

fn capture_thread<E>(
    config: CaptureConfig,
    shared: Arc<Shared>,
    commands: mpsc::Receiver<Command>,
    setup: mpsc::Sender<Result<Setup, String>>,
    on_event: E,
) where
    E: Fn(CaptureEvent) + Send + Clone + 'static,
{
    let requested = RequestedFormat::with_formats(RequestedFormatType::None, ALL_FORMATS);
    let mut camera = match Camera::new(config.device.clone(), requested) {
        Ok(camera) => camera,
        Err(err) => {
            let _ = setup.send(Err(format!(
                "could not open camera '{}': {err} (run `wcamera --list` to see available cameras)",
                config.device
            )));
            return;
        }
    };

    let camera_name = camera.info().human_name();
    let mut modes = camera.compatible_camera_formats().unwrap_or_default();
    if modes.is_empty() {
        modes.push(camera.camera_format());
    }
    normalize_modes(&mut modes);

    // Hand the mode list to `main`, which picks the mode.
    if setup
        .send(Ok(Setup::Modes {
            camera_name,
            modes: modes.clone(),
        }))
        .is_err()
    {
        return;
    }
    let index = match commands.recv() {
        Ok(Command::Start { index }) => index,
        // The receiver was dropped (for example by `--list-modes`).
        _ => return,
    };
    let Some(&wanted) = modes.get(index) else {
        let _ = setup.send(Err(format!("mode #{index} does not exist")));
        return;
    };

    if camera.camera_format() != wanted {
        if let Err(err) = camera.set_camera_requset(exact_request(wanted)) {
            let _ = setup.send(Err(format!(
                "could not set mode {}: {err}",
                mode_label(&wanted)
            )));
            return;
        }
    }
    if let Err(err) = camera.open_stream() {
        let _ = setup.send(Err(format!("could not start the camera stream: {err}")));
        return;
    }

    // Trust what the camera actually negotiated.
    let actual = camera.camera_format();
    let current = modes.iter().position(|m| *m == actual).unwrap_or(index);
    if setup
        .send(Ok(Setup::Started {
            index: current,
            format: actual,
        }))
        .is_err()
    {
        return;
    }

    run_capture(
        &mut camera,
        &modes,
        current,
        &shared,
        &commands,
        &on_event,
        config.threads.max(1),
    );
}

/// A raw camera buffer waiting to be decoded.
struct Job {
    seq: u64,
    buffer: Buffer,
}

fn spawn_decode_workers<E>(
    count: usize,
    shared: &Arc<Shared>,
    on_event: &E,
) -> Vec<mpsc::SyncSender<Job>>
where
    E: Fn(CaptureEvent) + Send + Clone + 'static,
{
    let mut senders = Vec::with_capacity(count);
    for i in 0..count {
        // Capacity 1 per worker keeps memory tiny and applies back-pressure:
        // if every decoder is busy, the capture thread waits instead of
        // building up a queue of stale frames.
        let (tx, rx) = mpsc::sync_channel::<Job>(1);
        let worker_shared = Arc::clone(shared);
        let worker_event = on_event.clone();
        let spawned = thread::Builder::new()
            .name(format!("wcamera-decode-{i}"))
            .spawn(move || decode_worker(rx, worker_shared, worker_event));
        match spawned {
            Ok(_) => senders.push(tx),
            Err(err) => eprintln!("wcamera: could not start decoder thread: {err}"),
        }
    }
    senders
}

fn decode_worker<E>(jobs: mpsc::Receiver<Job>, shared: Arc<Shared>, on_event: E)
where
    E: Fn(CaptureEvent),
{
    while let Ok(job) = jobs.recv() {
        let started = Instant::now();
        let resolution = job.buffer.resolution();
        let decoded = decode_frame(
            job.seq,
            resolution.width(),
            resolution.height(),
            job.buffer.source_frame_format(),
            job.buffer.buffer(),
        );
        shared
            .convert_nanos
            .store(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        match decoded {
            Ok(frame) => {
                shared.record_success();
                if shared.publish(frame) {
                    on_event(CaptureEvent::Frame);
                }
            }
            Err(err) => {
                shared.record_error(&on_event, format!("failed to decode camera frames: {err}"))
            }
        }
    }
}

fn run_capture<E>(
    camera: &mut Camera,
    modes: &[CameraFormat],
    initial_mode: usize,
    shared: &Arc<Shared>,
    commands: &mpsc::Receiver<Command>,
    on_event: &E,
    worker_count: usize,
) where
    E: Fn(CaptureEvent) + Send + Clone + 'static,
{
    let workers = spawn_decode_workers(worker_count, shared, on_event);
    if workers.is_empty() {
        on_event(CaptureEvent::CameraLost(
            "could not start any decoder threads".to_string(),
        ));
        return;
    }

    let mut current = initial_mode;
    let mut seq = 0u64;
    let mut next_worker = 0usize;

    loop {
        // Handle pending mode switches before blocking on the next frame.
        loop {
            match commands.try_recv() {
                Ok(Command::SwitchMode(target)) => {
                    match switch_mode(camera, modes, current, target) {
                        Ok(format) => {
                            current = target;
                            shared.record_success();
                            on_event(CaptureEvent::ModeSwitched {
                                index: target,
                                format,
                            });
                        }
                        Err(error) => on_event(CaptureEvent::ModeSwitchFailed {
                            index: target,
                            error,
                        }),
                    }
                }
                Ok(Command::Start { .. }) => {}
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return,
            }
        }
        if shared.is_lost() {
            return;
        }

        let buffer = match camera.frame() {
            Ok(buffer) => buffer,
            Err(err) => {
                shared.record_error(on_event, format!("camera stopped delivering frames: {err}"));
                if shared.is_lost() {
                    return;
                }
                thread::sleep(Duration::from_millis(1));
                continue;
            }
        };

        seq += 1;
        let job = Job { seq, buffer };
        let sender = &workers[next_worker];
        if sender.send(job).is_err() {
            // A decoder thread panicked; the pool can no longer be trusted.
            on_event(CaptureEvent::CameraLost(
                "a frame decoder thread stopped unexpectedly".to_string(),
            ));
            return;
        }
        next_worker = (next_worker + 1) % workers.len();
    }
}

/// Reconfigure the camera for `modes[target]`, restoring the previous mode if
/// the driver rejects the change.
fn switch_mode(
    camera: &mut Camera,
    modes: &[CameraFormat],
    current: usize,
    target: usize,
) -> Result<CameraFormat, String> {
    let Some(&wanted) = modes.get(target) else {
        return Err(format!("mode #{target} does not exist"));
    };
    let _ = camera.stop_stream();
    let result = camera
        .set_camera_requset(exact_request(wanted))
        .and_then(|_| camera.open_stream());
    match result {
        Ok(()) => Ok(camera.camera_format()),
        Err(err) => {
            // Best effort: go back to the mode that was working before.
            if let Some(&previous) = modes.get(current) {
                let _ = camera.set_camera_requset(exact_request(previous));
                let _ = camera.open_stream();
            }
            Err(err.to_string())
        }
    }
}
