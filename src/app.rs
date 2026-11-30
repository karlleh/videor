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
