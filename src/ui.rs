use crate::export::{estimated_size, quality_settings, VideoEncoder, CODECS, ENCODERS, QUALITY};
use crate::preview::PreviewCommand;
use crate::state::{format_size, format_time, timeline_duration, SPEEDS};
use crate::state::{TimelineDrag, TimelineTrimEdge, VideorApp};
use eframe::egui;
use egui::{Color32, RichText, Vec2};
use std::time::Duration;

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

fn paint_timeline_ruler(ui: &egui::Ui, rect: egui::Rect, total: f64) {
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, Color32::from_gray(22));
    painter.line_segment(
        [
            egui::pos2(rect.left(), rect.bottom()),
            egui::pos2(rect.right(), rect.bottom()),
        ],
        egui::Stroke::new(1.0_f32, Color32::from_gray(66)),
    );

    let seconds_per_pixel = total / rect.width().max(1.0) as f64;
    let raw_interval = (seconds_per_pixel * 90.0).max(1.0);
    let magnitude = 10.0_f64.powf(raw_interval.log10().floor());
    let tick_interval = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|factor| factor * magnitude)
        .find(|interval| *interval >= raw_interval)
        .unwrap_or(magnitude * 10.0);

    let mut time = 0.0;
    while time <= total {
        let x = rect.left() + (time / total) as f32 * rect.width();
        painter.line_segment(
            [
                egui::pos2(x, rect.top() + 15.0),
                egui::pos2(x, rect.bottom()),
            ],
            egui::Stroke::new(1.0_f32, Color32::from_gray(78)),
        );
        let alignment = if time == 0.0 {
            egui::Align2::LEFT_CENTER
        } else if time + tick_interval > total {
            egui::Align2::RIGHT_CENTER
        } else {
            egui::Align2::CENTER_CENTER
        };
        painter.text(
            egui::pos2(x, rect.top() + 8.0),
            alignment,
            format_time(time),
            egui::FontId::proportional(11.0),
            Color32::from_gray(190),
        );
        time += tick_interval;
    }
}

pub(crate) fn update_app(app: &mut VideorApp, ctx: &egui::Context, _frame: &mut eframe::Frame) {
    egui_extras::install_image_loaders(ctx);
    ctx.style_mut(|style| {
        style.spacing.button_padding = Vec2::new(12.0, 8.0);
        style.spacing.interact_size = Vec2::new(44.0, 44.0);
        style.spacing.item_spacing = Vec2::new(10.0, 8.0);
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(14.0));
        style
            .text_styles
            .insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(17.0));
    });
    if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Z)) {
        app.undo_timeline_edit();
    }
    if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)) {
        app.step_one_frame(false);
    }
    if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)) {
        app.step_one_frame(true);
    }
    if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Space)) {
        app.toggle_playback();
    }
    if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
        app.delete_selected_clip();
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
                        .size(12.0)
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
                    .size(11.0)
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
                        .size(11.0)
                        .strong()
                        .color(egui::Color32::from_rgb(160, 192, 106)),
                );
                ui.heading(
                    egui::RichText::new("Edit your timeline")
                        .size(24.0)
                        .strong(),
                );
                ui.label(
                    egui::RichText::new("Arrange clips, preview your edit, and export locally.")
                        .size(13.0)
                        .color(egui::Color32::GRAY),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.horizontal(|ui| {
                    let has_video = app.video.is_some();
                    if ui
                        .add(
                            egui::Button::image_and_text(
                                lucide_icon(
                                    egui::include_image!("../assets/lucide/folder-open.svg"),
                                    16.0,
                                    Color32::WHITE,
                                ),
                                if app.video.is_some() {
                                    "Add video"
                                } else {
                                    "Open video"
                                },
                            )
                            .image_tint_follows_text_color(true),
                        )
                        .on_hover_text(if has_video {
                            "Append another video source at the end of the timeline."
                        } else {
                            "Open the first video source."
                        })
                        .clicked()
                    {
                        app.choose_video();
                    }
                    if ui
                        .button("Add audio")
                        .on_hover_text("Add an audio file at the current playhead position.")
                        .clicked()
                    {
                        app.choose_audio();
                    }
                });
            });
        });
        ui.add_space(12.0);

        let workspace_width = ui.available_width();
        let workspace_height = ui.available_height();
        if workspace_width < 1160.0 {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut app.show_export_view, false, "Edit");
                ui.selectable_value(&mut app.show_export_view, true, "Export");
            });
            egui::ScrollArea::vertical()
                .max_height((workspace_height - 52.0).max(200.0))
                .show(ui, |ui| {
                    if app.show_export_view {
                        app.show_export(ui);
                    } else {
                        app.show_editor(ui);
                    }
                });
        } else {
            let export_width = (workspace_width * 0.30).clamp(360.0, 440.0);
            let pane_gap = ui.spacing().item_spacing.x;
            let editor_width = (workspace_width - export_width - pane_gap).max(300.0);
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::Vec2::new(editor_width, workspace_height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(ui.available_height())
                            .show(ui, |ui| app.show_editor(ui));
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::Vec2::new(export_width, workspace_height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("export-settings")
                            .max_height(ui.available_height())
                            .show(ui, |ui| app.show_export(ui));
                    },
                );
            });
        }
    });

    if app.playing {
        let frame_rate = app
            .clips
            .get(app.active_clip)
            .and_then(|clip| app.video_source(clip.source))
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
        let video_names = self
            .video_sources()
            .map(|video| video.name.clone())
            .collect::<Vec<_>>();
        ui.add_space(10.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                icon_label(
                    ui,
                    egui::include_image!("../assets/lucide/film.svg"),
                    RichText::new("Timeline").size(15.0).strong(),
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
                        .size(11.0)
                        .color(Color32::GRAY),
                    );
                }
                if ui
                    .add_enabled(
                        !self.undo_stack.is_empty(),
                        egui::Button::new("Undo · Ctrl+Z"),
                    )
                    .clicked()
                {
                    self.undo_timeline_edit();
                }
                if ui
                    .button("−")
                    .on_hover_text("Zoom out on the timeline.")
                    .clicked()
                {
                    self.timeline_zoom = (self.timeline_zoom / 1.25).clamp(1.0, 4.0);
                }
                ui.label(format!("{:.0}%", self.timeline_zoom * 100.0));
                if ui
                    .button("+")
                    .on_hover_text("Zoom in on the timeline.")
                    .clicked()
                {
                    self.timeline_zoom = (self.timeline_zoom * 1.25).clamp(1.0, 4.0);
                }
                if ui
                    .button("Fit")
                    .on_hover_text("Fit the full timeline in view.")
                    .clicked()
                {
                    self.timeline_zoom = 1.0;
                }
            });

            if self.clips.is_empty() && self.audio_clips.is_empty() {
                ui.add_space(8.0);
                ui.label(
                    RichText::new("Add a video or audio clip to start building your timeline.")
                        .size(13.0)
                        .color(Color32::GRAY),
                );
                return;
            }

            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    "Drag clips to move · drag selected edges to trim · click to seek · arrows step 1 frame · Space plays/pauses · Delete removes selection",
                )
                    .size(12.0)
                    .color(Color32::GRAY),
            );
            ui.add_space(4.0);

            let track_label_width = 60.0;
            let total = timeline_duration(&self.clips, &self.audio_clips, self.speed).max(10.0);
            let track_width =
                (ui.available_width() - track_label_width - ui.spacing().item_spacing.x).max(1.0)
                    * self.timeline_zoom;
            let ((track_label_rect, _), (video_track, audio_track)) = ui
                .horizontal(|ui| {
                    let track_label = ui.allocate_exact_size(
                        Vec2::new(track_label_width, 0.0),
                        egui::Sense::hover(),
                    );
                    let tracks = egui::ScrollArea::horizontal()
                        .id_salt("timeline-zoom")
                        .max_height(140.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_min_width(track_width);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 3.0;
                    let pixels_per_second = track_width / total as f32;
                    let mut seek_request = None;
                    let mut selected_after_seek = None;
                    let mut video_moved = false;
                    let mut audio_moved = false;
                    let active_drag = self.timeline_drag;
                    let mut pending_timeline_drag = None;
                    let mut clear_timeline_drag = false;
                    let mut video_trim_delta = None;
                    let mut audio_trim_delta = None;
                    let (ruler_rect, ruler_response) = ui.allocate_exact_size(
                        Vec2::new(track_width, 28.0),
                        egui::Sense::click_and_drag(),
                    );
                    paint_timeline_ruler(ui, ruler_rect, total);
                    if ruler_response.clicked()
                        || ruler_response.dragged()
                        || ruler_response.drag_stopped()
                    {
                        if let Some(pointer) = ui.ctx().input(|input| input.pointer.interact_pos())
                        {
                            seek_request = Some(
                                ((pointer.x - ruler_rect.left()) / ruler_rect.width().max(1.0))
                                    .clamp(0.0, 1.0) as f64
                                    * total,
                            );
                        }
                    }

                    let (video_track, video_track_response) = ui.allocate_exact_size(
                        Vec2::new(track_width, 42.0),
                        egui::Sense::click(),
                    );
                    ui.painter()
                        .rect_filled(video_track, 3.0, Color32::from_gray(27));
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
                        if selected {
                            let handle_width = rect.width().min(8.0);
                            for x in [rect.left(), rect.right() - handle_width] {
                                ui.painter().rect_filled(
                                    egui::Rect::from_min_size(
                                        egui::pos2(x, rect.top() + 3.0),
                                        Vec2::new(handle_width, rect.height() - 6.0),
                                    ),
                                    2.0,
                                    Color32::from_rgb(199, 243, 107),
                                );
                            }
                            if let Some(pointer) = ui.ctx().input(|input| input.pointer.hover_pos())
                            {
                                if pointer.y >= rect.top()
                                    && pointer.y <= rect.bottom()
                                    && (pointer.x <= rect.left() + handle_width
                                        || pointer.x >= rect.right() - handle_width)
                                {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                                }
                            }
                        }
                        if rect.width() > 42.0 {
                            let source_name = video_names
                                .get(clip.source)
                                .map(String::as_str)
                                .unwrap_or("Missing video");
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                format!("{source_name} · {}", format_time(clip_duration)),
                                egui::FontId::proportional(11.0),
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
                        if response.drag_started() && self.selected_clip == Some(index) {
                            if let Some(pointer) = response.interact_pointer_pos() {
                                let handle_width = rect.width().min(8.0);
                                let edge = if pointer.x <= rect.left() + handle_width {
                                    Some(TimelineTrimEdge::Start)
                                } else if pointer.x >= rect.right() - handle_width {
                                    Some(TimelineTrimEdge::End)
                                } else {
                                    None
                                };
                                if let Some(edge) = edge {
                                    pending_timeline_drag = Some(TimelineDrag {
                                        audio: false,
                                        index,
                                        edge,
                                    });
                                }
                            }
                        }
                        if response.dragged() {
                            let starts_trim = pending_timeline_drag
                                .map(|drag: TimelineDrag| !drag.audio && drag.index == index)
                                .unwrap_or(false);
                            if let Some(drag) =
                                active_drag.filter(|drag| !drag.audio && drag.index == index)
                            {
                                self.selected_clip = Some(index);
                                self.selected_audio_clip = None;
                                video_moved = true;
                                video_trim_delta = Some((
                                    index,
                                    drag.edge,
                                    (response.drag_delta().x / pixels_per_second) as f64
                                        * self.speed,
                                ));
                            } else if !starts_trim {
                                self.selected_clip = Some(index);
                                self.selected_audio_clip = None;
                                video_moved = true;
                                clip.position = (clip.position
                                    + (response.drag_delta().x / pixels_per_second) as f64)
                                    .max(0.0);
                            }
                        }
                        if response.drag_stopped()
                            && active_drag
                                .map(|drag| !drag.audio && drag.index == index)
                                .unwrap_or(false)
                        {
                            clear_timeline_drag = true;
                        }
                    }
                    if let Some((index, edge, source_delta)) = video_trim_delta {
                        self.trim_video_clip(index, edge, source_delta);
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
                            seek_request =
                                Some(((pointer.x - video_track.left()) / pixels_per_second) as f64);
                        }
                    }

                    ui.add_space(3.0);
                    let (audio_track, audio_track_response) = ui.allocate_exact_size(
                        Vec2::new(track_width, 42.0),
                        egui::Sense::click(),
                    );
                    ui.painter()
                        .rect_filled(audio_track, 3.0, Color32::from_gray(27));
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
                        if selected {
                            let handle_width = rect.width().min(8.0);
                            for x in [rect.left(), rect.right() - handle_width] {
                                ui.painter().rect_filled(
                                    egui::Rect::from_min_size(
                                        egui::pos2(x, rect.top() + 3.0),
                                        Vec2::new(handle_width, rect.height() - 6.0),
                                    ),
                                    2.0,
                                    Color32::from_rgb(113, 205, 200),
                                );
                            }
                            if let Some(pointer) = ui.ctx().input(|input| input.pointer.hover_pos())
                            {
                                if pointer.y >= rect.top()
                                    && pointer.y <= rect.bottom()
                                    && (pointer.x <= rect.left() + handle_width
                                        || pointer.x >= rect.right() - handle_width)
                                {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                                }
                            }
                        }
                        if rect.width() > 42.0 {
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                format!("{} · {}", clip.media.name, format_time(clip_duration)),
                                egui::FontId::proportional(11.0),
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
                        if response.drag_started() && self.selected_audio_clip == Some(index) {
                            if let Some(pointer) = response.interact_pointer_pos() {
                                let handle_width = rect.width().min(8.0);
                                let edge = if pointer.x <= rect.left() + handle_width {
                                    Some(TimelineTrimEdge::Start)
                                } else if pointer.x >= rect.right() - handle_width {
                                    Some(TimelineTrimEdge::End)
                                } else {
                                    None
                                };
                                if let Some(edge) = edge {
                                    pending_timeline_drag = Some(TimelineDrag {
                                        audio: true,
                                        index,
                                        edge,
                                    });
                                }
                            }
                        }
                        if response.dragged() {
                            let starts_trim = pending_timeline_drag
                                .map(|drag: TimelineDrag| drag.audio && drag.index == index)
                                .unwrap_or(false);
                            if let Some(drag) =
                                active_drag.filter(|drag| drag.audio && drag.index == index)
                            {
                                self.selected_audio_clip = Some(index);
                                self.selected_clip = None;
                                audio_moved = true;
                                audio_trim_delta = Some((
                                    index,
                                    drag.edge,
                                    (response.drag_delta().x / pixels_per_second) as f64
                                        * self.speed,
                                ));
                            } else if !starts_trim {
                                self.selected_audio_clip = Some(index);
                                self.selected_clip = None;
                                audio_moved = true;
                                clip.position = (clip.position
                                    + (response.drag_delta().x / pixels_per_second) as f64)
                                    .max(0.0);
                            }
                        }
                        if response.drag_stopped()
                            && active_drag
                                .map(|drag| drag.audio && drag.index == index)
                                .unwrap_or(false)
                        {
                            clear_timeline_drag = true;
                        }
                    }
                    if let Some((index, edge, source_delta)) = audio_trim_delta {
                        self.trim_audio_clip(index, edge, source_delta);
                    }
                    if audio_moved && self.playing {
                        self.playing = false;
                        self.stop_preview_decoder();
                        self.stop_audio_preview();
                        self.last_preview_time = None;
                    }
                    if audio_track_response.clicked() {
                        if let Some(pointer) = audio_track_response.interact_pointer_pos() {
                            seek_request =
                                Some(((pointer.x - audio_track.left()) / pixels_per_second) as f64);
                        }
                    }
                    if let Some(drag) = pending_timeline_drag {
                        self.record_timeline_edit();
                        self.timeline_drag = Some(drag);
                        if drag.audio {
                            self.selected_audio_clip = Some(drag.index);
                            self.selected_clip = None;
                        } else {
                            self.selected_clip = Some(drag.index);
                            self.selected_audio_clip = None;
                        }
                    } else if clear_timeline_drag {
                        self.timeline_drag = None;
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

                    let playhead_x = video_track.left()
                        + video_track.width() * (self.current_time / total).clamp(0.0, 1.0) as f32;
                    ui.painter().line_segment(
                        [
                            egui::pos2(playhead_x, ruler_rect.top()),
                            egui::pos2(playhead_x, audio_track.bottom()),
                        ],
                        egui::Stroke::new(2.0_f32, Color32::from_rgb(199, 243, 107)),
                    );
                    ui.painter().circle_filled(
                        egui::pos2(playhead_x, ruler_rect.top() + 3.0),
                        4.0,
                        Color32::from_rgb(199, 243, 107),
                    );
                    (video_track, audio_track)
                    })
                    .inner
                })
                        .inner;
                    (track_label, tracks)
                })
                .inner;
            ui.painter().text(
                egui::pos2(track_label_rect.center().x, video_track.center().y),
                egui::Align2::CENTER_CENTER,
                "VIDEO",
                egui::FontId::proportional(11.0),
                Color32::from_gray(170),
            );
            ui.painter().text(
                egui::pos2(track_label_rect.center().x, audio_track.center().y),
                egui::Align2::CENTER_CENTER,
                "AUDIO",
                egui::FontId::proportional(11.0),
                Color32::from_gray(170),
            );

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
                    .on_disabled_hover_text("Move the playhead inside the selected clip to split.")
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
                    .on_disabled_hover_text("Select a clip first.")
                    .clicked()
                {
                    self.delete_selected_clip();
                }
            });

            ui.label(
                RichText::new(
                    "Select a clip, seek to a point inside it, then use Split at playhead.",
                )
                .size(11.0)
                .color(Color32::GRAY),
            );
        });
    }

    pub(crate) fn show_editor(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                icon_label_with_tint(
                    ui,
                    egui::include_image!("../assets/lucide/video.svg"),
                    RichText::new("PREVIEW")
                        .size(12.0)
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
                    let video = self
                        .selected_clip
                        .and_then(|index| self.clips.get(index))
                        .and_then(|clip| self.video_source(clip.source))
                        .or(self.video.as_ref());
                    if let Some(video) = video {
                        let metadata = format!(
                            "{} · {} · {} × {}",
                            video.name,
                            format_size(video.size),
                            video.width,
                            video.height
                        );
                        let label_width = ui.available_width().min(560.0).max(120.0);
                        ui.add_sized(
                            Vec2::new(label_width, 24.0),
                            egui::Label::new(
                                RichText::new(&metadata).size(12.0).color(Color32::GRAY),
                            )
                            .truncate(),
                        )
                        .on_hover_text(metadata);
                    }
                });
            });
            if self.preview_visible {
                ui.add_space(6.0);
                let max_preview_height =
                    (ui.ctx().screen_rect().height() * 0.68).clamp(280.0, 900.0);
                self.preview_height = self.preview_height.clamp(240.0, max_preview_height);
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
                                        .size(12.0)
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
                if !is_dragging_over_preview
                    && (!self.clips.is_empty() || !self.audio_clips.is_empty())
                {
                    let center = egui::pos2(preview_rect.center().x, preview_rect.bottom() - 42.0);
                    let button_rect = egui::Rect::from_center_size(center, Vec2::splat(56.0));
                    let response = ui
                        .interact(
                            button_rect,
                            ui.id().with("preview-play-toggle"),
                            egui::Sense::click(),
                        )
                        .on_hover_text(if self.playing {
                            "Pause playback"
                        } else {
                            "Play timeline"
                        });
                    if response.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if response.clicked() {
                        self.toggle_playback();
                    }
                    if !self.playing || response.hovered() {
                        ui.painter()
                            .circle_filled(center, 28.0, Color32::from_black_alpha(190));
                        ui.painter().circle_stroke(
                            center,
                            28.0,
                            egui::Stroke::new(
                                1.0_f32,
                                Color32::from_rgba_unmultiplied(255, 255, 255, 170),
                            ),
                        );
                        if self.playing {
                            for x_offset in [-6.0, 6.0] {
                                ui.painter().rect_filled(
                                    egui::Rect::from_center_size(
                                        center + Vec2::new(x_offset, 0.0),
                                        Vec2::new(5.0, 19.0),
                                    ),
                                    egui::CornerRadius::same(1),
                                    Color32::WHITE,
                                );
                            }
                        } else {
                            ui.painter().add(egui::Shape::convex_polygon(
                                vec![
                                    center + Vec2::new(-6.0, -11.0),
                                    center + Vec2::new(12.0, 0.0),
                                    center + Vec2::new(-6.0, 11.0),
                                ],
                                Color32::WHITE,
                                egui::Stroke::NONE,
                            ));
                        }
                    }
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
                    self.preview_height = (self.preview_height + resize_response.drag_delta().y)
                        .clamp(240.0, max_preview_height);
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
                        .size(12.0)
                        .color(Color32::GRAY),
                );
            }
            ui.horizontal(|ui| {
                if !self.preview_visible
                    && ui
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
                    self.toggle_playback();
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
                    let previous_speed = self.speed;
                    egui::ComboBox::from_id_salt("preview-playback-speed")
                        .selected_text(format!("{}×", self.speed))
                        .width(76.0)
                        .show_ui(ui, |ui| {
                            for speed in SPEEDS {
                                ui.selectable_value(&mut self.speed, speed, format!("{speed}×"));
                            }
                        });
                    ui.add_space(4.0);
                    ui.add(lucide_icon(
                        egui::include_image!("../assets/lucide/gauge.svg"),
                        14.0,
                        ui.visuals().text_color(),
                    ));
                    if (self.speed - previous_speed).abs() > f64::EPSILON {
                        self.last_preview_time = None;
                        if self.playing {
                            self.start_preview_decoder();
                            self.start_audio_preview();
                        }
                    }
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
                        .size(11.0)
                        .color(Color32::from_rgb(238, 143, 143)),
                );
            }
        });

        self.show_timeline(ui);
    }

    pub(crate) fn show_export(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            icon_label(
                ui,
                egui::include_image!("../assets/lucide/sparkles.svg"),
                RichText::new("Export").size(18.0).strong(),
                16.0,
            );
            ui.label(
                RichText::new("Choose quality, then export your timeline.")
                    .size(12.0)
                    .color(Color32::GRAY),
            );
            ui.separator();
            ui.label(
                RichText::new("Video quality").size(14.0).strong(),
            );
            ui.horizontal_wrapped(|ui| {
                for (index, (title, _, _, _)) in QUALITY.iter().enumerate() {
                    ui.selectable_value(
                        &mut self.quality,
                        index,
                        RichText::new(*title).size(12.0),
                    );
                }
            });
            ui.label(
                RichText::new(QUALITY[self.quality].1)
                    .size(12.0)
                    .color(Color32::GRAY),
            );

            egui::CollapsingHeader::new("Advanced encoding")
                .default_open(false)
                .show(ui, |ui| {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Video format").size(12.0).strong());
                    ui.horizontal_wrapped(|ui| {
                        for (index, (title, _subtitle, codec)) in CODECS.iter().enumerate() {
                            let available = self.available_codecs.contains(codec);
                            if ui
                                .add_enabled(
                                    available,
                                    egui::RadioButton::new(
                                        self.codec == index,
                                        RichText::new(*title).size(12.0),
                                    ),
                                )
                                .on_disabled_hover_text(
                                    "No tested encoder is available for this format.",
                                )
                                .clicked()
                            {
                                self.codec = index;
                                if !self.available_encoders[self.codec]
                                    .contains(&ENCODERS[self.encoder].2)
                                {
                                    self.encoder = 0;
                                }
                            }
                        }
                    });
                    ui.label(RichText::new(CODECS[self.codec].1).size(11.0).color(Color32::GRAY));
                    ui.add_space(8.0);
                    ui.label(RichText::new("Encoder").size(12.0).strong());
                    ui.horizontal_wrapped(|ui| {
                        for (index, (title, _subtitle, encoder)) in ENCODERS.iter().enumerate() {
                            let available = matches!(encoder, VideoEncoder::Auto)
                                || self.available_encoders[self.codec].contains(encoder);
                            if ui
                                .add_enabled(
                                    available,
                                    egui::RadioButton::new(
                                        self.encoder == index,
                                        RichText::new(*title).size(11.0),
                                    ),
                                )
                                .on_disabled_hover_text(
                                    "This encoder is not available for the selected format.",
                                )
                                .clicked()
                            {
                                self.encoder = index;
                            }
                        }
                    });
                    ui.label(
                        RichText::new(&self.encoder_status[self.codec])
                            .size(11.0)
                            .color(Color32::GRAY),
                    );
                    let (crf, preset) = quality_settings(CODECS[self.codec].2, self.quality);
                    ui.label(
                        RichText::new(format!("Encoding preset: {preset} · CRF {crf}"))
                            .size(11.0)
                            .color(Color32::from_rgb(173, 205, 124)),
                    );
                });

            if self.video.is_none() {
                ui.label(
                    RichText::new("Video quality settings apply to MP4 exports. MP3 uses timeline audio only.")
                        .size(11.0)
                        .color(Color32::GRAY),
                );
            }

            ui.add_space(10.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                icon_label_with_tint(
                    ui,
                    egui::include_image!("../assets/lucide/film.svg"),
                    RichText::new("ESTIMATED OUTPUT")
                        .size(11.0)
                        .strong()
                        .color(Color32::GRAY),
                    12.0,
                    Color32::GRAY,
                );
                ui.add_space(7.0);
                if self.video.is_some() {
                    let video_sources = self.video_sources().cloned().collect::<Vec<_>>();
                    let estimate = estimated_size(
                        &video_sources,
                        &self.clips,
                        quality_settings(CODECS[self.codec].2, self.quality).0,
                        CODECS[self.codec].2,
                    );
                    let original_size = video_sources.iter().map(|source| source.size).sum::<u64>();
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Original").size(11.0).color(Color32::GRAY));
                            ui.label(format_size(original_size));
                        });
                        ui.add_space(12.0);
                        ui.add(lucide_icon(
                            egui::include_image!("../assets/lucide/arrow-right.svg"),
                            14.0,
                            Color32::WHITE,
                        ));
                        ui.add_space(12.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Estimated new file").size(11.0).color(Color32::GRAY));
                            ui.label(
                                RichText::new(format!("~{}", format_size(estimate)))
                                    .size(15.0)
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
                        .size(11.0)
                        .color(Color32::GRAY),
                    );
                } else {
                    ui.label(
                        RichText::new("Open a video to estimate MP4 output size.")
                            .size(12.0)
                            .color(Color32::GRAY),
                    );
                }
            });
            ui.add_space(8.0);
            if let Some((message, is_error)) = &self.message {
                let color = if *is_error {
                    Color32::from_rgb(238, 143, 143)
                } else {
                    Color32::from_rgb(196, 232, 136)
                };
                ui.label(RichText::new(message).size(12.0).color(color));
                ui.add_space(4.0);
            }
            ui.add_enabled(
                self.export_progress.is_none(),
                egui::Checkbox::new(
                    &mut self.auto_open_export_location,
                    "Auto open exported file location",
                ),
            );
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
                    || self.clips.iter().any(|clip| {
                        self.video_source(clip.source)
                            .map(|video| video.has_audio)
                            .unwrap_or(false)
                    });
                if ui
                    .add_enabled(
                        self.video.is_some()
                            && (!self.clips.is_empty() || !self.audio_clips.is_empty())
                            && self.export_progress.is_none(),
                        egui::Button::image_and_text(
                            lucide_icon(
                                egui::include_image!("../assets/lucide/download.svg"),
                                16.0,
                                Color32::from_gray(20),
                            ),
                            RichText::new("Export video · MP4")
                                .size(13.0)
                                .strong()
                                .color(Color32::from_gray(20)),
                        )
                        .image_tint_follows_text_color(true)
                        .fill(Color32::from_rgb(199, 243, 107))
                        .min_size(Vec2::new(ui.available_width(), 46.0)),
                    )
                    .on_disabled_hover_text("Add a video clip or audio clip to export an MP4.")
                    .clicked()
                {
                    self.export();
                }
                if ui
                    .add_enabled(
                        has_audio_source && self.export_progress.is_none(),
                        egui::Button::image_and_text(
                            lucide_icon(
                                egui::include_image!("../assets/lucide/download.svg"),
                                16.0,
                                Color32::WHITE,
                            ),
                            RichText::new("Export audio · MP3").size(13.0),
                        )
                        .image_tint_follows_text_color(true)
                        .min_size(Vec2::new(ui.available_width(), 46.0)),
                    )
                    .on_disabled_hover_text("Add an audio clip or a video with audio first.")
                    .clicked()
                {
                    self.export_mp3();
                }
            }
            if let Some(elapsed) = self
                .export_started_at
                .map(|started_at| started_at.elapsed())
                .or(self.export_elapsed)
            {
                ui.label(
                    RichText::new(format!("Elapsed: {}", format_time(elapsed.as_secs_f64())))
                        .size(11.0)
                        .color(Color32::GRAY),
                );
            }
            ui.add_space(6.0);
            icon_label_with_tint(
                ui,
                egui::include_image!("../assets/lucide/lock-keyhole.svg"),
                RichText::new("Everything is processed locally.")
                    .size(11.0)
                    .color(Color32::GRAY),
                12.0,
                Color32::GRAY,
            );
        });
    }
}
