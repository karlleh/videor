#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use egui::{Color32, RichText, TextureHandle, Vec2};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

const SPEEDS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
const QUALITY: [(&str, &str, u8); 3] = [
    ("High quality", "Sharper detail · larger file", 20),
    ("Balanced", "Great quality · smaller file", 24),
    ("Smaller file", "Compact · slight detail loss", 28),
];

#[derive(Clone)]
struct VideoInfo {
    path: PathBuf,
    name: String,
    duration: f64,
    size: u64,
    width: u32,
    height: u32,
    has_audio: bool,
}

enum ExportEvent {
    Progress(f32),
    Finished(PathBuf, u64),
    Failed(String),
}

struct VideorApp {
    video: Option<VideoInfo>,
    start: f64,
    end: f64,
    speed: f64,
    quality: usize,
    current_time: f64,
    playing: bool,
    last_tick: Instant,
    last_preview_time: Option<f64>,
    preview: Option<TextureHandle>,
    preview_error: Option<String>,
    export_rx: Option<Receiver<ExportEvent>>,
    cancel_tx: Option<Sender<()>>,
    export_progress: Option<f32>,
    message: Option<(String, bool)>,
}

impl Default for VideorApp {
    fn default() -> Self {
        Self {
            video: None,
            start: 0.0,
            end: 0.0,
            speed: 1.0,
            quality: 1,
            current_time: 0.0,
            playing: false,
            last_tick: Instant::now(),
            last_preview_time: None,
            preview: None,
            preview_error: None,
            export_rx: None,
            cancel_tx: None,
            export_progress: None,
            message: None,
        }
    }
}

impl VideorApp {
    fn open_video(&mut self, path: PathBuf) {
        match inspect_video(&path) {
            Ok(video) => {
                self.start = 0.0;
                self.end = video.duration;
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
        if self.start < 0.0 || self.end > video.duration || self.end <= self.start {
            self.message = Some(("Choose a valid trim range before exporting.".into(), true));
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
            start: self.start,
            end: self.end,
            speed: self.speed,
            crf: QUALITY[self.quality].2,
        };
        let (event_tx, event_rx) = mpsc::channel();
        let (cancel_tx, cancel_rx) = mpsc::channel();
        thread::spawn(move || run_export(settings, event_tx, cancel_rx));
        self.export_rx = Some(event_rx);
        self.cancel_tx = Some(cancel_tx);
        self.export_progress = Some(0.0);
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
            self.export_rx = None;
            self.cancel_tx = None;
            self.export_progress = None;
        }
    }

    fn update_playback(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_tick).as_secs_f64();
        self.last_tick = now;
        if self.playing {
            self.current_time += elapsed * self.speed;
            if self.current_time >= self.end {
                self.current_time = self.end;
                self.playing = false;
            }
        }
    }

    fn update_preview(&mut self, ctx: &egui::Context) {
        let Some(video) = self.video.as_ref() else {
            return;
        };
        let needs_preview = self
            .last_preview_time
            .map(|last| (self.current_time - last).abs() >= 0.2)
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
                    self.preview = Some(ctx.load_texture(
                        "video-preview",
                        color_image,
                        egui::TextureOptions::LINEAR,
                    ));
                    self.preview_error = None;
                }
                Err(error) => {
                    self.preview_error = Some(format!("Could not decode preview frame: {error}"))
                }
            },
            Err(error) => self.preview_error = Some(error),
        }
        self.last_preview_time = Some(self.current_time);
    }
}

impl eframe::App for VideorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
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
                ui.separator();
                ui.label(
                    RichText::new("MY WORKSPACE")
                        .size(10.0)
                        .color(Color32::from_rgb(150, 156, 151)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new("🔒  Files stay on your device")
                            .size(10.0)
                            .color(Color32::from_rgb(160, 166, 160)),
                    );
                });
            });
        });

        egui::SidePanel::left("sidebar")
            .default_width(170.0)
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_space(20.0);
                ui.label(
                    RichText::new("WORKSPACE")
                        .size(10.0)
                        .strong()
                        .color(Color32::GRAY),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new("◧  Video editor")
                        .size(13.0)
                        .color(Color32::from_rgb(207, 238, 159)),
                );
                if ui.button("📂  Open a video").clicked() {
                    self.choose_video();
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.label(
                        RichText::new("VIDEOR · EARLY ACCESS")
                            .size(9.0)
                            .color(Color32::DARK_GRAY),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Quick edits, processed locally.")
                            .size(10.0)
                            .color(Color32::GRAY),
                    );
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
                    |ui| self.show_editor(ui),
                );
                ui.add_space(14.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(export_width, ui.available_height()),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| self.show_export(ui),
                );
            });
        });

        if self.playing || self.export_progress.is_some() {
            ctx.request_repaint_after(Duration::from_millis(80));
        } else {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }
}

impl VideorApp {
    fn show_editor(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("●  PREVIEW")
                        .size(10.0)
                        .strong()
                        .color(Color32::from_rgb(199, 243, 107)),
                );
                if let Some(video) = &self.video {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{} × {}", video.width, video.height))
                                .size(10.0)
                                .color(Color32::GRAY),
                        );
                    });
                }
            });
            ui.add_space(6.0);
            let preview_size = Vec2::new(
                ui.available_width(),
                (ui.available_height() * 0.53).clamp(210.0, 350.0),
            );
            let preview = egui::Frame::new()
                .fill(Color32::from_rgb(11, 12, 13))
                .stroke(egui::Stroke::new(1.0_f32, Color32::from_gray(43)))
                .corner_radius(egui::CornerRadius::same(5))
                .show(ui, |ui| {
                    ui.set_min_size(preview_size);
                    ui.set_max_size(preview_size);
                    if let Some(texture) = &self.preview {
                        let source_size = texture.size_vec2();
                        let scale =
                            (preview_size.x / source_size.x).min(preview_size.y / source_size.y);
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
            let (has_hovered_files, pointer_pos, dropped_file) = ui.ctx().input(|input| {
                let pointer_pos = input.pointer.hover_pos();
                let dropped_file = pointer_pos
                    .filter(|pos| preview_rect.contains(*pos))
                    .and_then(|_| {
                        input
                            .raw
                            .dropped_files
                            .iter()
                            .find_map(|file| file.path.clone())
                    });
                (
                    !input.raw.hovered_files.is_empty(),
                    pointer_pos,
                    dropped_file,
                )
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
            if let Some(path) = dropped_file {
                self.open_video(path);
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
                    if !self.playing
                        && (self.current_time < self.start || self.current_time >= self.end)
                    {
                        self.current_time = self.start;
                        self.last_preview_time = None;
                    }
                    self.playing = !self.playing;
                    self.last_tick = Instant::now();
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

        ui.add_space(10.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("✂  Trim your video").size(12.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new("Set the range to keep")
                            .size(9.0)
                            .color(Color32::GRAY),
                    );
                });
            });
            if let Some(video) = self.video.clone() {
                ui.add_space(8.0);
                ui.add(
                    egui::Slider::new(&mut self.current_time, 0.0..=video.duration)
                        .show_value(false)
                        .text("Seek"),
                );
                ui.horizontal(|ui| {
                    ui.label(format_time(0.0));
                    ui.add_space((ui.available_width() - 70.0).max(0.0));
                    ui.label(format_time(video.duration));
                });
                ui.add_space(6.0);
                ui.add(
                    egui::Slider::new(&mut self.start, 0.0..=(self.end - 0.1).max(0.0)).text("IN"),
                );
                ui.add(
                    egui::Slider::new(
                        &mut self.end,
                        (self.start + 0.1).min(video.duration)..=video.duration,
                    )
                    .text("OUT"),
                );
                ui.label(
                    RichText::new(format!(
                        "Selected duration: {}",
                        format_time((self.end - self.start).max(0.0))
                    ))
                    .size(10.0)
                    .color(Color32::LIGHT_GRAY),
                );
                if self.current_time < self.start || self.current_time > self.end {
                    self.current_time = self.start;
                    self.last_preview_time = None;
                }
            } else {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(
                        "Trim handles and exact time controls appear when a video is open.",
                    )
                    .size(10.0)
                    .color(Color32::GRAY),
                );
            }
        });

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
            for (index, (title, subtitle, crf)) in QUALITY.iter().enumerate() {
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
                                RichText::new(format!("CRF {crf}"))
                                    .size(9.0)
                                    .color(Color32::from_rgb(173, 205, 124)),
                            );
                        });
                    });
                });
            }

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
                    let estimate = estimated_size(
                        video,
                        self.start,
                        self.end,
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
                        RichText::new("Estimate only; actual size varies by content.")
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
                    self.video.is_some(),
                    egui::Button::new("↓  Export video · MP4"),
                )
                .clicked()
            {
                self.export();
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
    start: f64,
    end: f64,
    speed: f64,
    crf: u8,
}

fn inspect_video(path: &Path) -> Result<VideoInfo, String> {
    let output = Command::new(ffprobe_executable())
        .args([
            "-v", "error", "-show_entries",
            "format=duration:stream=codec_type,width,height", "-of", "json",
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
        has_audio: streams
            .iter()
            .any(|stream| stream["codec_type"].as_str() == Some("audio")),
    })
}

fn extract_preview(path: &Path, time: f64) -> Result<Vec<u8>, String> {
    let output = Command::new(ffmpeg_executable())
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
    let duration = (settings.end - settings.start) / settings.speed;
    let mut command = Command::new(ffmpeg_executable());
    command
        .args(["-y", "-hide_banner", "-loglevel", "error", "-ss"])
        .arg(format!("{:.3}", settings.start))
        .arg("-i")
        .arg(&settings.video.path)
        .arg("-t")
        .arg(format!("{:.3}", settings.end - settings.start))
        .arg("-vf")
        .arg(format!("setpts=PTS/{}", settings.speed))
        .args(["-c:v", "libx264", "-preset", "medium", "-crf"])
        .arg(settings.crf.to_string());
    if settings.video.has_audio {
        command
            .args(["-af"])
            .arg(format!("atempo={}", settings.speed))
            .args(["-c:a", "aac", "-b:a", "160k"]);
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

fn ffprobe_executable() -> PathBuf {
    adjacent_executable("ffprobe.exe").unwrap_or_else(|| PathBuf::from("ffprobe"))
}

fn adjacent_executable(name: &str) -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(|directory| directory.join(name))
        .filter(|path| path.is_file())
}

fn estimated_size(video: &VideoInfo, start: f64, end: f64, speed: f64, crf: u8) -> u64 {
    let retained_fraction = ((end - start).max(0.0) / video.duration) / speed;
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

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1250.0, 820.0])
            .with_min_inner_size([1000.0, 680.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Videor",
        options,
        Box::new(|_context| Ok(Box::<VideorApp>::default())),
    )
}
