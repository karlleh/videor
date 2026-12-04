use crate::export::{estimated_size, quality_settings, VideoEncoder, CODECS, ENCODERS, QUALITY};
use crate::preview::PreviewCommand;
use crate::state::VideorApp;
use crate::state::{format_size, format_time, timeline_duration, SPEEDS};
use eframe::egui;
use egui::{Color32, RichText, Vec2};
use std::time::{Duration, Instant};

fn lucide_icon(
    source: egui::ImageSource<'static>,
    size: f32,
    tint: Color32,
) -> egui::Image<'static> {
    egui::Image::new(source)
        .fit_to_exact_size(Vec2::splat(size))
        .tint(tint)
}

fn icon_label(
    ui: &mut egui::Ui,
    source: egui::ImageSource<'static>,
    text: impl Into<egui::WidgetText>,
    size: f32,
) {
    let tint = ui.visuals().text_color();
    icon_label_with_tint(ui, source, text, size, tint);
}

fn icon_label_with_tint(
    ui: &mut egui::Ui,
    source: egui::ImageSource<'static>,
    text: impl Into<egui::WidgetText>,
    size: f32,
    tint: Color32,
) {
    ui.horizontal(|ui| {
        ui.add(lucide_icon(source, size, tint));
        ui.label(text);
    });
}

pub(crate) fn update_app(app: &mut VideorApp, ctx: &egui::Context, _frame: &mut eframe::Frame) {
    egui_extras::install_image_loaders(ctx);
    if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Z)) {
        app.undo_timeline_edit();
    }
    app.update_dropped_file(ctx);
    app.update_export();
    app.update_playback();
    app.update_preview(ctx);
    app.update_audio_preview();

    egui::TopBottomPanel::top("topbar").show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            icon_label_with_tint(
                ui,
                egui::include_image!("../assets/lucide/video.svg"),
                egui::RichText::new("VIDEOR")
                    .size(17.0)
                    .strong()
                    .color(egui::Color32::from_rgb(199, 243, 107)),
                18.0,
                egui::Color32::from_rgb(199, 243, 107),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                icon_label_with_tint(
                    ui,
                    egui::include_image!("../assets/lucide/lock-keyhole.svg"),
                    egui::RichText::new("Files stay on your device")
                        .size(10.0)
                        .color(egui::Color32::from_rgb(160, 166, 160)),
                    12.0,
                    egui::Color32::from_rgb(160, 166, 160),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "v{} · build {}",
                        env!("CARGO_PKG_VERSION"),
                        env!("VIDEOR_BUILD_NUMBER")
                    ))
                    .size(10.0)
                    .color(egui::Color32::from_rgb(160, 166, 160)),
                );
            });
        });
    });

    egui::CentralPanel::default().show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("EDIT & COMPRESS")
                        .size(10.0)
                        .strong()
                        .color(egui::Color32::from_rgb(160, 192, 106)),
                );
                ui.heading(
                    egui::RichText::new("Your video, your way.")
                        .size(25.0)
                        .strong(),
                );
                ui.label(
                    egui::RichText::new(
                        "Arrange video and audio on separate tracks, then trim and export.",
                    )
                    .size(11.0)
                    .color(egui::Color32::GRAY),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::image_and_text(
                            lucide_icon(
                                egui::include_image!("../assets/lucide/folder-open.svg"),
                                16.0,
                                Color32::WHITE,
                            ),
                            "Open video",
                        )
                        .image_tint_follows_text_color(true),
                    )
                    .clicked()
                {
                    app.choose_video();
                }
            });
        });
        ui.add_space(16.0);

        let export_width = 275.0_f32.min((ui.available_width() * 0.36).max(240.0));
        let left_width = (ui.available_width() - export_width - 14.0).max(300.0);
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::Vec2::new(left_width, ui.available_height()),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(ui.available_height())
                        .show(ui, |ui| app.show_editor(ui));
                },
            );
            ui.add_space(14.0);
            ui.allocate_ui_with_layout(
                egui::Vec2::new(export_width, ui.available_height()),
                egui::Layout::top_down(egui::Align::Min),
                |ui| app.show_export(ui),
            );
        });
    });

    if app.playing {
        let frame_rate = app
            .video
            .as_ref()
            .map(|video| video.frame_rate * app.speed)
            .unwrap_or(30.0);
        ctx.request_repaint_after(Duration::from_secs_f64(1.0 / frame_rate));
    } else if app.export_progress.is_some() {
        ctx.request_repaint_after(Duration::from_millis(80));
    } else {
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

impl eframe::App for VideorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        update_app(self, ctx, _frame);
    }
}

impl Drop for VideorApp {
    fn drop(&mut self) {
        let _ = self.preview_command_tx.send(PreviewCommand::Stop);
        let _ = self.audio_preview.stop();
    }
}
impl VideorApp {
    pub(crate) fn show_timeline(&mut self, ui: &mut egui::Ui) {
        ui.add_space(10.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                icon_label(
                    ui,
                    egui::include_image!("../assets/lucide/film.svg"),
                    RichText::new("TIMELINE").size(12.0).strong(),
                    14.0,
                );
                if !self.clips.is_empty() || !self.audio_clips.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "{} video · {} audio · {} total",
                            self.clips.len(),
                            self.audio_clips.len(),
                            format_time(timeline_duration(
                                &self.clips,
                                &self.audio_clips,
                                self.speed
                            ))
                        ))
                        .size(9.0)
                        .color(Color32::GRAY),
                    );
                }
                if ui
                    .add_enabled(
                        !self.undo_stack.is_empty(),
                        egui::Button::new("Undo (Ctrl+Z)"),
                    )
                    .clicked()
                {
                    self.undo_timeline_edit();
                }
                if ui.button("Add audio").clicked() {
                    self.choose_audio();
                }
            });

            if self.clips.is_empty() && self.audio_clips.is_empty() {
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
                RichText::new("New audio starts at the playhead · drag clips to position them · click to seek.")
                    .size(9.0)
                    .color(Color32::GRAY),
            );
            ui.add_space(4.0);

            let track_width = ui.available_width().max(1.0);
            let total = timeline_duration(&self.clips, &self.audio_clips, self.speed).max(10.0);
            let pixels_per_second = track_width / total as f32;
            let mut seek_request = None;
            let mut selected_after_seek = None;
            let mut video_moved = false;
            let mut audio_moved = false;
            let (video_track, video_track_response) =
                ui.allocate_exact_size(Vec2::new(track_width, 36.0), egui::Sense::click());
            ui.painter()
                .rect_filled(video_track, 3.0, Color32::from_gray(27));
            ui.painter().text(
                egui::pos2(video_track.left() + 6.0, video_track.center().y),
                egui::Align2::LEFT_CENTER,
                "VIDEO",
                egui::FontId::proportional(9.0),
                Color32::from_gray(150),
            );
            for (index, clip) in self.clips.iter_mut().enumerate() {
                let clip_duration = (clip.end - clip.start) / self.speed;
                let rect = egui::Rect::from_min_size(
                    egui::pos2(
                        video_track.left() + clip.position as f32 * pixels_per_second,
                        video_track.top() + 2.0,
                    ),
                    Vec2::new(
                        (clip_duration as f32 * pixels_per_second).max(16.0),
                        video_track.height() - 4.0,
                    ),
                );
                let response = ui.interact(
                    rect,
                    ui.id().with(("video-clip", index)),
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
                        Color32::from_rgb(199, 243, 107),
                    ),
                    egui::StrokeKind::Inside,
                );
                if rect.width() > 42.0 {
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        format!("Video {} · {}", index + 1, format_time(clip_duration)),
                        egui::FontId::proportional(9.0),
                        Color32::WHITE,
                    );
                }
                if response.clicked() {
                    self.selected_clip = Some(index);
                    self.selected_audio_clip = None;
                    selected_after_seek = Some((true, index));
                    if let Some(pointer) = response.interact_pointer_pos() {
                        seek_request = Some(
                            clip.position
                                + ((pointer.x - rect.left()) / pixels_per_second)
                                    .clamp(0.0, clip_duration as f32)
                                    as f64,
                        );
                    }
                }
                if response.dragged() {
                    self.selected_clip = Some(index);
                    self.selected_audio_clip = None;
                    video_moved = true;
                    clip.position = (clip.position
                        + (response.drag_delta().x / pixels_per_second) as f64)
                        .max(0.0);
                }
            }
            if video_moved {
                if self.playing {
                    self.playing = false;
                    self.stop_preview_decoder();
                    self.stop_audio_preview();
                }
                self.last_preview_time = None;
            }
            if video_track_response.clicked() {
                if let Some(pointer) = video_track_response.interact_pointer_pos() {
                    seek_request = Some(((pointer.x - video_track.left()) / pixels_per_second) as f64);
                }
            }

            ui.add_space(3.0);
            let (audio_track, audio_track_response) =
                ui.allocate_exact_size(Vec2::new(track_width, 36.0), egui::Sense::click());
            ui.painter()
                .rect_filled(audio_track, 3.0, Color32::from_gray(27));
            ui.painter().text(
                egui::pos2(audio_track.left() + 6.0, audio_track.center().y),
                egui::Align2::LEFT_CENTER,
                "AUDIO",
                egui::FontId::proportional(9.0),
                Color32::from_gray(150),
            );
            for (index, clip) in self.audio_clips.iter_mut().enumerate() {
                let clip_duration = (clip.end - clip.start) / self.speed;
                let rect = egui::Rect::from_min_size(
                    egui::pos2(
                        audio_track.left() + clip.position as f32 * pixels_per_second,
                        audio_track.top() + 2.0,
                    ),
                    Vec2::new(
                        (clip_duration as f32 * pixels_per_second).max(16.0),
                        audio_track.height() - 4.0,
                    ),
                );
                let response = ui.interact(
                    rect,
                    ui.id().with(("audio-clip", index)),
                    egui::Sense::click_and_drag(),
                );
                let selected = self.selected_audio_clip == Some(index);
                ui.painter().rect_filled(
                    rect.shrink(1.0),
                    3.0,
                    if selected {
                        Color32::from_rgb(48, 126, 130)
                    } else {
                        Color32::from_rgb(35, 83, 87)
                    },
                );
                ui.painter().rect_stroke(
                    rect.shrink(1.0),
                    3.0,
                    egui::Stroke::new(
                        if selected { 2.0_f32 } else { 1.0_f32 },
                        Color32::from_rgb(113, 205, 200),
                    ),
                    egui::StrokeKind::Inside,
                );
                if rect.width() > 42.0 {
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        format!("{} · {}", clip.media.name, format_time(clip_duration)),
                        egui::FontId::proportional(9.0),
                        Color32::WHITE,
                    );
                }
                if response.clicked() {
                    self.selected_audio_clip = Some(index);
                    self.selected_clip = None;
                    selected_after_seek = Some((false, index));
                    if let Some(pointer) = response.interact_pointer_pos() {
                        seek_request = Some(
                            clip.position
                                + ((pointer.x - rect.left()) / pixels_per_second)
                                    .clamp(0.0, clip_duration as f32)
                                    as f64,
                        );
                    }
                }
                if response.dragged() {
                    self.selected_audio_clip = Some(index);
                    self.selected_clip = None;
                    audio_moved = true;
                    clip.position = (clip.position
                        + (response.drag_delta().x / pixels_per_second) as f64)
                        .max(0.0);
                }
            }
            if audio_moved && self.playing {
                self.playing = false;
                self.stop_preview_decoder();
                self.stop_audio_preview();
                self.last_preview_time = None;
            }
            if audio_track_response.clicked() {
                if let Some(pointer) = audio_track_response.interact_pointer_pos() {
                    seek_request = Some(((pointer.x - audio_track.left()) / pixels_per_second) as f64);
                }
            }
            if let Some(position) = seek_request {
                self.seek_timeline_position(position);
            }
            if let Some((is_video, index)) = selected_after_seek {
                if is_video {
                    self.selected_clip = Some(index);
                    self.selected_audio_clip = None;
                } else {
                    self.selected_clip = None;
                    self.selected_audio_clip = Some(index);
                }
            }

            ui.horizontal(|ui| {
                let selected_video = self.selected_clip.and_then(|index| self.clips.get(index));
                let can_split_video = selected_video
                    .map(|clip| {
                        let end = clip.position + (clip.end - clip.start) / self.speed;
                        self.current_time > clip.position + 0.1 && self.current_time < end - 0.1
                    })
                    .unwrap_or(false);
                let selected_audio = self
                    .selected_audio_clip
                    .and_then(|index| self.audio_clips.get(index));
                let can_split_audio = selected_audio
                    .map(|clip| {
                        let end = clip.position + (clip.end - clip.start) / self.speed;
                        self.current_time > clip.position + 0.1 && self.current_time < end - 0.1
                    })
                    .unwrap_or(false);
                if ui
                    .add_enabled(
                        can_split_video || can_split_audio,
                        egui::Button::image_and_text(
                            lucide_icon(
                                egui::include_image!("../assets/lucide/scissors.svg"),
                                14.0,
                                Color32::WHITE,
                            ),
                            "Split at playhead",
                        )
                        .image_tint_follows_text_color(true),
                    )
                    .clicked()
                {
                    if can_split_audio {
                        self.split_selected_audio_clip();
                    } else {
                        self.split_selected_clip();
                    }
                }
                if ui
                    .add_enabled(
                        self.selected_clip.is_some() || self.selected_audio_clip.is_some(),
                        egui::Button::image_and_text(
                            lucide_icon(
                                egui::include_image!("../assets/lucide/trash.svg"),
                                14.0,
                                Color32::WHITE,
                            ),
                            "Delete selected",
                        )
                        .image_tint_follows_text_color(true),
                    )
                    .clicked()
                {
                    self.delete_selected_clip();
                }
            });

            let (seek_rect, seek_response) =
                ui.allocate_exact_size(Vec2::new(track_width, 16.0), egui::Sense::click_and_drag());
            if seek_response.clicked() || seek_response.dragged() || seek_response.drag_stopped() {
                if let Some(pointer) = ui.ctx().input(|input| input.pointer.interact_pos()) {
                    let ratio = ((pointer.x - seek_rect.left()) / seek_rect.width().max(1.0))
                        .clamp(0.0, 1.0) as f64;
                    self.seek_timeline_position(ratio * total);
                }
            }
            let playhead_x = seek_rect.left()
                + seek_rect.width() * (self.current_time / total).clamp(0.0, 1.0) as f32;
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
            let can_split = self.selected_clip.is_some() || self.selected_audio_clip.is_some();
            if !can_split {
                ui.label("Use Split to trim clips at the playhead; drag a clip body to reposition it.");
            }
        });
    }

    pub(crate) fn show_editor(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                icon_label_with_tint(
                    ui,
                    egui::include_image!("../assets/lucide/video.svg"),
                    RichText::new("PREVIEW")
                        .size(10.0)
                        .strong()
                        .color(Color32::from_rgb(199, 243, 107)),
                    13.0,
                    Color32::from_rgb(199, 243, 107),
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
                                    ui.add(lucide_icon(
                                        egui::include_image!("../assets/lucide/film.svg"),
                                        32.0,
                                        Color32::from_rgb(170, 207, 97),
                                    ));
                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new(
                                            if self.video.is_some()
                                                && !self.clips.iter().any(|clip| {
                                                    self.current_time >= clip.position
                                                        && self.current_time
                                                            < clip.position
                                                                + (clip.end - clip.start)
                                                                    / self.speed
                                                })
                                            {
                                                "No video at the playhead"
                                            } else if self.video.is_some() {
                                                "Preparing preview…"
                                            } else {
                                                "Drop a video here to get started"
                                            },
                                        )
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
                let grip_rect =
                    egui::Rect::from_center_size(resize_rect.center(), Vec2::splat(12.0));
                ui.put(
                    grip_rect,
                    lucide_icon(
                        egui::include_image!("../assets/lucide/grip-vertical.svg"),
                        12.0,
                        Color32::from_gray(170),
                    ),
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
                    .add(
                        egui::Button::image_and_text(
                            lucide_icon(
                                if self.playing {
                                    egui::include_image!("../assets/lucide/pause.svg")
                                } else {
                                    egui::include_image!("../assets/lucide/play.svg")
                                },
                                14.0,
                                Color32::WHITE,
                            ),
                            if self.playing { "Pause" } else { "Play" },
                        )
                        .image_tint_follows_text_color(true),
                    )
                    .clicked()
                {
                    if !self.playing {
                        let timeline_end =
                            timeline_duration(&self.clips, &self.audio_clips, self.speed);
                        if self.current_time >= timeline_end {
                            self.current_time = 0.0;
                        }
                        if let Some(index) =
                            self.selected_clip.filter(|index| *index < self.clips.len())
                        {
                            self.active_clip = index;
                            let clip = self.clips[index];
                            let clip_end = clip.position + (clip.end - clip.start) / self.speed;
                            if self.current_time < clip.position || self.current_time >= clip_end {
                                self.current_time = clip.position;
                                self.last_preview_time = None;
                            }
                        }
                    }
                    self.playing =
                        !self.playing && (!self.clips.is_empty() || !self.audio_clips.is_empty());
                    self.last_tick = Instant::now();
                    self.last_preview_time = None;
                    if self.playing {
                        self.start_preview_decoder();
                        self.start_audio_preview();
                    } else {
                        self.stop_preview_decoder();
                        self.stop_audio_preview();
                    }
                }
                ui.label(format!(
                    "{} / {}",
                    format_time(self.current_time),
                    format_time(timeline_duration(
                        &self.clips,
                        &self.audio_clips,
                        self.speed
                    ))
                ));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    icon_label(
                        ui,
                        egui::include_image!("../assets/lucide/gauge.svg"),
                        format!("{}×", self.speed),
                        14.0,
                    );
                });
            });
            let mut mute_changed = false;
            ui.horizontal(|ui| {
                mute_changed |= ui
                    .checkbox(&mut self.mute_video_audio, "Mute video audio")
                    .changed();
                mute_changed |= ui
                    .checkbox(&mut self.mute_added_audio, "Mute added audio")
                    .changed();
            });
            if mute_changed && self.playing {
                self.start_audio_preview();
            }
            if let Some(error) = &self.audio_preview_error {
                ui.label(
                    RichText::new(error)
                        .size(9.0)
                        .color(Color32::from_rgb(238, 143, 143)),
                );
            }
        });

        self.show_timeline(ui);

        ui.add_space(10.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                icon_label(
                    ui,
                    egui::include_image!("../assets/lucide/gauge.svg"),
                    RichText::new("Playback speed").size(12.0).strong(),
                    14.0,
                );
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
                            self.start_audio_preview();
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

    pub(crate) fn show_export(&mut self, ui: &mut egui::Ui) {
        let selected_codec = CODECS[self.codec].2;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            icon_label(
                ui,
                egui::include_image!("../assets/lucide/sparkles.svg"),
                RichText::new("Export settings").size(14.0).strong(),
                16.0,
            );
            ui.label(
                RichText::new("Export your timeline as MP4 video or MP3 audio")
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
            for (index, (title, subtitle, _, _)) in QUALITY.iter().enumerate() {
                let (crf, preset) = quality_settings(selected_codec, index);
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
                RichText::new("CODEC")
                    .size(9.0)
                    .strong()
                    .color(Color32::GRAY),
            );
            ui.add_space(5.0);
            ui.horizontal_wrapped(|ui| {
                for (index, (title, _subtitle, codec)) in CODECS.iter().enumerate() {
                    let available = self.available_codecs.contains(codec);
                    if ui
                        .add_enabled(
                            available,
                            egui::RadioButton::new(
                                self.codec == index,
                                RichText::new(*title).size(10.0),
                            ),
                        )
                        .clicked()
                    {
                        self.codec = index;
                        if !self.available_encoders[self.codec].contains(&ENCODERS[self.encoder].2)
                        {
                            self.encoder = 0;
                        }
                    }
                    if index < CODECS.len() - 1 {
                        ui.add_space(6.0);
                    }
                }
            });
            ui.label(
                RichText::new(CODECS[self.codec].1)
                    .size(9.0)
                    .color(Color32::GRAY),
            );
            ui.label(
                RichText::new(
                    "H.265 and AV1 need a matching FFmpeg software encoder or supported NVENC hardware.",
                )
                    .size(9.0)
                    .color(Color32::GRAY),
            );

            ui.add_space(10.0);
            ui.label(
                RichText::new(format!("{} ENCODER", CODECS[self.codec].0.to_uppercase()))
                    .size(9.0)
                    .strong()
                    .color(Color32::GRAY),
            );
            ui.add_space(5.0);
            ui.horizontal_wrapped(|ui| {
                for (index, (title, _subtitle, encoder)) in ENCODERS.iter().enumerate() {
                    let available = matches!(encoder, VideoEncoder::Auto)
                        || self.available_encoders[self.codec].contains(encoder);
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
                RichText::new(&self.encoder_status[self.codec])
                    .size(9.0)
                    .color(Color32::GRAY),
            );

            ui.add_space(12.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                icon_label_with_tint(
                    ui,
                    egui::include_image!("../assets/lucide/film.svg"),
                    RichText::new("ESTIMATED OUTPUT")
                        .size(9.0)
                        .strong()
                        .color(Color32::GRAY),
                    12.0,
                    Color32::GRAY,
                );
                ui.add_space(7.0);
                if let Some(video) = &self.video {
                    let timeline_duration =
                        timeline_duration(&self.clips, &self.audio_clips, self.speed);
                    let estimate = estimated_size(
                        video,
                        timeline_duration,
                        quality_settings(selected_codec, self.quality).0,
                        selected_codec,
                    );
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Original").size(9.0).color(Color32::GRAY));
                            ui.label(format_size(video.size));
                        });
                        ui.add_space(12.0);
                        ui.add(lucide_icon(
                            egui::include_image!("../assets/lucide/arrow-right.svg"),
                            14.0,
                            Color32::WHITE,
                        ));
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
                            "{} video clip{} and {} audio clip{} · estimate only.",
                            self.clips.len(),
                            if self.clips.len() == 1 { "" } else { "s" },
                            self.audio_clips.len(),
                            if self.audio_clips.len() == 1 { "" } else { "s" }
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
                    .text(format!("{:.0}%  Exporting…", progress * 100.0)),
                );
                if ui.button("Cancel export").clicked() {
                    if let Some(cancel) = &self.cancel_tx {
                        let _ = cancel.send(());
                    }
                }
            } else {
                let has_audio_source = !self.audio_clips.is_empty()
                    || self
                        .video
                        .as_ref()
                        .map(|video| video.has_audio && !self.clips.is_empty())
                        .unwrap_or(false);
                if ui
                    .add_enabled(
                        has_audio_source,
                        egui::Button::image_and_text(
                            lucide_icon(
                                egui::include_image!("../assets/lucide/download.svg"),
                                16.0,
                                Color32::WHITE,
                            ),
                            "Export audio · MP3",
                        )
                        .image_tint_follows_text_color(true),
                    )
                    .clicked()
                {
                    self.export_mp3();
                }
                if ui
                    .add_enabled(
                        self.video.is_some()
                            && (!self.clips.is_empty() || !self.audio_clips.is_empty()),
                        egui::Button::image_and_text(
                            lucide_icon(
                                egui::include_image!("../assets/lucide/download.svg"),
                                16.0,
                                Color32::WHITE,
                            ),
                            "Export video · MP4",
                        )
                        .image_tint_follows_text_color(true),
                    )
                    .clicked()
                {
                    self.export();
                }
            }
            if let Some(elapsed) = self
                .export_started_at
                .map(|started_at| started_at.elapsed())
                .or(self.export_elapsed)
            {
                ui.label(format!("Elapsed: {}", format_time(elapsed.as_secs_f64())));
            }
            ui.add_space(6.0);
            icon_label_with_tint(
                ui,
                egui::include_image!("../assets/lucide/lock-keyhole.svg"),
                RichText::new("Everything is processed locally.")
                    .size(9.0)
                    .color(Color32::GRAY),
                12.0,
                Color32::GRAY,
            );
        });
    }
}
