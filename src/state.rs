use std::time::{Duration, Instant};

use crate::audio_preview::AudioPreview;
use crate::export::ExportEvent;
use crate::media::{AudioInfo, VideoInfo};
use crate::preview::{PreviewCommand, PreviewDecoderError, PreviewFrame};
use eframe::egui::TextureHandle;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};

#[derive(Clone, Copy)]
pub(crate) struct Clip {
    pub(crate) source: usize,
    pub(crate) start: f64,
    pub(crate) end: f64,
    pub(crate) position: f64,
}

#[derive(Clone)]
pub(crate) struct AudioClip {
    pub(crate) media: AudioInfo,
    pub(crate) start: f64,
    pub(crate) end: f64,
    pub(crate) position: f64,
}

pub(crate) struct TimelineEditSnapshot {
    pub(crate) clips: Vec<Clip>,
    pub(crate) audio_clips: Vec<AudioClip>,
    pub(crate) selected_clip: Option<usize>,
    pub(crate) selected_audio_clip: Option<usize>,
    pub(crate) active_clip: usize,
    pub(crate) current_time: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimelineTrimEdge {
    Start,
    End,
}

#[derive(Clone, Copy)]
pub(crate) struct TimelineDrag {
    pub(crate) audio: bool,
    pub(crate) index: usize,
    pub(crate) edge: TimelineTrimEdge,
}

pub(crate) const SPEEDS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
pub(crate) const MAX_UNDO_STEPS: usize = 100;

pub(crate) struct VideorApp {
    pub(crate) video: Option<VideoInfo>,
    pub(crate) additional_videos: Vec<VideoInfo>,
    pub(crate) clips: Vec<Clip>,
    pub(crate) selected_clip: Option<usize>,
    pub(crate) audio_clips: Vec<AudioClip>,
    pub(crate) selected_audio_clip: Option<usize>,
    pub(crate) undo_stack: Vec<TimelineEditSnapshot>,
    pub(crate) timeline_drag: Option<TimelineDrag>,
    pub(crate) mute_video_audio: bool,
    pub(crate) mute_added_audio: bool,
    pub(crate) active_clip: usize,
    pub(crate) speed: f64,
    pub(crate) quality: usize,
    pub(crate) codec: usize,
    pub(crate) encoder: usize,
    pub(crate) encoder_status: [String; 3],
    pub(crate) available_encoders: [Vec<crate::export::VideoEncoder>; 3],
    pub(crate) available_codecs: Vec<crate::export::VideoCodec>,
    pub(crate) current_time: f64,
    pub(crate) playing: bool,
    pub(crate) last_tick: Instant,
    pub(crate) preview_visible: bool,
    pub(crate) last_preview_time: Option<f64>,
    pub(crate) preview: Option<TextureHandle>,
    pub(crate) preview_error: Option<String>,
    pub(crate) preview_generation: u64,
    pub(crate) preview_command_tx: Sender<PreviewCommand>,
    pub(crate) preview_frame_rx: Receiver<PreviewFrame>,
    pub(crate) preview_error_rx: Receiver<PreviewDecoderError>,
    pub(crate) audio_preview: AudioPreview,
    pub(crate) audio_preview_error: Option<String>,
    pub(crate) preview_height: f32,
    pub(crate) timeline_zoom: f32,
    pub(crate) show_export_view: bool,
    pub(crate) auto_open_export_location: bool,
    pub(crate) export_rx: Option<Receiver<ExportEvent>>,
    pub(crate) cancel_tx: Option<Sender<()>>,
    pub(crate) export_progress: Option<f32>,
    pub(crate) export_started_at: Option<Instant>,
    pub(crate) export_elapsed: Option<Duration>,
    pub(crate) message: Option<(String, bool)>,
    pub(crate) last_dropped_path: Option<PathBuf>,
}

impl Default for VideorApp {
    fn default() -> Self {
        let (preview_command_tx, preview_frame_rx, preview_error_rx) =
            crate::preview::create_preview_decoder();
        let audio_preview = AudioPreview::new();
        let available_encoders: [Vec<crate::export::VideoEncoder>; 3] =
            std::array::from_fn(|index| {
                crate::export::available_video_encoders(crate::export::CODECS[index].2)
            });
        let available_codecs = crate::export::CODECS
            .iter()
            .enumerate()
            .filter(|(index, _)| !available_encoders[*index].is_empty())
            .map(|(_, (_, _, codec))| *codec)
            .collect();
        let encoder_status = std::array::from_fn(|index| {
            let names = available_encoders[index]
                .iter()
                .filter_map(|encoder| match encoder {
                    crate::export::VideoEncoder::Nvidia => Some("NVIDIA NVENC"),
                    crate::export::VideoEncoder::Amd => Some("AMD AMF"),
                    crate::export::VideoEncoder::Intel => Some("Intel QSV"),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(", ");
            if names.is_empty() {
                if available_encoders[index].contains(&crate::export::VideoEncoder::Cpu) {
                    "Software encoding only · no tested hardware encoder found".into()
                } else {
                    "No tested encoder available".into()
                }
            } else {
                format!("Available: {names}")
            }
        });
        Self {
            video: None,
            additional_videos: Vec::new(),
            clips: Vec::new(),
            selected_clip: None,
            audio_clips: Vec::new(),
            selected_audio_clip: None,
            undo_stack: Vec::new(),
            timeline_drag: None,
            mute_video_audio: false,
            mute_added_audio: false,
            active_clip: 0,
            speed: 1.0,
            quality: 1,
            codec: 0,
            encoder: 0,
            encoder_status,
            available_encoders,
            available_codecs,
            current_time: 0.0,
            playing: false,
            last_tick: Instant::now(),
            preview_visible: true,
            last_preview_time: None,
            preview: None,
            preview_error: None,
            preview_generation: 0,
            preview_command_tx,
            preview_frame_rx,
            preview_error_rx,
            audio_preview,
            audio_preview_error: None,
            preview_height: 520.0,
            timeline_zoom: 1.0,
            show_export_view: false,
            auto_open_export_location: false,
            export_rx: None,
            cancel_tx: None,
            export_progress: None,
            export_started_at: None,
            export_elapsed: None,
            message: None,
            last_dropped_path: None,
        }
    }
}

impl VideorApp {
    pub(crate) fn video_source(&self, source: usize) -> Option<&VideoInfo> {
        if source == 0 {
            self.video.as_ref()
        } else {
            self.additional_videos.get(source - 1)
        }
    }

    pub(crate) fn video_sources(&self) -> impl Iterator<Item = &VideoInfo> {
        self.video.iter().chain(self.additional_videos.iter())
    }
}

pub(crate) fn timeline_duration(clips: &[Clip], audio_clips: &[AudioClip], speed: f64) -> f64 {
    let speed = speed.max(f64::EPSILON);
    clips
        .iter()
        .map(|clip| clip.position + (clip.end - clip.start).max(0.0) / speed)
        .chain(
            audio_clips
                .iter()
                .map(|clip| clip.position + (clip.end - clip.start).max(0.0) / speed),
        )
        .fold(0.0, f64::max)
}

pub(crate) fn format_time(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

pub(crate) fn format_size(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}
