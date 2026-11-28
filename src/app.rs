use eframe::egui;
use egui::{Color32, RichText, TextureHandle, Vec2};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, Sender, SyncSender},
    thread,
    time::{Duration, Instant},
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const PREVIEW_WIDTH: u32 = 960;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const SPEEDS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
const QUALITY: [(&str, &str, u8, &str); 3] = [
    ("High quality", "Sharper detail · larger file", 20, "slow"),
    ("Balanced", "Great quality · smaller file", 24, "medium"),
    (
        "Smaller file",
        "Compact · slight detail loss",
        28,
        "veryfast",
    ),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum VideoEncoder {
    Auto,
    Cpu,
    Nvidia,
    Amd,
    Intel,
}

const ENCODERS: [(&str, &str, VideoEncoder); 5] = [
    ("Automatic", "Best available hardware", VideoEncoder::Auto),
    ("CPU (H.264)", "Most compatible", VideoEncoder::Cpu),
    ("NVIDIA NVENC", "GPU accelerated", VideoEncoder::Nvidia),
    ("AMD AMF", "GPU accelerated", VideoEncoder::Amd),
    ("Intel QSV", "GPU accelerated", VideoEncoder::Intel),
];

#[derive(Clone)]
struct VideoInfo {
    path: PathBuf,
    name: String,
    duration: f64,
    size: u64,
    width: u32,
    height: u32,
    frame_rate: f64,
    rotation: f64,
    has_audio: bool,
}

#[derive(Clone, Copy)]
struct Clip {
    start: f64,
    end: f64,
}

enum ExportEvent {
    Progress(f32),
    Finished(PathBuf, u64),
    Failed(String),
}

enum PreviewCommand {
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

struct PreviewFrame {
    generation: u64,
    pixels: Vec<u8>,
    width: usize,
    height: usize,
}

struct PreviewDecoderError {
    generation: u64,
    message: String,
}

pub(crate) struct VideorApp {
    video: Option<VideoInfo>,
    clips: Vec<Clip>,
    selected_clip: Option<usize>,
    active_clip: usize,
    speed: f64,
    quality: usize,
    encoder: usize,
    encoder_status: String,
    available_encoders: Vec<VideoEncoder>,
    current_time: f64,
    playing: bool,
    last_tick: Instant,
    preview_visible: bool,
    last_preview_time: Option<f64>,
    preview: Option<TextureHandle>,
    preview_error: Option<String>,
    preview_generation: u64,
    preview_command_tx: Sender<PreviewCommand>,
    preview_frame_rx: Receiver<PreviewFrame>,
    preview_error_rx: Receiver<PreviewDecoderError>,
    preview_height: f32,
    export_rx: Option<Receiver<ExportEvent>>,
    cancel_tx: Option<Sender<()>>,
    export_progress: Option<f32>,
    export_started_at: Option<Instant>,
    export_elapsed: Option<Duration>,
    message: Option<(String, bool)>,
    last_dropped_path: Option<PathBuf>,
}

impl Default for VideorApp {
    fn default() -> Self {
        let (preview_command_tx, preview_frame_rx, preview_error_rx) = create_preview_decoder();
        let available_encoders = available_h264_encoders();
        let encoder_status = if available_encoders.len() == 1 {
            "CPU H.264 encoder · no tested hardware encoder found".into()
        } else {
            let names = available_encoders
                .iter()
                .filter(|encoder| !matches!(encoder, VideoEncoder::Cpu))
                .filter_map(|encoder| match encoder {
                    VideoEncoder::Nvidia => Some("NVIDIA"),
                    VideoEncoder::Amd => Some("AMD"),
                    VideoEncoder::Intel => Some("Intel"),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("Available: {names}")
        };
        Self {
            video: None,
            clips: Vec::new(),
            selected_clip: None,
            active_clip: 0,
            speed: 1.0,
            quality: 1,
            encoder: 0,
            encoder_status,
            available_encoders,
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
            preview_height: 650.0,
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
    fn start_preview_decoder(&mut self) {
        if !self.playing || !self.preview_visible {
            return;
        }
        let Some(video) = self.video.as_ref() else {
            return;
        };
        let (width, height) = preview_dimensions(video);
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.preview_error = None;
        if self
            .preview_command_tx
            .send(PreviewCommand::Start {
                generation: self.preview_generation,
                path: video.path.clone(),
                time: self.current_time,
                speed: self.speed,
                width,
                height,
            })
            .is_err()
        {
            self.preview_error = Some("The preview decoder is no longer available.".into());
        }
    }

    fn stop_preview_decoder(&mut self) {
        self.preview_generation = self.preview_generation.wrapping_add(1);
        if self.preview_command_tx.send(PreviewCommand::Stop).is_err() {
            self.preview_error = Some("The preview decoder is no longer available.".into());
        }
    }

    fn open_video(&mut self, path: PathBuf) {
        match inspect_video(&path) {
            Ok(video) => {
                self.stop_preview_decoder();
                self.clips = vec![Clip {
                    start: 0.0,
                    end: video.duration,
                }];
                self.selected_clip = Some(0);
                self.active_clip = 0;
                self.current_time = 0.0;
                self.playing = false;
                self.last_preview_time = None;
                self.preview = None;
                self.preview_error = None;
                self.message = None;
                self.video = Some(video);
            }
            Err(error) => self.message = Some((error, true)),
        }
    }

    fn update_dropped_file(&mut self, ctx: &egui::Context) {
        let dropped_path = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .find_map(|file| file.path.clone())
        });

        match dropped_path {
            Some(path) => {
                if self.last_dropped_path.as_ref() != Some(&path) {
                    self.last_dropped_path = Some(path.clone());
                    self.open_video(path);
                }
            }
            None => self.last_dropped_path = None,
        }
    }

    fn choose_video(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Video files", &["mp4", "mov", "mkv", "webm", "avi", "m4v"])
            .pick_file()
        {
            self.open_video(path);
        }
    }

    fn export(&mut self) {
        let Some(video) = self.video.clone() else {
            return;
        };
        if self.clips.is_empty()
            || self
                .clips
                .iter()
                .any(|clip| clip.start < 0.0 || clip.end > video.duration || clip.end <= clip.start)
        {
            self.message = Some((
                "Add a valid clip to the timeline before exporting.".into(),
                true,
            ));
            return;
        }
        let Some(output) = rfd::FileDialog::new()
            .set_file_name(format!(
                "{}-edited.mp4",
                video.path.file_stem().unwrap_or_default().to_string_lossy()
            ))
            .add_filter("MP4 video", &["mp4"])
            .save_file()
        else {
            return;
        };
        if let (Ok(output_path), Ok(input_path)) =
            (output.canonicalize(), video.path.canonicalize())
        {
            if output_path == input_path {
                self.message = Some((
                    "Choose a different output path so the source video is preserved.".into(),
                    true,
                ));
                return;
            }
        }

        let settings = ExportSettings {
            video,
            output,
            clips: self.clips.clone(),
            speed: self.speed,
            crf: QUALITY[self.quality].2,
            preset: QUALITY[self.quality].3,
            encoder: ENCODERS[self.encoder].2,
        };
        let (event_tx, event_rx) = mpsc::channel();
        let (cancel_tx, cancel_rx) = mpsc::channel();
        thread::spawn(move || run_export(settings, event_tx, cancel_rx));
        self.export_rx = Some(event_rx);
        self.cancel_tx = Some(cancel_tx);
        self.export_progress = Some(0.0);
        self.export_started_at = Some(Instant::now());
        self.export_elapsed = None;
        self.message = None;
    }

    fn update_export(&mut self) {
        let mut finished = false;
        if let Some(receiver) = &self.export_rx {
            while let Ok(event) = receiver.try_recv() {
                match event {
                    ExportEvent::Progress(progress) => self.export_progress = Some(progress),
                    ExportEvent::Finished(path, size) => {
                        self.message = Some((
                            format!("Saved {} · {}", path.display(), format_size(size)),
                            false,
                        ));
                        finished = true;
                    }
                    ExportEvent::Failed(error) => {
                        self.message = Some((error, true));
                        finished = true;
                    }
                }
            }
        }
        if finished {
            self.export_elapsed = self
                .export_started_at
                .map(|started_at| started_at.elapsed());
            self.export_rx = None;
            self.cancel_tx = None;
            self.export_progress = None;
            self.export_started_at = None;
        }
    }

    fn update_playback(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_tick).as_secs_f64();
        self.last_tick = now;
        if !self.playing {
            return;
        }
        if self.clips.is_empty() {
            self.playing = false;
            self.stop_preview_decoder();
            self.last_preview_time = None;
            return;
        }

        let previous_clip = self.active_clip;
        let mut remaining = elapsed * self.speed;
        while remaining > 0.0 {
            let Some(clip) = self.clips.get(self.active_clip).copied() else {
                self.playing = false;
                self.stop_preview_decoder();
                self.last_preview_time = None;
                return;
            };
            if self.current_time < clip.start || self.current_time >= clip.end {
                self.current_time = clip.start;
            }
            let until_clip_end = clip.end - self.current_time;
            if remaining < until_clip_end {
                self.current_time += remaining;
                break;
            }
            remaining -= until_clip_end;
            if self.active_clip + 1 < self.clips.len() {
                self.active_clip += 1;
                self.selected_clip = Some(self.active_clip);
                self.current_time = self.clips[self.active_clip].start;
            } else {
                self.current_time = clip.end;
                self.playing = false;
                break;
            }
        }

        if self.playing && self.active_clip != previous_clip {
            self.start_preview_decoder();
        } else if !self.playing {
            self.stop_preview_decoder();
            self.last_preview_time = None;
        }
    }

    fn split_selected_clip(&mut self) {
        let Some(index) = self.selected_clip else {
            return;
        };
        let Some(clip) = self.clips.get(index).copied() else {
            return;
        };
        if self.current_time <= clip.start + 0.1 || self.current_time >= clip.end - 0.1 {
            return;
        }
        self.clips[index].end = self.current_time;
        self.clips.insert(
            index + 1,
            Clip {
                start: self.current_time,
                end: clip.end,
            },
        );
        self.selected_clip = Some(index + 1);
        self.active_clip = index + 1;
        self.last_preview_time = None;
    }

    fn delete_selected_clip(&mut self) {
        let Some(index) = self.selected_clip else {
            return;
        };
        if self.clips.len() <= 1 || index >= self.clips.len() {
            return;
        }
        self.clips.remove(index);
        let next = index.min(self.clips.len() - 1);
        self.selected_clip = Some(next);
        self.active_clip = next;
        self.current_time = self.clips[next].start;
        self.playing = false;
        self.stop_preview_decoder();
        self.last_preview_time = None;
    }

    fn seek_timeline_position(&mut self, mut position: f64) {
        let total = total_duration(&self.clips);
        if self.clips.is_empty() || total <= 0.0 {
            return;
        }
        position = position.clamp(0.0, total);
        for (index, clip) in self.clips.iter().copied().enumerate() {
            let duration = clip.end - clip.start;
            if position < duration || index + 1 == self.clips.len() {
                self.active_clip = index;
                self.selected_clip = Some(index);
                self.current_time = clip.start + position.min(duration);
                self.last_preview_time = None;
                if self.playing {
                    self.start_preview_decoder();
                }
                return;
            }
            position -= duration;
        }
    }

    fn update_preview(&mut self, ctx: &egui::Context) {
        let mut latest_frame = None;
        while let Ok(frame) = self.preview_frame_rx.try_recv() {
            if frame.generation == self.preview_generation && self.preview_visible && self.playing {
                latest_frame = Some(frame);
            }
        }
        while let Ok(error) = self.preview_error_rx.try_recv() {
            if error.generation == self.preview_generation {
                self.preview_error = Some(error.message);
                self.preview = None;
            }
        }

        if let Some(frame) = latest_frame {
            let size = [frame.width, frame.height];
            let color_image = egui::ColorImage::from_rgba_unmultiplied(size, &frame.pixels);
            if let Some(preview) = &mut self.preview {
                preview.set(color_image, egui::TextureOptions::LINEAR);
            } else {
                self.preview = Some(ctx.load_texture(
                    "video-preview",
                    color_image,
                    egui::TextureOptions::LINEAR,
                ));
            }
            self.preview_error = None;
            self.last_preview_time = Some(self.current_time);
        }

        if !self.preview_visible || self.playing {
            return;
        }

        let Some(video) = self.video.as_ref() else {
            return;
        };
        let needs_preview = self
            .last_preview_time
            .map(|last| (self.current_time - last).abs() >= 1.0 / video.frame_rate)
            .unwrap_or(true);
        if !needs_preview {
            return;
        }

        match extract_preview(&video.path, self.current_time) {
            Ok(bytes) => match image::load_from_memory(&bytes) {
                Ok(image) => {
                    let image = image.to_rgba8();
                    let size = [image.width() as usize, image.height() as usize];
                    let color_image =
                        egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
                    if let Some(preview) = &mut self.preview {
                        preview.set(color_image, egui::TextureOptions::LINEAR);
                    } else {
                        self.preview = Some(ctx.load_texture(
                            "video-preview",
                            color_image,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                    self.preview_error = None;
                }
                Err(error) => {
                    self.preview = None;
                    self.preview_error = Some(format!("Could not decode preview frame: {error}"));
                }
            },
            Err(error) => {
                self.preview = None;
                self.preview_error = Some(error);
            }
        }
        self.last_preview_time = Some(self.current_time);
    }
}

impl eframe::App for VideorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update_dropped_file(ctx);
        self.update_export();
        self.update_playback();
        self.update_preview(ctx);

        egui::TopBottomPanel::top("topbar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.label(
                    RichText::new("◧ VIDEOR")
                        .size(17.0)
                        .strong()
                        .color(Color32::from_rgb(199, 243, 107)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new("🔒  Files stay on your device")
                            .size(10.0)
                            .color(Color32::from_rgb(160, 166, 160)),
                    );
                    ui.label(
                        RichText::new(format!(
                            "v{} · build {}",
                            env!("CARGO_PKG_VERSION"),
                            env!("VIDEOR_BUILD_NUMBER")
                        ))
                        .size(10.0)
                        .color(Color32::from_rgb(160, 166, 160)),
                    );
                });
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("EDIT & COMPRESS")
                            .size(10.0)
                            .strong()
                            .color(Color32::from_rgb(160, 192, 106)),
                    );
                    ui.heading(RichText::new("Your video, your way.").size(25.0).strong());
                    ui.label(
                        RichText::new(
                            "Make a quick cut, adjust the pace, and export a smaller file.",
                        )
                        .size(11.0)
                        .color(Color32::GRAY),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("📂  Open video").clicked() {
                        self.choose_video();
                    }
                });
            });
            ui.add_space(16.0);

            let export_width = 275.0_f32.min((ui.available_width() * 0.36).max(240.0));
            let left_width = (ui.available_width() - export_width - 14.0).max(300.0);
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(left_width, ui.available_height()),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(ui.available_height())
                            .show(ui, |ui| self.show_editor(ui));
                    },
                );
                ui.add_space(14.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(export_width, ui.available_height()),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| self.show_export(ui),
                );
            });
        });

        if self.playing {
            let frame_rate = self
                .video
                .as_ref()
                .map(|video| video.frame_rate * self.speed)
                .unwrap_or(30.0);
            ctx.request_repaint_after(Duration::from_secs_f64(1.0 / frame_rate));
        } else if self.export_progress.is_some() {
            ctx.request_repaint_after(Duration::from_millis(80));
        } else {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }
}

impl Drop for VideorApp {
    fn drop(&mut self) {
        let _ = self.preview_command_tx.send(PreviewCommand::Stop);
    }
}

impl VideorApp {
    fn show_timeline(&mut self, ui: &mut egui::Ui) {
        ui.add_space(10.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("▤  TIMELINE").size(12.0).strong());
                if !self.clips.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "{} clips · {} total",
                            self.clips.len(),
                            format_time(total_duration(&self.clips))
                        ))
                        .size(9.0)
                        .color(Color32::GRAY),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let can_split = self
                        .selected_clip
                        .and_then(|index| self.clips.get(index))
                        .map(|clip| {
                            self.current_time > clip.start + 0.1
                                && self.current_time < clip.end - 0.1
                        })
                        .unwrap_or(false);
                    if ui
                        .add_enabled(can_split, egui::Button::new("✂ Split at playhead"))
                        .clicked()
                    {
                        self.split_selected_clip();
                    }
                    if ui
                        .add_enabled(self.clips.len() > 1, egui::Button::new("Delete clip"))
                        .clicked()
                    {
                        self.delete_selected_clip();
                    }
                });
            });

            if self.clips.is_empty() {
                ui.add_space(8.0);
                ui.label(
                    RichText::new("Open a video to build a timeline.")
                        .size(10.0)
                        .color(Color32::GRAY),
                );
                return;
            }

            ui.add_space(8.0);
            ui.label(
                RichText::new("Click a clip or drag the playhead to seek · drag clips to reorder.")
                    .size(9.0)
                    .color(Color32::GRAY),
            );
            ui.add_space(4.0);

            let track_width = ui.available_width().max(1.0);
            let (track_rect, _) =
                ui.allocate_exact_size(Vec2::new(track_width, 38.0), egui::Sense::hover());
            let total = total_duration(&self.clips).max(f64::EPSILON);
            let mut clip_rects = Vec::with_capacity(self.clips.len());
            let mut x = track_rect.left();
            for clip in &self.clips {
                let width = track_rect.width() * ((clip.end - clip.start) / total) as f32;
                let rect = egui::Rect::from_min_max(
                    egui::pos2(x, track_rect.top()),
                    egui::pos2((x + width).min(track_rect.right()), track_rect.bottom()),
                );
                clip_rects.push(rect);
                x += width;
            }

            let mut reorder = None;
            let mut seek_request = None;
            for (index, (clip, rect)) in self
                .clips
                .iter()
                .copied()
                .zip(clip_rects.iter().copied())
                .enumerate()
            {
                let response = ui.interact(
                    rect,
                    ui.id().with(("timeline-clip", index)),
                    egui::Sense::click_and_drag(),
                );
                let selected = self.selected_clip == Some(index);
                let color = if selected {
                    Color32::from_rgb(116, 153, 64)
                } else {
                    Color32::from_rgb(59, 76, 43)
                };
                ui.painter().rect_filled(rect.shrink(1.0), 3.0, color);
                ui.painter().rect_stroke(
                    rect.shrink(1.0),
                    3.0,
                    egui::Stroke::new(
                        if selected { 2.0_f32 } else { 1.0_f32 },
                        if selected {
                            Color32::from_rgb(199, 243, 107)
                        } else {
                            Color32::from_rgb(103, 120, 81)
                        },
                    ),
                    egui::StrokeKind::Inside,
                );
                if rect.width() > 42.0 {
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        format!("{} · {}", index + 1, format_time(clip.end - clip.start)),
                        egui::FontId::proportional(10.0),
                        Color32::WHITE,
                    );
                }
                if self.active_clip == index {
                    let progress = ((self.current_time - clip.start) / (clip.end - clip.start))
                        .clamp(0.0, 1.0) as f32;
                    let playhead_x = rect.left() + rect.width() * progress;
                    ui.painter().line_segment(
                        [
                            egui::pos2(playhead_x, rect.top()),
                            egui::pos2(playhead_x, rect.bottom()),
                        ],
                        egui::Stroke::new(1.5_f32, Color32::WHITE),
                    );
                }
                if response.clicked() {
                    if let Some(pointer) = response.interact_pointer_pos() {
                        let ratio = ((pointer.x - rect.left()) / rect.width().max(1.0))
                            .clamp(0.0, 1.0) as f64;
                        let before = total_duration(&self.clips[..index]);
                        seek_request = Some(before + ratio * (clip.end - clip.start));
                    }
                }
                if response.drag_stopped() {
                    if let Some(pointer) = ui.ctx().input(|input| input.pointer.interact_pos()) {
                        let insertion = clip_rects
                            .iter()
                            .position(|target| pointer.x < target.center().x)
                            .unwrap_or(clip_rects.len());
                        reorder = Some((index, insertion));
                    }
                }
            }

            if let Some(position) = seek_request {
                self.seek_timeline_position(position);
            }

            if let Some((from, insertion)) = reorder {
                if let Some(target) = reorder_clip(&mut self.clips, from, insertion) {
                    if from != target {
                        self.selected_clip = Some(target);
                        self.active_clip = target;
                        self.current_time = self.clips[target].start;
                        self.playing = false;
                        self.stop_preview_decoder();
                        self.last_preview_time = None;
                    }
                }
            }

            let (seek_rect, seek_response) =
                ui.allocate_exact_size(Vec2::new(track_width, 16.0), egui::Sense::click_and_drag());
            if seek_response.clicked() || seek_response.dragged() || seek_response.drag_stopped() {
                if let Some(pointer) = ui.ctx().input(|input| input.pointer.interact_pos()) {
                    let ratio = ((pointer.x - seek_rect.left()) / seek_rect.width().max(1.0))
                        .clamp(0.0, 1.0) as f64;
                    self.seek_timeline_position(ratio * total);
                }
            }
            let active_index = self.active_clip.min(self.clips.len() - 1);
            let timeline_position = total_duration(&self.clips[..active_index])
                + (self.current_time - self.clips[active_index].start).clamp(
                    0.0,
                    self.clips[active_index].end - self.clips[active_index].start,
                );
            let playhead_x = seek_rect.left()
                + seek_rect.width() * (timeline_position / total).clamp(0.0, 1.0) as f32;
            ui.painter().line_segment(
                [
                    egui::pos2(seek_rect.left(), seek_rect.center().y),
                    egui::pos2(seek_rect.right(), seek_rect.center().y),
                ],
                egui::Stroke::new(2.0_f32, Color32::from_gray(75)),
            );
            ui.painter().circle_filled(
                egui::pos2(playhead_x, seek_rect.center().y),
                5.0,
                Color32::from_rgb(199, 243, 107),
            );
        });
    }

    fn show_editor(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("●  PREVIEW")
                        .size(10.0)
                        .strong()
                        .color(Color32::from_rgb(199, 243, 107)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button(if self.preview_visible {
                            "Hide preview"
                        } else {
                            "Show preview"
                        })
                        .clicked()
                    {
                        self.preview_visible = !self.preview_visible;
                        if !self.preview_visible {
                            if self.playing {
                                self.stop_preview_decoder();
                            }
                            self.preview = None;
                        } else if self.playing {
                            self.start_preview_decoder();
                        }
                        self.last_preview_time = None;
                    }
                    if let Some(video) = &self.video {
                        ui.label(
                            RichText::new(format!("Source: {} × {}", video.width, video.height))
                                .size(10.0)
                                .color(Color32::GRAY),
                        );
                    }
                });
            });
            if self.preview_visible {
                ui.add_space(6.0);
                self.preview_height = self.preview_height.clamp(220.0, 1350.0);
                let preview_size = Vec2::new(ui.available_width(), self.preview_height);
                let preview = egui::Frame::new()
                    .fill(Color32::from_rgb(11, 12, 13))
                    .stroke(egui::Stroke::new(1.0_f32, Color32::from_gray(43)))
                    .corner_radius(egui::CornerRadius::same(5))
                    .show(ui, |ui| {
                        ui.set_min_size(preview_size);
                        ui.set_max_size(preview_size);
                        if let Some(texture) = &self.preview {
                            let source_size = texture.size_vec2();
                            let scale = (preview_size.x / source_size.x)
                                .min(preview_size.y / source_size.y);
                            let draw_size = source_size * scale;
                            ui.centered_and_justified(|ui| {
                                ui.add(egui::Image::new((texture.id(), draw_size)));
                            });
                        } else {
                            ui.centered_and_justified(|ui| {
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        RichText::new("▣")
                                            .size(29.0)
                                            .color(Color32::from_rgb(170, 207, 97)),
                                    );
                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new(if self.video.is_some() {
                                            "Preparing preview…"
                                        } else {
                                            "Drop a video here to get started"
                                        })
                                        .size(14.0)
                                        .strong(),
                                    );
                                    ui.label(
                                        RichText::new(self.preview_error.as_deref().unwrap_or(
                                            "Or choose a local video file to begin editing.",
                                        ))
                                        .size(10.0)
                                        .color(Color32::GRAY),
                                    );
                                    if self.video.is_none() && ui.button("Browse files").clicked() {
                                        self.choose_video();
                                    }
                                });
                            });
                        }
                    });
                let preview_rect = preview.response.rect;
                let (has_hovered_files, pointer_pos) = ui.ctx().input(|input| {
                    let pointer_pos = input.pointer.hover_pos();
                    (!input.raw.hovered_files.is_empty(), pointer_pos)
                });
                let is_dragging_over_preview = has_hovered_files
                    && pointer_pos
                        .map(|pos| preview_rect.contains(pos))
                        .unwrap_or(true);
                if is_dragging_over_preview {
                    ui.painter().rect_filled(
                        preview_rect,
                        egui::CornerRadius::same(5),
                        Color32::from_black_alpha(220),
                    );
                    ui.painter().rect_stroke(
                        preview_rect,
                        egui::CornerRadius::same(5),
                        egui::Stroke::new(2.0_f32, Color32::from_rgb(199, 243, 107)),
                        egui::StrokeKind::Inside,
                    );
                    ui.painter().text(
                        preview_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "Drop video to open in the editor",
                        egui::FontId::proportional(13.0),
                        Color32::from_rgb(199, 243, 107),
                    );
                }
                ui.add_space(4.0);
                let (resize_rect, resize_response) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 12.0),
                    egui::Sense::drag(),
                );
                if resize_response.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
                }
                if resize_response.dragged() {
                    self.preview_height =
                        (self.preview_height + resize_response.drag_delta().y).clamp(220.0, 1350.0);
                }
                ui.painter().hline(
                    resize_rect.x_range(),
                    resize_rect.center().y,
                    egui::Stroke::new(1.0_f32, Color32::from_gray(58)),
                );
                ui.painter().text(
                    resize_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "⋮",
                    egui::FontId::proportional(10.0),
                    Color32::from_gray(170),
                );
            } else {
                ui.label(
                    RichText::new("Preview hidden · frame extraction is paused")
                        .size(10.0)
                        .color(Color32::GRAY),
                );
            }
            ui.horizontal(|ui| {
                if ui
                    .button(if self.playing {
                        "⏸  Pause"
                    } else {
                        "▶  Play"
                    })
                    .clicked()
                {
                    if !self.playing {
                        if let Some(index) =
                            self.selected_clip.filter(|index| *index < self.clips.len())
                        {
                            self.active_clip = index;
                            let clip = self.clips[index];
                            if self.current_time < clip.start || self.current_time >= clip.end {
                                self.current_time = clip.start;
                                self.last_preview_time = None;
                            }
                        }
                    }
                    self.playing = !self.playing && !self.clips.is_empty();
                    self.last_tick = Instant::now();
                    self.last_preview_time = None;
                    if self.playing {
                        self.start_preview_decoder();
                    } else {
                        self.stop_preview_decoder();
                    }
                }
                ui.label(format!(
                    "{} / {}",
                    format_time(self.current_time),
                    format_time(
                        self.video
                            .as_ref()
                            .map(|video| video.duration)
                            .unwrap_or(0.0)
                    )
                ));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(format!("◉  {}×", self.speed));
                });
            });
        });

        self.show_timeline(ui);

        ui.add_space(10.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("◴  Playback speed").size(12.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new("Adjust clip pace")
                            .size(9.0)
                            .color(Color32::GRAY),
                    );
                });
            });
            ui.add_space(7.0);
            ui.horizontal(|ui| {
                for speed in SPEEDS {
                    let text = format!("{speed}×");
                    if ui
                        .selectable_label((self.speed - speed).abs() < 0.001, text)
                        .clicked()
                    {
                        self.speed = speed;
                        if self.playing {
                            self.start_preview_decoder();
                        }
                    }
                }
            });
        });
        if let Some(video) = &self.video {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} · {} · {} × {}",
                        video.name,
                        format_size(video.size),
                        video.width,
                        video.height
                    ))
                    .size(9.0)
                    .color(Color32::GRAY),
                );
            });
        }
    }

    fn show_export(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(RichText::new("✦  Export settings").size(14.0).strong());
            ui.label(
                RichText::new("Fine-tune your final video")
                    .size(10.0)
                    .color(Color32::GRAY),
            );
            ui.separator();
            ui.label(
                RichText::new("COMPRESSION")
                    .size(9.0)
                    .strong()
                    .color(Color32::GRAY),
            );
            ui.add_space(5.0);
            for (index, (title, subtitle, crf, preset)) in QUALITY.iter().enumerate() {
                ui.group(|ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.quality, index, "");
                        ui.vertical(|ui| {
                            ui.label(RichText::new(*title).size(11.0).strong());
                            ui.label(RichText::new(*subtitle).size(9.0).color(Color32::GRAY));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{preset} · {crf}"))
                                    .size(9.0)
                                    .color(Color32::from_rgb(173, 205, 124)),
                            );
                        });
                    });
                });
            }

            ui.add_space(10.0);
            ui.label(
                RichText::new("ENCODER")
                    .size(9.0)
                    .strong()
                    .color(Color32::GRAY),
            );
            ui.add_space(5.0);
            ui.horizontal_wrapped(|ui| {
                for (index, (title, _subtitle, encoder)) in ENCODERS.iter().enumerate() {
                    let available = matches!(encoder, VideoEncoder::Auto | VideoEncoder::Cpu)
                        || self.available_encoders.contains(encoder);
                    if ui
                        .add_enabled(
                            available,
                            egui::RadioButton::new(
                                self.encoder == index,
                                RichText::new(*title).size(10.0),
                            ),
                        )
                        .clicked()
                    {
                        self.encoder = index;
                    }
                    if index < ENCODERS.len() - 1 {
                        ui.add_space(6.0);
                    }
                }
            });
            ui.label(
                RichText::new(&self.encoder_status)
                    .size(9.0)
                    .color(Color32::GRAY),
            );

            ui.add_space(12.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(
                    RichText::new("▤  ESTIMATED OUTPUT")
                        .size(9.0)
                        .strong()
                        .color(Color32::GRAY),
                );
                ui.add_space(7.0);
                if let Some(video) = &self.video {
                    let timeline_duration = total_duration(&self.clips);
                    let estimate = estimated_size(
                        video,
                        timeline_duration,
                        self.speed,
                        QUALITY[self.quality].2,
                    );
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Original").size(9.0).color(Color32::GRAY));
                            ui.label(format_size(video.size));
                        });
                        ui.add_space(12.0);
                        ui.label("→");
                        ui.add_space(12.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("New file").size(9.0).color(Color32::GRAY));
                            ui.label(
                                RichText::new(format!("~{}", format_size(estimate)))
                                    .color(Color32::from_rgb(199, 243, 107)),
                            );
                        });
                    });
                    ui.add_space(5.0);
                    ui.label(
                        RichText::new(format!(
                            "{} clip{} · estimate only; actual size varies by content.",
                            self.clips.len(),
                            if self.clips.len() == 1 { "" } else { "s" }
                        ))
                        .size(9.0)
                        .color(Color32::GRAY),
                    );
                } else {
                    ui.label("Open a video to estimate output size.");
                }
            });
            ui.add_space(8.0);
            if let Some((message, is_error)) = &self.message {
                let color = if *is_error {
                    Color32::from_rgb(238, 143, 143)
                } else {
                    Color32::from_rgb(196, 232, 136)
                };
                ui.label(RichText::new(message).size(10.0).color(color));
                ui.add_space(4.0);
            }
            if let Some(progress) = self.export_progress {
                ui.add(
                    egui::ProgressBar::new(progress)
                        .text(format!("{:.0}%  Exporting video…", progress * 100.0)),
                );
                if ui.button("Cancel export").clicked() {
                    if let Some(cancel) = &self.cancel_tx {
                        let _ = cancel.send(());
                    }
                }
            } else if ui
                .add_enabled(
                    self.video.is_some() && !self.clips.is_empty(),
                    egui::Button::new("↓  Export video · MP4"),
                )
                .clicked()
            {
                self.export();
            }
            if let Some(elapsed) = self
                .export_started_at
                .map(|started_at| started_at.elapsed())
                .or(self.export_elapsed)
            {
                ui.label(format!("Elapsed: {}", format_time(elapsed.as_secs_f64())));
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new("🔒  Everything is processed locally.")
                    .size(9.0)
                    .color(Color32::GRAY),
            );
        });
    }
}

struct ExportSettings {
    video: VideoInfo,
    output: PathBuf,
    clips: Vec<Clip>,
    speed: f64,
    crf: u8,
    preset: &'static str,
    encoder: VideoEncoder,
}

fn inspect_video(path: &Path) -> Result<VideoInfo, String> {
    let output = command_without_console(ffprobe_executable())
        .args([
            "-v", "error", "-show_entries",
            "format=duration:stream=codec_type,width,height,avg_frame_rate,r_frame_rate:stream_side_data=rotation", "-of", "json",
        ])
        .arg(path)
        .output()
        .map_err(|error| {
            format!(
                "FFprobe was not found. Install FFmpeg (which includes FFprobe), then restart Videor. In PowerShell, verify with: where.exe ffprobe\nYou can also place ffprobe.exe beside Videor.\n{error}"
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "FFprobe could not read this video:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("Could not read video metadata: {error}"))?;
    let streams = metadata["streams"]
        .as_array()
        .ok_or("No readable streams found in this video.")?;
    let video_stream = streams
        .iter()
        .find(|stream| stream["codec_type"].as_str() == Some("video"))
        .ok_or("This file does not contain a video stream.")?;
    let duration = metadata["format"]["duration"]
        .as_str()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or("Could not read this video's duration.")?;
    let size = fs::metadata(path)
        .map_err(|error| format!("Could not read the file: {error}"))?
        .len();
    Ok(VideoInfo {
        path: path.to_path_buf(),
        name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string(),
        duration,
        size,
        width: video_stream["width"].as_u64().unwrap_or(0) as u32,
        height: video_stream["height"].as_u64().unwrap_or(0) as u32,
        frame_rate: parse_frame_rate(&video_stream["avg_frame_rate"])
            .or_else(|| parse_frame_rate(&video_stream["r_frame_rate"]))
            .unwrap_or(30.0),
        rotation: parse_video_rotation(video_stream),
        has_audio: streams
            .iter()
            .any(|stream| stream["codec_type"].as_str() == Some("audio")),
    })
}

fn parse_frame_rate(value: &Value) -> Option<f64> {
    let value = value.as_str()?;
    let (numerator, denominator) = value.split_once('/')?;
    let numerator = numerator.parse::<f64>().ok()?;
    let denominator = denominator.parse::<f64>().ok()?;
    let frame_rate = numerator / denominator;
    (frame_rate.is_finite() && (0.001..=1000.0).contains(&frame_rate)).then_some(frame_rate)
}

fn parse_video_rotation(stream: &Value) -> f64 {
    let side_data_rotation = stream["side_data_list"]
        .as_array()
        .and_then(|side_data| side_data.iter().find_map(|data| data["rotation"].as_f64()));
    side_data_rotation
        .or_else(|| {
            stream["tags"]["rotate"]
                .as_str()
                .and_then(|rotation| rotation.parse::<f64>().ok())
        })
        .filter(|rotation| rotation.is_finite())
        .unwrap_or(0.0)
}

fn preview_dimensions(video: &VideoInfo) -> (u32, u32) {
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

fn create_preview_decoder() -> (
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
                if frame_reader.join().is_err() {
                    let _ = errors.send(PreviewDecoderError {
                        generation,
                        message: "The preview frame reader stopped unexpectedly.".into(),
                    });
                }
                if stderr_reader.join().is_err() {
                    let _ = errors.send(PreviewDecoderError {
                        generation,
                        message: "The preview error reader stopped unexpectedly.".into(),
                    });
                }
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
                if frame_reader.join().is_err() {
                    let _ = errors.send(PreviewDecoderError {
                        generation,
                        message: "The preview frame reader stopped unexpectedly.".into(),
                    });
                }
                let stderr = match stderr_reader.join() {
                    Ok(stderr) => stderr,
                    Err(_) => {
                        let _ = errors.send(PreviewDecoderError {
                            generation,
                            message: "The preview error reader stopped unexpectedly.".into(),
                        });
                        Vec::new()
                    }
                };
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

fn extract_preview(path: &Path, time: f64) -> Result<Vec<u8>, String> {
    let output = command_without_console(ffmpeg_executable())
        .args(["-hide_banner", "-loglevel", "error", "-ss"])
        .arg(format!("{time:.3}"))
        .arg("-i")
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            "scale=960:-2",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "pipe:1",
        ])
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

fn run_export(settings: ExportSettings, events: Sender<ExportEvent>, cancel: Receiver<()>) {
    let stem = settings
        .output
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    let temporary = settings
        .output
        .with_file_name(format!(".{stem}-{}.tmp.mp4", std::process::id()));
    let duration = total_duration(&settings.clips) / settings.speed;
    let copy_full_video = should_copy_full_video(&settings);
    let mut command = command_without_console(ffmpeg_executable());
    command.args(["-y", "-hide_banner", "-loglevel", "error"]);
    if copy_full_video {
        command.arg("-i").arg(&settings.video.path);
        command.args(["-map", "0:v:0", "-map", "0:a:0?"]);
        command.args(["-c", "copy"]);
    } else {
        let has_audio = settings.video.has_audio;
        let filter_graph =
            build_export_filter_graph(settings.clips.len(), settings.speed, has_audio);
        for clip in &settings.clips {
            command
                .arg("-ss")
                .arg(format!("{:.3}", clip.start))
                .arg("-t")
                .arg(format!("{:.3}", clip.end - clip.start))
                .arg("-i")
                .arg(&settings.video.path);
        }
        command
            .arg("-filter_complex")
            .arg(filter_graph)
            .args(["-map", "[vout]"]);
        if has_audio {
            command.args(["-map", "[aout]", "-c:a", "aac", "-b:a", "160k"]);
        }
        let encoder = select_h264_encoder(settings.encoder);
        command_video_encoder(&mut command, encoder, settings.crf, settings.preset);
    }
    command
        .args(["-movflags", "+faststart", "-progress", "pipe:1", "-nostats"])
        .arg(&temporary)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let spawn_result = command.spawn();
    let mut child = match spawn_result {
        Ok(child) => child,
        Err(error) => {
            let _ = events.send(ExportEvent::Failed(format!(
                "FFmpeg was not found. Install FFmpeg, then restart Videor. In PowerShell, verify with: where.exe ffmpeg\nYou can also place ffmpeg.exe beside Videor.\n{error}"
            )));
            return;
        }
    };

    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = events.send(ExportEvent::Failed(
            "Could not read FFmpeg export progress.".into(),
        ));
        return;
    };
    let Some(stderr) = child.stderr.take() else {
        let _ = child.kill();
        let _ = events.send(ExportEvent::Failed(
            "Could not read FFmpeg error output.".into(),
        ));
        return;
    };
    let (progress_tx, progress_rx) = mpsc::channel();
    let progress_events = events.clone();
    thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().flatten() {
            if let Some(value) = line.strip_prefix("out_time_ms=") {
                if let Ok(microseconds) = value.parse::<f64>() {
                    let percent = (microseconds / 1_000_000.0 / duration).clamp(0.0, 0.99) as f32;
                    let _ = progress_events.send(ExportEvent::Progress(percent));
                }
            }
        }
        let _ = progress_tx.send(());
    });
    let stderr_reader = thread::spawn(move || {
        let mut text = String::new();
        let mut reader = BufReader::new(stderr);
        let _ = std::io::Read::read_to_string(&mut reader, &mut text);
        text
    });

    let status = loop {
        if cancel.try_recv().is_ok() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_file(&temporary);
            let _ = events.send(ExportEvent::Failed("Export cancelled.".into()));
            return;
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(&temporary);
                let _ = events.send(ExportEvent::Failed(format!(
                    "Could not check FFmpeg status: {error}"
                )));
                return;
            }
        }
    };
    let _ = progress_rx.recv_timeout(Duration::from_millis(500));
    let error_output = stderr_reader.join().unwrap_or_default();
    if !status.success() {
        let _ = fs::remove_file(&temporary);
        let message = if error_output.trim().is_empty() {
            format!("FFmpeg exited with {status}.")
        } else {
            error_output
        };
        let _ = events.send(ExportEvent::Failed(message));
        return;
    }

    let result = fs::metadata(&temporary)
        .map_err(|error| format!("Could not read the finished export: {error}"))
        .and_then(|metadata| {
            fs::copy(&temporary, &settings.output)
                .map(|_| metadata.len())
                .map_err(|error| format!("Could not save the export: {error}"))
        });
    let _ = fs::remove_file(&temporary);
    match result {
        Ok(size) => {
            let _ = events.send(ExportEvent::Progress(1.0));
            let _ = events.send(ExportEvent::Finished(settings.output, size));
        }
        Err(error) => {
            let _ = events.send(ExportEvent::Failed(error));
        }
    }
}

fn ffmpeg_executable() -> PathBuf {
    adjacent_executable("ffmpeg.exe").unwrap_or_else(|| PathBuf::from("ffmpeg"))
}

fn command_without_console(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

fn ffprobe_executable() -> PathBuf {
    adjacent_executable("ffprobe.exe").unwrap_or_else(|| PathBuf::from("ffprobe"))
}

fn available_h264_encoders() -> Vec<VideoEncoder> {
    let mut available = vec![VideoEncoder::Cpu];
    for (name, encoder) in [
        ("h264_nvenc", VideoEncoder::Nvidia),
        ("h264_amf", VideoEncoder::Amd),
        ("h264_qsv", VideoEncoder::Intel),
    ] {
        if probe_h264_encoder(name) {
            available.push(encoder);
        }
    }
    available
}

fn should_copy_full_video(settings: &ExportSettings) -> bool {
    should_copy_full_video_range(&settings.clips, settings.speed, settings.video.duration)
}

fn should_copy_full_video_range(clips: &[Clip], speed: f64, duration: f64) -> bool {
    clips.len() == 1
        && (speed - 1.0).abs() < f64::EPSILON
        && (clips[0].start - 0.0).abs() < f64::EPSILON
        && (clips[0].end - duration).abs() < 0.001
}

fn build_export_filter_graph(clip_count: usize, speed: f64, has_audio: bool) -> String {
    if clip_count == 0 {
        return String::new();
    }

    let mut filters = Vec::new();
    let mut concat_inputs = Vec::new();
    for index in 0..clip_count {
        filters.push(format!(
            "[{index}:v:0]setpts=PTS-STARTPTS,setpts=PTS/{speed:.6}[v{index}]"
        ));
        concat_inputs.push(format!("[v{index}]"));
        if has_audio {
            filters.push(format!(
                "[{index}:a:0]asetpts=PTS-STARTPTS,atempo={speed:.6}[a{index}]"
            ));
            concat_inputs.push(format!("[a{index}]"));
        }
    }
    filters.push(format!(
        "{}concat=n={clip_count}:v=1:a={}[vout]{}",
        concat_inputs.join(""),
        if has_audio { 1 } else { 0 },
        if has_audio { "[aout]" } else { "" }
    ));
    filters.join(";")
}

fn probe_h264_encoder(name: &str) -> bool {
    let output = command_without_console(ffmpeg_executable())
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:size=256x256:duration=0.1:rate=1",
            "-frames:v",
            "1",
            "-c:v",
            name,
            "-pix_fmt",
            "yuv420p",
            "-f",
            "null",
            "-",
        ])
        .output();
    output
        .map(|result| result.status.success())
        .unwrap_or(false)
}

fn select_h264_encoder(preference: VideoEncoder) -> VideoEncoder {
    match preference {
        VideoEncoder::Nvidia if probe_h264_encoder("h264_nvenc") => VideoEncoder::Nvidia,
        VideoEncoder::Amd if probe_h264_encoder("h264_amf") => VideoEncoder::Amd,
        VideoEncoder::Intel if probe_h264_encoder("h264_qsv") => VideoEncoder::Intel,
        VideoEncoder::Auto => {
            for encoder in [
                ("h264_nvenc", VideoEncoder::Nvidia),
                ("h264_amf", VideoEncoder::Amd),
                ("h264_qsv", VideoEncoder::Intel),
            ] {
                if probe_h264_encoder(encoder.0) {
                    return encoder.1;
                }
            }
            VideoEncoder::Cpu
        }
        VideoEncoder::Cpu => VideoEncoder::Cpu,
        _ => VideoEncoder::Cpu,
    }
}

fn command_video_encoder(command: &mut Command, encoder: VideoEncoder, crf: u8, preset: &str) {
    match encoder {
        VideoEncoder::Nvidia => {
            let nvenc_preset = match preset {
                "slow" => "p7",
                "veryfast" => "p1",
                _ => "p4",
            };
            command
                .args(["-c:v", "h264_nvenc", "-preset"])
                .arg(nvenc_preset)
                .args(["-tune", "hq", "-rc", "vbr", "-cq"])
                .arg(crf.to_string());
        }
        VideoEncoder::Amd => {
            let amf_quality = match preset {
                "slow" => "quality",
                "veryfast" => "speed",
                _ => "balanced",
            };
            command
                .args(["-c:v", "h264_amf", "-quality"])
                .arg(amf_quality)
                .args(["-rc", "cqp", "-qp_i"])
                .arg(crf.to_string())
                .args(["-qp_p"])
                .arg(crf.to_string())
                .args(["-qp_b"])
                .arg(crf.to_string());
        }
        VideoEncoder::Intel => {
            let qsv_preset = match preset {
                "slow" => "slow",
                "veryfast" => "veryfast",
                _ => "medium",
            };
            command
                .args(["-c:v", "h264_qsv", "-preset"])
                .arg(qsv_preset)
                .args(["-global_quality"])
                .arg(crf.to_string());
        }
        VideoEncoder::Cpu | VideoEncoder::Auto => {
            command
                .args(["-c:v", "libx264", "-preset"])
                .arg(preset)
                .args(["-crf"])
                .arg(crf.to_string());
        }
    }
}

fn adjacent_executable(name: &str) -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(|directory| directory.join(name))
        .filter(|path| path.is_file())
}

fn total_duration(clips: &[Clip]) -> f64 {
    clips
        .iter()
        .map(|clip| (clip.end - clip.start).max(0.0))
        .sum()
}

fn reorder_clip(clips: &mut Vec<Clip>, from: usize, insertion: usize) -> Option<usize> {
    if from >= clips.len() {
        return None;
    }
    let target = if from < insertion {
        insertion.saturating_sub(1)
    } else {
        insertion
    }
    .min(clips.len() - 1);
    if from != target {
        let clip = clips.remove(from);
        clips.insert(target, clip);
    }
    Some(target)
}

fn estimated_size(video: &VideoInfo, timeline_duration: f64, speed: f64, crf: u8) -> u64 {
    let retained_fraction = (timeline_duration.max(0.0) / video.duration) / speed;
    (video.size as f64 * retained_fraction * 2.0_f64.powf((24.0 - crf as f64) / 6.0)).max(1.0)
        as u64
}

fn format_time(seconds: f64) -> String {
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

fn format_size(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitting_preserves_duration_and_selects_the_second_part() {
        let mut app = VideorApp::default();
        app.clips = vec![Clip {
            start: 0.0,
            end: 10.0,
        }];
        app.selected_clip = Some(0);
        app.current_time = 4.0;

        app.split_selected_clip();

        assert_eq!(app.clips.len(), 2);
        assert_eq!(app.clips[0].start, 0.0);
        assert_eq!(app.clips[0].end, 4.0);
        assert_eq!(app.clips[1].start, 4.0);
        assert_eq!(app.clips[1].end, 10.0);
        assert_eq!(total_duration(&app.clips), 10.0);
        assert_eq!(app.selected_clip, Some(1));
    }

    #[test]
    fn reordering_moves_a_clip_to_the_drop_position() {
        let mut clips = vec![
            Clip {
                start: 0.0,
                end: 1.0,
            },
            Clip {
                start: 1.0,
                end: 2.0,
            },
            Clip {
                start: 2.0,
                end: 3.0,
            },
        ];

        let moved_to = reorder_clip(&mut clips, 0, 3);

        assert_eq!(moved_to, Some(2));
        assert_eq!(clips[0].start, 1.0);
        assert_eq!(clips[1].start, 2.0);
        assert_eq!(clips[2].start, 0.0);
    }

    #[test]
    fn deleting_a_clip_keeps_the_other_clip_ranges_in_order() {
        let mut app = VideorApp::default();
        app.clips = vec![
            Clip {
                start: 0.0,
                end: 2.0,
            },
            Clip {
                start: 4.0,
                end: 6.0,
            },
        ];
        app.selected_clip = Some(0);

        app.delete_selected_clip();

        assert_eq!(app.clips.len(), 1);
        assert_eq!(app.clips[0].start, 4.0);
        assert_eq!(app.clips[0].end, 6.0);
        assert_eq!(app.current_time, 4.0);
    }

    #[test]
    fn seeking_timeline_position_maps_across_reordered_clips() {
        let mut app = VideorApp::default();
        app.clips = vec![
            Clip {
                start: 5.0,
                end: 9.0,
            },
            Clip {
                start: 20.0,
                end: 26.0,
            },
        ];

        app.seek_timeline_position(5.0);

        assert_eq!(app.active_clip, 1);
        assert_eq!(app.selected_clip, Some(1));
        assert_eq!(app.current_time, 21.0);
    }

    #[test]
    fn full_unchanged_video_uses_the_stream_copy_fast_path() {
        let clips = vec![Clip {
            start: 0.0,
            end: 12.0,
        }];

        assert!(should_copy_full_video_range(&clips, 1.0, 12.0));
        assert!(!should_copy_full_video_range(&clips, 1.25, 12.0));
        assert!(!should_copy_full_video_range(
            &[Clip {
                start: 1.0,
                end: 12.0
            }],
            1.0,
            12.0,
        ));
    }

    #[test]
    fn export_filter_graph_handles_multiple_clips_without_audio() {
        let graph = build_export_filter_graph(2, 1.25, false);

        assert!(graph.contains("[0:v:0]setpts=PTS-STARTPTS,setpts=PTS/1.250000[v0]"));
        assert!(graph.contains("[1:v:0]setpts=PTS-STARTPTS,setpts=PTS/1.250000[v1]"));
        assert!(graph.contains("[v0][v1]concat=n=2:v=1:a=0[vout]"));
        assert!(!graph.contains("atempo"));
        assert!(!graph.contains("[aout]"));
    }

    #[test]
    fn export_filter_graph_interleaves_video_and_audio_for_concatenation() {
        let graph = build_export_filter_graph(3, 0.5, true);

        assert!(graph.contains("[0:a:0]asetpts=PTS-STARTPTS,atempo=0.500000[a0]"));
        assert!(graph.contains("[1:a:0]asetpts=PTS-STARTPTS,atempo=0.500000[a1]"));
        assert!(graph.contains("[2:a:0]asetpts=PTS-STARTPTS,atempo=0.500000[a2]"));
        assert!(graph.contains("[v0][a0][v1][a1][v2][a2]concat=n=3:v=1:a=1[vout][aout]"));
    }

    #[test]
    fn export_filter_graph_handles_an_empty_timeline() {
        assert!(build_export_filter_graph(0, 1.0, true).is_empty());
    }

    #[test]
    fn reorder_is_preserved_in_timeline_duration_and_seek() {
        let mut clips = vec![
            Clip {
                start: 10.0,
                end: 14.0,
            },
            Clip {
                start: 20.0,
                end: 24.0,
            },
        ];
        reorder_clip(&mut clips, 0, 2);

        assert_eq!(total_duration(&clips), 8.0);

        let mut app = VideorApp::default();
        app.clips = clips;
        app.seek_timeline_position(5.0);

        assert_eq!(app.active_clip, 1);
        assert_eq!(app.current_time, 11.0);
    }

    #[test]
    fn deleting_the_last_clip_keeps_a_valid_timeline_position() {
        let mut app = VideorApp::default();
        app.clips = vec![
            Clip {
                start: 2.0,
                end: 4.0,
            },
            Clip {
                start: 8.0,
                end: 12.0,
            },
        ];
        app.selected_clip = Some(1);

        app.delete_selected_clip();

        assert_eq!(app.clips.len(), 1);
        assert_eq!(app.selected_clip, Some(0));
        assert_eq!(app.active_clip, 0);
        assert_eq!(app.current_time, 2.0);
        assert!(!app.playing);
    }

    #[test]
    fn export_duration_applies_timeline_duration_and_playback_speed() {
        let clips = vec![
            Clip {
                start: 5.0,
                end: 9.0,
            },
            Clip {
                start: 20.0,
                end: 24.0,
            },
        ];

        assert_eq!(total_duration(&clips) / 2.0, 4.0);
        assert_eq!(total_duration(&clips) / 0.5, 16.0);
    }

    #[test]
    fn compression_presets_include_a_speed_value() {
        assert_eq!(QUALITY[0].3, "slow");
        assert_eq!(QUALITY[1].3, "medium");
        assert_eq!(QUALITY[2].3, "veryfast");
    }

    #[test]
    fn frame_rate_parses_rational_values_and_rejects_invalid_values() {
        let frame_rate = parse_frame_rate(&serde_json::json!("24000/1001")).unwrap();
        assert!((frame_rate - 23.976).abs() < 0.001);
        assert_eq!(parse_frame_rate(&serde_json::json!("0/0")), None);
        assert_eq!(parse_frame_rate(&serde_json::json!("invalid")), None);
    }

    #[test]
    fn preview_dimensions_follow_video_rotation() {
        let mut video = VideoInfo {
            path: PathBuf::new(),
            name: String::new(),
            duration: 1.0,
            size: 0,
            width: 1920,
            height: 1080,
            frame_rate: 30.0,
            rotation: 0.0,
            has_audio: false,
        };
        assert_eq!(preview_dimensions(&video), (960, 540));

        video.rotation = 90.0;
        assert_eq!(preview_dimensions(&video), (960, 1706));
    }
}
