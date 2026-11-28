use crate::media::{command_without_console, ffmpeg_executable, VideoInfo};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::Stdio,
    sync::mpsc::{self, Receiver, Sender, SyncSender},
    thread,
    time::Duration,
};

pub(crate) const PREVIEW_WIDTH: u32 = 960;

pub(crate) enum PreviewCommand {
    Start {
        generation: u64,
        path: PathBuf,
        time: f64,
        speed: f64,
        width: u32,
        height: u32,
    },
    Stop,
}

pub(crate) struct PreviewFrame {
    pub(crate) generation: u64,
    pub(crate) pixels: Vec<u8>,
    pub(crate) width: usize,
    pub(crate) height: usize,
}

pub(crate) struct PreviewDecoderError {
    pub(crate) generation: u64,
    pub(crate) message: String,
}

pub(crate) fn preview_dimensions(video: &VideoInfo) -> (u32, u32) {
    let normalized_rotation = video.rotation.rem_euclid(360.0);
    let swaps_dimensions =
        (normalized_rotation - 90.0).abs() < 1.0 || (normalized_rotation - 270.0).abs() < 1.0;
    let (source_width, source_height) = if swaps_dimensions {
        (video.height, video.width)
    } else {
        (video.width, video.height)
    };
    if source_width == 0 || source_height == 0 {
        return (PREVIEW_WIDTH, 540);
    }
    let height = ((PREVIEW_WIDTH as f64 * source_height as f64 / source_width as f64 / 2.0).round()
        * 2.0)
        .clamp(2.0, 8192.0) as u32;
    (PREVIEW_WIDTH, height)
}

pub(crate) fn create_preview_decoder() -> (
    Sender<PreviewCommand>,
    Receiver<PreviewFrame>,
    Receiver<PreviewDecoderError>,
) {
    let (command_tx, command_rx) = mpsc::channel();
    let (frame_tx, frame_rx) = mpsc::sync_channel(2);
    let (error_tx, error_rx) = mpsc::channel();
    thread::spawn(move || preview_decoder_worker(command_rx, frame_tx, error_tx));
    (command_tx, frame_rx, error_rx)
}

fn take_latest_preview_command(
    commands: &Receiver<PreviewCommand>,
    mut command: PreviewCommand,
) -> PreviewCommand {
    while let Ok(next) = commands.try_recv() {
        command = next;
    }
    command
}

fn preview_decoder_worker(
    commands: Receiver<PreviewCommand>,
    frames: SyncSender<PreviewFrame>,
    errors: Sender<PreviewDecoderError>,
) {
    loop {
        let Ok(command) = commands.recv() else {
            break;
        };
        let mut command = take_latest_preview_command(&commands, command);
        loop {
            if matches!(command, PreviewCommand::Stop) {
                break;
            }
            match run_preview_stream(&commands, &frames, &errors, command) {
                Some(next) => command = next,
                None => break,
            }
        }
    }
}

fn run_preview_stream(
    commands: &Receiver<PreviewCommand>,
    frames: &SyncSender<PreviewFrame>,
    errors: &Sender<PreviewDecoderError>,
    request: PreviewCommand,
) -> Option<PreviewCommand> {
    let PreviewCommand::Start {
        generation,
        path,
        time,
        speed,
        width,
        height,
    } = request
    else {
        return Some(request);
    };
    let frame_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4));
    let Some(frame_len) = frame_len else {
        let _ = errors.send(PreviewDecoderError {
            generation,
            message: "The preview frame size is invalid.".into(),
        });
        return None;
    };
    let mut child = match command_without_console(ffmpeg_executable())
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-ss"])
        .arg(format!("{time:.6}"))
        .args(["-readrate"])
        .arg(format!("{speed:.3}"))
        .arg("-i")
        .arg(path)
        .args(["-map", "0:v:0", "-an", "-sn", "-dn", "-vf"])
        .arg(format!("scale={width}:{height},format=rgba"))
        .args(["-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let _ = errors.send(PreviewDecoderError {
                generation,
                message: format!(
                    "Could not start FFmpeg for preview playback. Install FFmpeg or place ffmpeg.exe beside Videor.\n{error}"
                ),
            });
            return None;
        }
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = errors.send(PreviewDecoderError {
            generation,
            message: "FFmpeg did not provide a preview output stream.".into(),
        });
        return None;
    };
    let Some(mut stderr) = child.stderr.take() else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = errors.send(PreviewDecoderError {
            generation,
            message: "FFmpeg did not provide a preview error stream.".into(),
        });
        return None;
    };
    let frame_sender = frames.clone();
    let frame_reader = thread::spawn(move || loop {
        let mut pixels = vec![0; frame_len];
        if stdout.read_exact(&mut pixels).is_err() {
            break;
        }
        let frame = PreviewFrame {
            generation,
            pixels,
            width: width as usize,
            height: height as usize,
        };
        match frame_sender.try_send(frame) {
            Ok(()) | Err(mpsc::TrySendError::Full(_)) => {}
            Err(mpsc::TrySendError::Disconnected(_)) => break,
        }
    });
    let stderr_reader = thread::spawn(move || {
        let mut output = Vec::new();
        let _ = stderr.read_to_end(&mut output);
        output
    });
    loop {
        match commands.recv_timeout(Duration::from_millis(10)) {
            Ok(command) => {
                let command = take_latest_preview_command(commands, command);
                let _ = child.kill();
                let _ = child.wait();
                let _ = frame_reader.join();
                let _ = stderr_reader.join();
                return Some(command);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = frame_reader.join();
                let _ = stderr_reader.join();
                return None;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let _ = frame_reader.join();
                let stderr = stderr_reader.join().unwrap_or_default();
                if !status.success() {
                    let detail = String::from_utf8_lossy(&stderr);
                    let message = if detail.trim().is_empty() {
                        format!("FFmpeg could not decode preview playback (status {status}).")
                    } else {
                        format!("Could not decode preview playback:\n{detail}")
                    };
                    let _ = errors.send(PreviewDecoderError {
                        generation,
                        message,
                    });
                }
                return None;
            }
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = frame_reader.join();
                let _ = stderr_reader.join();
                let _ = errors.send(PreviewDecoderError {
                    generation,
                    message: format!("Could not monitor FFmpeg preview playback: {error}"),
                });
                return None;
            }
        }
    }
}

pub(crate) fn extract_preview(path: &Path, time: f64) -> Result<Vec<u8>, String> {
    let output = command_without_console(ffmpeg_executable())
        .args(["-hide_banner", "-loglevel", "error", "-ss"])
        .arg(format!("{time:.3}"))
        .arg("-i")
        .arg(path)
        .args(["-frames:v", "1", "-vf", "scale=960:-2", "-f", "image2pipe", "-vcodec", "png", "pipe:1"])
        .output()
        .map_err(|error| {
            format!(
                "FFmpeg was not found. Install FFmpeg, then restart Videor. In PowerShell, verify with: where.exe ffmpeg\nYou can also place ffmpeg.exe beside Videor.\n{error}"
            )
        })?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err(format!(
            "Could not decode this video frame:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(output.stdout)
}
