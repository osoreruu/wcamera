//! wcamera — live webcam preview straight to your screen.
//!
//! Capture runs on its own thread (blocking camera reads, JPEG decoding and
//! YUV conversion), while the UI thread only blits the newest frame into a
//! `softbuffer` surface. No frame is ever queued: if the display cannot keep
//! up, stale frames are simply overwritten, which keeps latency minimal.

mod app;
mod capture;
mod cli;
mod convert;
mod frame;
mod modes;
mod render;

use std::sync::{mpsc, Arc};

use anyhow::{anyhow, Context, Result};
use clap::Parser;
use nokhwa::utils::{ApiBackend, CameraFormat, CameraIndex};
use winit::event_loop::EventLoop;

use crate::app::{App, UserEvent, KEY_HELP};
use crate::capture::{CaptureConfig, CaptureEvent, Command, Setup, Shared};
use crate::cli::Cli;
use crate::modes::{choose_mode, mode_label};
use crate::render::Fit;

fn main() -> Result<()> {
    let cli = Cli::parse();

    if cli.list {
        return list_cameras();
    }

    // The event loop must be created on the main thread, and creating it early
    // lets the capture thread wake it as soon as the first frame is ready.
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .context("could not create the event loop")?;
    let proxy = event_loop.create_proxy();

    let shared = Arc::new(Shared::new());
    let (command_tx, command_rx) = mpsc::channel();
    let (setup_tx, setup_rx) = mpsc::channel();
    let device = parse_device(&cli.device);
    let config = CaptureConfig {
        device: device.clone(),
        threads: usize::from(cli.threads),
    };
    capture::spawn_capture_thread(
        config,
        Arc::clone(&shared),
        command_rx,
        setup_tx,
        move |event: CaptureEvent| {
            // The event loop is gone once the window is closed; nothing to do.
            let _ = proxy.send_event(UserEvent::Capture(event));
        },
    )
    .context("could not start the capture thread")?;

    // Wait for the camera to open and report its modes.
    let (camera_name, modes) = match recv_setup(&setup_rx)? {
        Setup::Modes { camera_name, modes } => (camera_name, modes),
        Setup::Started { .. } => unreachable!("the capture thread sent Started before Modes"),
    };

    let selection = choose_mode(&modes, cli.resolution, cli.fps, cli.format);

    if cli.list_modes {
        print_modes(
            &camera_name,
            &device,
            &modes,
            selection.as_ref().ok().copied(),
        );
        if let Err(err) = &selection {
            eprintln!("note: {err}");
        }
        return Ok(());
    }

    let index = selection.map_err(|err| anyhow!(err))?;
    command_tx
        .send(Command::Start { index })
        .context("the capture thread stopped unexpectedly")?;

    let (index, actual) = match recv_setup(&setup_rx)? {
        Setup::Started { index, format } => (index, format),
        Setup::Modes { .. } => unreachable!("the capture thread sent Modes twice"),
    };

    eprintln!("wcamera: {camera_name} — {}", mode_label(&actual));
    eprintln!("{KEY_HELP}");

    let fit = if cli.stretch {
        Fit::Stretch
    } else {
        Fit::Contain
    };
    let mut app = App::new(
        shared,
        Arc::new(modes),
        index,
        command_tx,
        fit,
        cli.fullscreen,
        cli.stats,
    );
    event_loop
        .run_app(&mut app)
        .context("the window event loop failed")?;
    Ok(())
}

/// Receive one startup handshake message, flattening the nested error type.
fn recv_setup(rx: &mpsc::Receiver<Result<Setup, String>>) -> Result<Setup> {
    match rx
        .recv()
        .context("the capture thread stopped unexpectedly before starting")?
    {
        Ok(setup) => Ok(setup),
        Err(err) => Err(anyhow!(err)),
    }
}

/// Interpret `--device` as a numeric index unless it looks like a path.
fn parse_device(value: &str) -> CameraIndex {
    let value = value.trim();
    match value.parse::<u32>() {
        Ok(index) => CameraIndex::Index(index),
        Err(_) => CameraIndex::String(value.to_string()),
    }
}

fn device_label(index: &CameraIndex) -> String {
    match index {
        CameraIndex::Index(i) => i.to_string(),
        CameraIndex::String(s) => s.clone(),
    }
}

fn list_cameras() -> Result<()> {
    let cameras = nokhwa::query(ApiBackend::Auto).context("could not enumerate cameras")?;
    if cameras.is_empty() {
        println!("No cameras found.");
        return Ok(());
    }
    println!("Available cameras:");
    for camera in &cameras {
        println!(
            "  [{}] {} ({})",
            device_label(camera.index()),
            camera.human_name(),
            camera.description()
        );
    }
    Ok(())
}

fn print_modes(
    camera_name: &str,
    device: &CameraIndex,
    modes: &[CameraFormat],
    selected: Option<usize>,
) {
    println!("Camera: {camera_name} ({})", device_label(device));
    println!("Modes ({}):", modes.len());
    for (i, mode) in modes.iter().enumerate() {
        let marker = if Some(i) == selected { "*" } else { " " };
        println!("  {marker} {i:>2}  {}", mode_label(mode));
    }
    println!("\n  * = selected with the current filters");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_device_index_or_path() {
        assert_eq!(parse_device("0"), CameraIndex::Index(0));
        assert_eq!(parse_device(" 2 "), CameraIndex::Index(2));
        assert_eq!(
            parse_device("/dev/video0"),
            CameraIndex::String("/dev/video0".to_string())
        );
    }

    #[test]
    fn formats_device_labels() {
        assert_eq!(device_label(&CameraIndex::Index(0)), "0");
        assert_eq!(
            device_label(&CameraIndex::String("/dev/video2".to_string())),
            "/dev/video2"
        );
    }
}
