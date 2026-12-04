use crate::media::{command_without_console, ffmpeg_executable};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    SampleFormat, Stream, StreamConfig,
};
use std::{
    io::{BufReader, Read},
    path::PathBuf,
    process::{Child, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender, TryRecvError},
        Arc,
    },
    thread,
    time::Duration,
};

const PCM_BLOCK_FRAMES: usize = 2048;
const PCM_QUEUE_BLOCKS: usize = 4;

#[derive(Clone)]
pub(crate) struct AudioSegment {
    pub(crate) path: PathBuf,
    pub(crate) source_start: f64,
    pub(crate) source_end: f64,
    pub(crate) timeline_start: f64,
}

pub(crate) struct AudioPreviewRequest {
    pub(crate) segments: Vec<AudioSegment>,
    pub(crate) speed: f64,
    pub(crate) duration: f64,
}

pub(crate) struct AudioPreviewError {
    pub(crate) generation: u64,
    pub(crate) message: String,
}

enum AudioPreviewCommand {
    Start {
        generation: u64,
        request: AudioPreviewRequest,
    },
    Stop,
}

struct AudioPacket {
    generation: u64,
    samples: Vec<f32>,
}

struct AudioBuffer {
    receiver: Receiver<AudioPacket>,
    generation: Arc<AtomicU64>,
    packet: Option<AudioPacket>,
    index: usize,
}

impl AudioBuffer {
    fn next_sample(&mut self) -> f32 {
        loop {
            if self
                .packet
                .as_ref()
                .map(|packet| packet.generation != self.generation.load(Ordering::Relaxed))
                .unwrap_or(false)
            {
                self.packet = None;
                self.index = 0;
                continue;
            }
            if let Some(sample) = self
                .packet
                .as_ref()
                .and_then(|packet| packet.samples.get(self.index))
                .copied()
            {
                self.index += 1;
                return sample;
            }
            self.packet = None;
            self.index = 0;
            match self.receiver.try_recv() {
                Ok(packet) => {
                    self.packet = Some(packet);
                    self.index = 0;
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return 0.0,
            }
        }
    }
}

struct AudioOutput {
    _stream: Stream,
    sender: SyncSender<AudioPacket>,
    sample_rate: u32,
    channels: usize,
    generation: Arc<AtomicU64>,
}

pub(crate) struct AudioPreview {
    command_tx: Sender<AudioPreviewCommand>,
    error_rx: Receiver<AudioPreviewError>,
    generation: Arc<AtomicU64>,
}

impl AudioPreview {
    pub(crate) fn new() -> Self {
        let (command_tx, command_rx) = mpsc::channel();
        let (error_tx, error_rx) = mpsc::channel();
        let generation = Arc::new(AtomicU64::new(0));
        let worker_generation = Arc::clone(&generation);
        thread::spawn(move || audio_preview_worker(command_rx, error_tx, worker_generation));
        Self {
            command_tx,
            error_rx,
            generation,
        }
    }

    pub(crate) fn start(&self, request: AudioPreviewRequest) -> Result<u64, String> {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.command_tx
            .send(AudioPreviewCommand::Start {
                generation,
                request,
            })
            .map_err(|_| "The audio preview worker is no longer available.".to_string())?;
        Ok(generation)
    }

    pub(crate) fn stop(&self) -> Result<(), String> {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.command_tx
            .send(AudioPreviewCommand::Stop)
            .map_err(|_| "The audio preview worker is no longer available.".to_string())
    }

    pub(crate) fn current_generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub(crate) fn try_recv_error(&self) -> Result<AudioPreviewError, TryRecvError> {
        self.error_rx.try_recv()
    }
}

fn audio_preview_worker(
    commands: Receiver<AudioPreviewCommand>,
    errors: Sender<AudioPreviewError>,
    generation: Arc<AtomicU64>,
) {
    let mut output = None;
    loop {
        let Ok(command) = commands.recv() else {
            break;
        };
        let mut command = take_latest_audio_command(&commands, command);
        loop {
            match command {
                AudioPreviewCommand::Stop => break,
                AudioPreviewCommand::Start {
                    generation: request_generation,
                    request,
                } => {
                    if output.is_none() {
                        match create_audio_output(Arc::clone(&generation), errors.clone()) {
                            Ok(audio_output) => output = Some(audio_output),
                            Err(message) => {
                                let _ = errors.send(AudioPreviewError {
                                    generation: request_generation,
                                    message,
                                });
                                break;
                            }
                        }
                    }
                    let Some(audio_output) = output.as_ref() else {
                        let _ = errors.send(AudioPreviewError {
                            generation: request_generation,
                            message: "The audio output was not initialized.".into(),
                        });
                        break;
                    };
                    match run_audio_preview(
                        &commands,
                        &errors,
                        request_generation,
                        request,
                        audio_output,
                    ) {
                        Some(next) => command = take_latest_audio_command(&commands, next),
                        None => break,
                    }
                }
            }
        }
    }
}

fn take_latest_audio_command(
    commands: &Receiver<AudioPreviewCommand>,
    mut command: AudioPreviewCommand,
) -> AudioPreviewCommand {
    while let Ok(next) = commands.try_recv() {
        command = next;
    }
    command
}

fn create_audio_output(
    generation: Arc<AtomicU64>,
    errors: Sender<AudioPreviewError>,
) -> Result<AudioOutput, String> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("No default audio output device is available.")?;
    let supported_config = device
        .default_output_config()
        .map_err(|error| format!("Could not configure audio output: {error}"))?;
    let sample_format = supported_config.sample_format();
    let config: StreamConfig = supported_config.into();
    let channels = config.channels as usize;
    let sample_rate = config.sample_rate.0;
    let (sender, receiver) = mpsc::sync_channel(PCM_QUEUE_BLOCKS);
    let stream_generation = Arc::clone(&generation);
    let stream_error_generation = Arc::clone(&generation);
    let stream_error_sender = errors.clone();
    let stream_error_callback = move |error| {
        let _ = stream_error_sender.send(AudioPreviewError {
            generation: stream_error_generation.load(Ordering::Relaxed),
            message: format!("Audio output failed: {error}"),
        });
    };
    let stream = match sample_format {
        SampleFormat::F32 => {
            let mut buffer = AudioBuffer {
                receiver,
                generation: stream_generation,
                packet: None,
                index: 0,
            };
            device
                .build_output_stream(
                    &config,
                    move |data: &mut [f32], _| {
                        for sample in data {
                            *sample = buffer.next_sample();
                        }
                    },
                    stream_error_callback,
                    None,
                )
                .map_err(|error| format!("Could not open audio output: {error}"))?
        }
        SampleFormat::I16 => {
            let mut buffer = AudioBuffer {
                receiver,
                generation: stream_generation,
                packet: None,
                index: 0,
            };
            device
                .build_output_stream(
                    &config,
                    move |data: &mut [i16], _| {
                        for sample in data {
                            *sample =
                                (buffer.next_sample().clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                        }
                    },
                    stream_error_callback,
                    None,
                )
                .map_err(|error| format!("Could not open audio output: {error}"))?
        }
        SampleFormat::U16 => {
            let mut buffer = AudioBuffer {
                receiver,
                generation: stream_generation,
                packet: None,
                index: 0,
            };
            device
                .build_output_stream(
                    &config,
                    move |data: &mut [u16], _| {
                        for sample in data {
                            let value = buffer.next_sample().clamp(-1.0, 1.0);
                            *sample = ((value + 1.0) * 0.5 * u16::MAX as f32) as u16;
                        }
                    },
                    stream_error_callback,
                    None,
                )
                .map_err(|error| format!("Could not open audio output: {error}"))?
        }
        format => return Err(format!("Unsupported audio output format: {format:?}")),
    };
    stream
        .play()
        .map_err(|error| format!("Could not start audio output: {error}"))?;
    Ok(AudioOutput {
        _stream: stream,
        sender,
        sample_rate,
        channels,
        generation,
    })
}

fn build_audio_filter_graph(segments: &[AudioSegment], speed: f64, duration: f64) -> String {
    let mut filters = Vec::with_capacity(segments.len() + 1);
    let mut labels = Vec::with_capacity(segments.len());
    for (index, segment) in segments.iter().enumerate() {
        let label = format!("a{index}");
        filters.push(format!(
            "[{index}:a:0]atrim=duration={:.6},asetpts=PTS-STARTPTS,atempo={speed:.6},adelay={}:all=1[{label}]",
            segment.source_end - segment.source_start,
            (segment.timeline_start * 1000.0).round() as u64
        ));
        labels.push(format!("[{label}]"));
    }
    filters.push(format!(
        "{}amix=inputs={}:duration=longest:dropout_transition=0,apad,atrim=duration={duration:.6}[out]",
        labels.join(""),
        labels.len()
    ));
    filters.join(";")
}

fn run_audio_preview(
    commands: &Receiver<AudioPreviewCommand>,
    errors: &Sender<AudioPreviewError>,
    generation: u64,
    request: AudioPreviewRequest,
    output: &AudioOutput,
) -> Option<AudioPreviewCommand> {
    if request.segments.is_empty() || request.duration <= 0.0 {
        return None;
    }
    let filter_graph = build_audio_filter_graph(&request.segments, request.speed, request.duration);
    let mut command = command_without_console(ffmpeg_executable());
    command.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    for segment in &request.segments {
        command
            .args(["-ss", &format!("{:.6}", segment.source_start), "-t"])
            .arg(format!("{:.6}", segment.source_end - segment.source_start))
            .arg("-i")
            .arg(&segment.path);
    }
    command
        .arg("-filter_complex")
        .arg(filter_graph)
        .args([
            "-map", "[out]", "-vn", "-sn", "-dn", "-f", "f32le", "-acodec",
        ])
        .arg("pcm_f32le")
        .args(["-ar", &output.sample_rate.to_string(), "-ac"])
        .arg(output.channels.to_string())
        .arg("pipe:1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = errors.send(AudioPreviewError {
                generation,
                message: format!(
                    "Could not start FFmpeg for audio preview. Install FFmpeg or place ffmpeg.exe beside Videor.\n{error}"
                ),
            });
            return None;
        }
    };
    let Some(stdout) = child.stdout.take() else {
        terminate_child(&mut child);
        let _ = errors.send(AudioPreviewError {
            generation,
            message: "FFmpeg did not provide an audio preview stream.".into(),
        });
        return None;
    };
    let Some(stderr) = child.stderr.take() else {
        terminate_child(&mut child);
        let _ = errors.send(AudioPreviewError {
            generation,
            message: "FFmpeg did not provide an audio preview error stream.".into(),
        });
        return None;
    };
    let pcm_sender = output.sender.clone();
    let channels = output.channels;
    let pcm_generation = Arc::clone(&output.generation);
    let pcm_reader = thread::spawn(move || {
        read_pcm_stream(stdout, pcm_sender, generation, channels, pcm_generation)
    });
    let stderr_reader = thread::spawn(move || {
        let mut text = String::new();
        let mut reader = BufReader::new(stderr);
        reader
            .read_to_string(&mut text)
            .map(|_| text)
            .map_err(|error| format!("Could not read FFmpeg audio preview errors: {error}"))
    });

    loop {
        match commands.recv_timeout(Duration::from_millis(10)) {
            Ok(command) => {
                terminate_child(&mut child);
                let _ = pcm_reader.join();
                let _ = stderr_reader.join();
                return Some(take_latest_audio_command(commands, command));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                terminate_child(&mut child);
                let _ = pcm_reader.join();
                let _ = stderr_reader.join();
                return None;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let pcm_result = pcm_reader
                    .join()
                    .map_err(|_| "FFmpeg audio output reader failed.".to_string())
                    .and_then(|result| {
                        result.map_err(|error| {
                            format!("Could not read FFmpeg audio preview: {error}")
                        })
                    });
                let error_output = stderr_reader
                    .join()
                    .map_err(|_| "FFmpeg audio error reader failed.".to_string())
                    .and_then(|result| result);
                if !status.success() {
                    let message = match error_output {
                        Ok(text) if !text.trim().is_empty() => text,
                        Ok(_) => format!("FFmpeg audio preview exited with {status}."),
                        Err(error) => error,
                    };
                    let _ = errors.send(AudioPreviewError {
                        generation,
                        message,
                    });
                } else if let Err(error) = pcm_result {
                    let _ = errors.send(AudioPreviewError {
                        generation,
                        message: error,
                    });
                } else if let Err(error) = error_output {
                    let _ = errors.send(AudioPreviewError {
                        generation,
                        message: error,
                    });
                }
                return None;
            }
            Ok(None) => {}
            Err(error) => {
                terminate_child(&mut child);
                let _ = pcm_reader.join();
                let _ = stderr_reader.join();
                let _ = errors.send(AudioPreviewError {
                    generation,
                    message: format!("Could not monitor FFmpeg audio preview: {error}"),
                });
                return None;
            }
        }
    }
}

fn read_pcm_stream(
    mut stdout: impl Read,
    sender: SyncSender<AudioPacket>,
    generation: u64,
    channels: usize,
    active_generation: Arc<AtomicU64>,
) -> Result<(), std::io::Error> {
    let block_bytes = PCM_BLOCK_FRAMES * channels * std::mem::size_of::<f32>();
    let mut pending = Vec::with_capacity(block_bytes * 2);
    let mut read_buffer = vec![0; block_bytes];
    loop {
        let count = stdout.read(&mut read_buffer)?;
        if count == 0 {
            break;
        }
        pending.extend_from_slice(&read_buffer[..count]);
        let complete_bytes = pending.len() / block_bytes * block_bytes;
        if complete_bytes == 0 {
            continue;
        }
        let rest = pending.split_off(complete_bytes);
        let complete = std::mem::replace(&mut pending, rest);
        if !send_audio_packet(
            &sender,
            AudioPacket {
                generation,
                samples: decode_pcm_samples(&complete),
            },
            &active_generation,
            generation,
        ) {
            return Ok(());
        }
    }
    let sample_bytes = pending.len() / std::mem::size_of::<f32>() * std::mem::size_of::<f32>();
    pending.truncate(sample_bytes);
    if !pending.is_empty() {
        let _ = send_audio_packet(
            &sender,
            AudioPacket {
                generation,
                samples: decode_pcm_samples(&pending),
            },
            &active_generation,
            generation,
        );
    }
    Ok(())
}

fn send_audio_packet(
    sender: &SyncSender<AudioPacket>,
    mut packet: AudioPacket,
    active_generation: &AtomicU64,
    generation: u64,
) -> bool {
    loop {
        if active_generation.load(Ordering::Relaxed) != generation {
            return false;
        }
        match sender.try_send(packet) {
            Ok(()) => return true,
            Err(mpsc::TrySendError::Full(returned)) => {
                packet = returned;
                thread::sleep(Duration::from_millis(1));
            }
            Err(mpsc::TrySendError::Disconnected(_)) => return false,
        }
    }
}

fn decode_pcm_samples(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(std::mem::size_of::<f32>())
        .map(|sample| f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]))
        .collect()
}

fn terminate_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_preview_filter_delays_segments_and_mixes_them() {
        let segments = vec![
            AudioSegment {
                path: PathBuf::from("source.mp4"),
                source_start: 2.0,
                source_end: 6.0,
                timeline_start: 0.0,
            },
            AudioSegment {
                path: PathBuf::from("music.wav"),
                source_start: 1.0,
                source_end: 5.0,
                timeline_start: 3.25,
            },
        ];

        let graph = build_audio_filter_graph(&segments, 1.0, 8.0);

        assert!(graph.contains("[0:a:0]atrim=duration=4.000000"));
        assert!(graph.contains("[1:a:0]atrim=duration=4.000000"));
        assert!(graph.contains("adelay=3250:all=1"));
        assert!(graph.contains("amix=inputs=2"));
        assert!(graph.contains("atrim=duration=8.000000[out]"));
    }
}
