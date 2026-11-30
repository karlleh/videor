use eframe::egui;
use std::{path::PathBuf, sync::mpsc, thread, time::Instant};

use crate::export::{
    build_export_filter_graph, quality_settings, should_copy_full_video_range, ExportEvent,
    ExportSettings as ModuleExportSettings, CODECS, ENCODERS, QUALITY,
};
use crate::media::{parse_frame_rate, VideoInfo};
use crate::preview::{preview_dimensions, PreviewCommand};
pub(crate) use crate::state::VideorApp;
use crate::state::{format_size, reorder_clip, total_duration, Clip};

impl VideorApp {
    pub(crate) fn start_preview_decoder(&mut self) {
        if !self.playing || !self.preview_visible {
            return;
        }
        let Some(video) = self.video.as_ref() else {
            return;
        };
        let (width, height) = crate::preview::preview_dimensions(video);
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

    pub(crate) fn stop_preview_decoder(&mut self) {
        self.preview_generation = self.preview_generation.wrapping_add(1);
        if self.preview_command_tx.send(PreviewCommand::Stop).is_err() {
            self.preview_error = Some("The preview decoder is no longer available.".into());
        }
    }

    pub(crate) fn open_video(&mut self, path: PathBuf) {
        match crate::media::inspect_video(&path) {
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

    pub(crate) fn update_dropped_file(&mut self, ctx: &egui::Context) {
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

    pub(crate) fn choose_video(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Video files", &["mp4", "mov", "mkv", "webm", "avi", "m4v"])
            .pick_file()
        {
            self.open_video(path);
        }
    }

    pub(crate) fn export(&mut self) {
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

        let codec = CODECS[self.codec].2;
        let (crf, preset) = quality_settings(codec, self.quality);
        let settings = ModuleExportSettings {
            video,
            output,
            clips: self.clips.clone(),
            speed: self.speed,
            crf,
            preset,
            encoder: ENCODERS[self.encoder].2,
            codec,
        };
        let (event_tx, event_rx) = mpsc::channel();
        let (cancel_tx, cancel_rx) = mpsc::channel();
        thread::spawn(move || crate::export::run_export(settings, event_tx, cancel_rx));
        self.export_rx = Some(event_rx);
        self.cancel_tx = Some(cancel_tx);
        self.export_progress = Some(0.0);
        self.export_started_at = Some(Instant::now());
        self.export_elapsed = None;
        self.message = None;
    }

    pub(crate) fn update_export(&mut self) {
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

    pub(crate) fn update_playback(&mut self) {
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

    pub(crate) fn split_selected_clip(&mut self) {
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

    pub(crate) fn delete_selected_clip(&mut self) {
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

    pub(crate) fn seek_timeline_position(&mut self, mut position: f64) {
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

    pub(crate) fn update_preview(&mut self, ctx: &egui::Context) {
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

        match crate::preview::extract_preview(&video.path, self.current_time) {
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

#[cfg(test)]
mod tests;
