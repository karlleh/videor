use eframe::egui;
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    thread,
    time::Instant,
};

use crate::audio_preview::{AudioPreviewRequest, AudioSegment};
use crate::export::{
    quality_settings, ExportEvent, ExportSettings as ModuleExportSettings, Mp3ExportSettings,
    CODECS, ENCODERS,
};
use crate::preview::PreviewCommand;
pub(crate) use crate::state::VideorApp;
use crate::state::{
    format_size, timeline_duration, AudioClip, Clip, TimelineEditSnapshot, TimelineTrimEdge,
    MAX_UNDO_STEPS,
};

impl VideorApp {
    pub(crate) fn toggle_playback(&mut self) {
        if !self.playing {
            let timeline_end = timeline_duration(&self.clips, &self.audio_clips, self.speed);
            if self.current_time >= timeline_end {
                self.current_time = 0.0;
            }
            if let Some(index) = self.selected_clip.filter(|index| *index < self.clips.len()) {
                self.active_clip = index;
                let clip = self.clips[index];
                let clip_end = clip.position + (clip.end - clip.start) / self.speed;
                if self.current_time < clip.position || self.current_time >= clip_end {
                    self.current_time = clip.position;
                    self.last_preview_time = None;
                }
            }
        }
        self.playing = !self.playing && (!self.clips.is_empty() || !self.audio_clips.is_empty());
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

    pub(crate) fn step_one_frame(&mut self, forward: bool) {
        let frame_rate = self
            .clips
            .iter()
            .rposition(|clip| {
                let end = clip.position + (clip.end - clip.start) / self.speed;
                self.current_time >= clip.position && self.current_time < end
            })
            .and_then(|index| self.video_source(self.clips[index].source))
            .map(|video| video.frame_rate)
            .unwrap_or(30.0);
        let frame_rate = frame_rate.max(f64::EPSILON);
        let delta = 1.0 / (frame_rate * self.speed.max(f64::EPSILON));
        let position = if forward {
            self.current_time + delta
        } else {
            self.current_time - delta
        };

        self.playing = false;
        self.stop_preview_decoder();
        self.stop_audio_preview();
        self.last_preview_time = None;
        self.seek_timeline_position(position);
    }

    pub(crate) fn trim_video_clip(
        &mut self,
        index: usize,
        edge: TimelineTrimEdge,
        source_delta: f64,
    ) {
        let Some(video_duration) = self
            .clips
            .get(index)
            .and_then(|clip| self.video_source(clip.source))
            .map(|video| video.duration)
        else {
            return;
        };
        let Some(clip) = self.clips.get_mut(index) else {
            return;
        };
        const MIN_CLIP_DURATION: f64 = 0.1;
        match edge {
            TimelineTrimEdge::Start => {
                let min_start = (clip.start - clip.position * self.speed).max(0.0);
                let max_start = clip.end - MIN_CLIP_DURATION;
                if max_start < min_start {
                    return;
                }
                let start = (clip.start + source_delta).clamp(min_start, max_start);
                clip.position = (clip.position + (start - clip.start) / self.speed).max(0.0);
                clip.start = start;
            }
            TimelineTrimEdge::End => {
                let min_end = clip.start + MIN_CLIP_DURATION;
                if video_duration < min_end {
                    return;
                }
                clip.end = (clip.end + source_delta).clamp(min_end, video_duration);
            }
        }
        self.last_preview_time = None;
    }

    pub(crate) fn trim_audio_clip(
        &mut self,
        index: usize,
        edge: TimelineTrimEdge,
        source_delta: f64,
    ) {
        let Some(clip) = self.audio_clips.get_mut(index) else {
            return;
        };
        const MIN_CLIP_DURATION: f64 = 0.1;
        match edge {
            TimelineTrimEdge::Start => {
                let min_start = (clip.start - clip.position * self.speed).max(0.0);
                let max_start = clip.end - MIN_CLIP_DURATION;
                if max_start < min_start {
                    return;
                }
                let start = (clip.start + source_delta).clamp(min_start, max_start);
                clip.position = (clip.position + (start - clip.start) / self.speed).max(0.0);
                clip.start = start;
            }
            TimelineTrimEdge::End => {
                let min_end = clip.start + MIN_CLIP_DURATION;
                if clip.media.duration < min_end {
                    return;
                }
                clip.end = (clip.end + source_delta).clamp(min_end, clip.media.duration);
            }
        }
        self.last_preview_time = None;
    }

    pub(crate) fn start_preview_decoder(&mut self) {
        if !self.playing || !self.preview_visible {
            return;
        }
        let Some(clip) = self.clips.iter().rev().copied().find(|clip| {
            let end = clip.position + (clip.end - clip.start) / self.speed;
            self.current_time >= clip.position && self.current_time < end
        }) else {
            self.preview = None;
            self.stop_preview_decoder();
            return;
        };
        let Some(video) = self.video_source(clip.source).cloned() else {
            self.preview = None;
            self.stop_preview_decoder();
            return;
        };
        let (width, height) = crate::preview::preview_dimensions(&video);
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.preview_error = None;
        if self
            .preview_command_tx
            .send(PreviewCommand::Start {
                generation: self.preview_generation,
                path: video.path.clone(),
                time: clip.start + (self.current_time - clip.position) * self.speed,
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

    pub(crate) fn start_audio_preview(&mut self) {
        let duration = timeline_duration(&self.clips, &self.audio_clips, self.speed);
        let remaining_duration = duration - self.current_time;
        if remaining_duration <= 0.0 {
            self.stop_audio_preview();
            return;
        }

        let segments = preview_audio_segments(
            self.video.as_ref(),
            &self.additional_videos,
            &self.clips,
            &self.audio_clips,
            self.mute_video_audio,
            self.mute_added_audio,
            self.current_time,
            self.speed,
        );
        if segments.is_empty() {
            self.stop_audio_preview();
            self.audio_preview_error = None;
            return;
        }

        let request = AudioPreviewRequest {
            segments,
            speed: self.speed,
            duration: remaining_duration,
        };
        match self.audio_preview.start(request) {
            Ok(_) => self.audio_preview_error = None,
            Err(error) => self.audio_preview_error = Some(error),
        }
    }

    pub(crate) fn stop_audio_preview(&mut self) {
        if let Err(error) = self.audio_preview.stop() {
            self.audio_preview_error = Some(error);
        }
    }

    pub(crate) fn update_audio_preview(&mut self) {
        while let Ok(error) = self.audio_preview.try_recv_error() {
            if error.generation == self.audio_preview.current_generation() {
                self.audio_preview_error = Some(error.message);
            }
        }
    }

    pub(crate) fn open_video(&mut self, path: PathBuf) {
        match crate::media::inspect_video(&path) {
            Ok(video) => {
                self.stop_preview_decoder();
                self.stop_audio_preview();
                self.playing = false;
                let (source, position) = if self.video.is_none() {
                    self.undo_stack.clear();
                    self.video = Some(video.clone());
                    (0, 0.0)
                } else {
                    self.record_timeline_edit();
                    let position = timeline_duration(&self.clips, &self.audio_clips, self.speed);
                    self.additional_videos.push(video.clone());
                    (self.additional_videos.len(), position)
                };
                self.clips.push(Clip {
                    source,
                    start: 0.0,
                    end: video.duration,
                    position,
                });
                self.selected_clip = Some(self.clips.len() - 1);
                self.selected_audio_clip = None;
                self.active_clip = self.clips.len() - 1;
                self.current_time = position;
                self.last_preview_time = None;
                self.preview = None;
                self.preview_error = None;
                self.audio_preview_error = None;
                self.message = None;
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

    pub(crate) fn choose_audio(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(
                "Audio files",
                &["mp3", "wav", "aac", "m4a", "flac", "ogg", "opus"],
            )
            .pick_file()
        {
            match crate::media::inspect_audio(&path) {
                Ok(media) => {
                    let position = self.current_time.max(0.0);
                    self.audio_clips.push(AudioClip {
                        end: media.duration,
                        media,
                        start: 0.0,
                        position,
                    });
                    self.selected_audio_clip = Some(self.audio_clips.len() - 1);
                    self.selected_clip = None;
                    self.message = None;
                    if self.playing {
                        self.start_audio_preview();
                    }
                }
                Err(error) => self.message = Some((error, true)),
            }
        }
    }

    pub(crate) fn export(&mut self) {
        let Some(video) = self.video.clone() else {
            return;
        };
        if self.clips.iter().any(|clip| {
            let Some(source) = self.video_source(clip.source) else {
                return true;
            };
            !clip.start.is_finite()
                || !clip.end.is_finite()
                || clip.start < 0.0
                || clip.end > source.duration
                || clip.end <= clip.start
                || clip.position < 0.0
                || !clip.position.is_finite()
        }) || self.audio_clips.iter().any(|clip| {
            !clip.start.is_finite()
                || !clip.end.is_finite()
                || clip.start < 0.0
                || clip.end > clip.media.duration
                || clip.end <= clip.start
                || clip.position < 0.0
                || !clip.position.is_finite()
        }) || (self.clips.is_empty() && self.audio_clips.is_empty())
        {
            self.message = Some((
                "Add a valid video or audio clip to the timeline before exporting.".into(),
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
        if let Ok(output_path) = output.canonicalize() {
            let input_paths = self
                .video_sources()
                .map(|source| source.path.clone())
                .chain(self.audio_clips.iter().map(|clip| clip.media.path.clone()))
                .collect::<Vec<_>>();
            for input_path in input_paths {
                if input_path.canonicalize().ok().as_ref() == Some(&output_path) {
                    self.message = Some((
                        "Choose a different output path so the source media is preserved.".into(),
                        true,
                    ));
                    return;
                }
            }
        }

        let codec = CODECS[self.codec].2;
        let (crf, preset) = quality_settings(codec, self.quality);
        let settings = ModuleExportSettings {
            video,
            additional_videos: self.additional_videos.clone(),
            output,
            clips: self.clips.clone(),
            audio_clips: self.audio_clips.clone(),
            mute_video_audio: self.mute_video_audio,
            mute_added_audio: self.mute_added_audio,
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

    pub(crate) fn export_mp3(&mut self) {
        let video = self.video.clone();
        let invalid_video_clips = self.clips.iter().any(|clip| {
            let Some(source) = self.video_source(clip.source) else {
                return true;
            };
            !clip.start.is_finite()
                || !clip.end.is_finite()
                || clip.start < 0.0
                || clip.end > source.duration
                || clip.end <= clip.start
                || clip.position < 0.0
                || !clip.position.is_finite()
        });
        let invalid_audio_clips = self.audio_clips.iter().any(|clip| {
            !clip.start.is_finite()
                || !clip.end.is_finite()
                || clip.start < 0.0
                || clip.end > clip.media.duration
                || clip.end <= clip.start
                || clip.position < 0.0
                || !clip.position.is_finite()
        });
        if invalid_video_clips || invalid_audio_clips {
            self.message = Some((
                "The timeline contains an invalid audio or video clip.".into(),
                true,
            ));
            return;
        }
        let has_video_audio = !self.mute_video_audio
            && self.clips.iter().any(|clip| {
                self.video_source(clip.source)
                    .map(|source| source.has_audio)
                    .unwrap_or(false)
            });
        let has_added_audio = !self.mute_added_audio && !self.audio_clips.is_empty();
        if !has_video_audio && !has_added_audio {
            self.message = Some((
                "There is no unmuted audio to export. Unmute an audio source or add an audio clip."
                    .into(),
                true,
            ));
            return;
        }
        let Some(output) = rfd::FileDialog::new()
            .set_file_name(format!(
                "{}-audio.mp3",
                video
                    .as_ref()
                    .map(|source| source
                        .path
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy())
                    .or_else(|| {
                        self.audio_clips.first().map(|clip| {
                            clip.media
                                .path
                                .file_stem()
                                .unwrap_or_default()
                                .to_string_lossy()
                        })
                    })
                    .unwrap_or_else(|| "videor".into())
            ))
            .add_filter("MP3 audio", &["mp3"])
            .save_file()
        else {
            return;
        };
        let output = output.with_extension("mp3");
        if let Ok(output_path) = output.canonicalize() {
            let input_paths = self
                .video_sources()
                .map(|source| source.path.clone())
                .chain(self.audio_clips.iter().map(|clip| clip.media.path.clone()))
                .collect::<Vec<_>>();
            for input_path in input_paths {
                if input_path.canonicalize().ok().as_ref() == Some(&output_path) {
                    self.message = Some((
                        "Choose a different output path so the source media is preserved.".into(),
                        true,
                    ));
                    return;
                }
            }
        }
        let settings = Mp3ExportSettings {
            video,
            additional_videos: self.additional_videos.clone(),
            output,
            clips: self.clips.clone(),
            audio_clips: self.audio_clips.clone(),
            mute_video_audio: self.mute_video_audio,
            mute_added_audio: self.mute_added_audio,
            speed: self.speed,
        };
        let (event_tx, event_rx) = mpsc::channel();
        let (cancel_tx, cancel_rx) = mpsc::channel();
        thread::spawn(move || crate::export::run_mp3_export(settings, event_tx, cancel_rx));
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
                        let saved_message =
                            format!("Saved {} · {}", path.display(), format_size(size));
                        self.message = Some(if self.auto_open_export_location {
                            match open_export_location(&path) {
                                Ok(()) => (saved_message, false),
                                Err(error) => (
                                    format!(
                                        "{saved_message} · Could not open the file location: {error}"
                                    ),
                                    true,
                                ),
                            }
                        } else {
                            (saved_message, false)
                        });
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
        let duration = timeline_duration(&self.clips, &self.audio_clips, self.speed);
        if duration <= 0.0 {
            self.playing = false;
            self.stop_preview_decoder();
            self.stop_audio_preview();
            self.last_preview_time = None;
            return;
        }
        let previous_clip = self.active_clip;
        self.current_time += elapsed;
        if self.current_time >= duration {
            self.current_time = duration;
            self.playing = false;
        }
        self.active_clip = self
            .clips
            .iter()
            .rposition(|clip| {
                let end = clip.position + (clip.end - clip.start) / self.speed;
                self.current_time >= clip.position && self.current_time < end
            })
            .unwrap_or(usize::MAX);

        if self.playing && self.active_clip != previous_clip {
            if self.active_clip == usize::MAX {
                self.stop_preview_decoder();
                self.preview = None;
            } else {
                self.start_preview_decoder();
            }
        } else if !self.playing {
            self.stop_preview_decoder();
            self.stop_audio_preview();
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
        let clip_timeline_end = clip.position + (clip.end - clip.start) / self.speed;
        if self.current_time <= clip.position + 0.1 || self.current_time >= clip_timeline_end - 0.1
        {
            return;
        }
        self.record_timeline_edit();
        let split_source_time = clip.start + (self.current_time - clip.position) * self.speed;
        self.clips[index].end = split_source_time;
        self.clips.insert(
            index + 1,
            Clip {
                source: clip.source,
                start: split_source_time,
                end: clip.end,
                position: self.current_time,
            },
        );
        self.selected_clip = Some(index + 1);
        self.active_clip = index + 1;
        self.last_preview_time = None;
    }

    pub(crate) fn split_selected_audio_clip(&mut self) {
        let Some(index) = self.selected_audio_clip else {
            return;
        };
        let Some(clip) = self.audio_clips.get(index).cloned() else {
            return;
        };
        let timeline_end = clip.position + (clip.end - clip.start) / self.speed;
        if self.current_time <= clip.position + 0.1 || self.current_time >= timeline_end - 0.1 {
            return;
        }
        self.record_timeline_edit();
        let split_source_time = clip.start + (self.current_time - clip.position) * self.speed;
        self.audio_clips[index].end = split_source_time;
        self.audio_clips.insert(
            index + 1,
            AudioClip {
                media: clip.media,
                start: split_source_time,
                end: clip.end,
                position: self.current_time,
            },
        );
        self.selected_audio_clip = Some(index + 1);
    }

    pub(crate) fn delete_selected_clip(&mut self) {
        if let Some(index) = self.selected_audio_clip {
            if index < self.audio_clips.len() {
                self.record_timeline_edit();
                self.audio_clips.remove(index);
                self.selected_audio_clip = if self.audio_clips.is_empty() {
                    None
                } else {
                    Some(index.min(self.audio_clips.len() - 1))
                };
            }
            if self.playing {
                self.start_audio_preview();
            }
            return;
        }
        let Some(index) = self.selected_clip else {
            return;
        };
        if index >= self.clips.len() {
            return;
        }
        self.record_timeline_edit();
        self.clips.remove(index);
        let next = index.min(self.clips.len().saturating_sub(1));
        self.selected_clip = self.clips.get(next).map(|_| next);
        self.active_clip = next;
        if let Some(clip) = self.clips.get(next) {
            self.current_time = clip.position;
        }
        self.playing = false;
        self.stop_preview_decoder();
        self.stop_audio_preview();
        self.last_preview_time = None;
    }

    pub(crate) fn record_timeline_edit(&mut self) {
        self.undo_stack.push(TimelineEditSnapshot {
            clips: self.clips.clone(),
            audio_clips: self.audio_clips.clone(),
            selected_clip: self.selected_clip,
            selected_audio_clip: self.selected_audio_clip,
            active_clip: self.active_clip,
            current_time: self.current_time,
        });
        if self.undo_stack.len() > MAX_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
    }

    pub(crate) fn undo_timeline_edit(&mut self) {
        let Some(snapshot) = self.undo_stack.pop() else {
            return;
        };
        self.clips = snapshot.clips;
        self.audio_clips = snapshot.audio_clips;
        self.selected_clip = snapshot.selected_clip;
        self.selected_audio_clip = snapshot.selected_audio_clip;
        self.active_clip = snapshot.active_clip;
        self.current_time = snapshot.current_time;
        self.timeline_drag = None;
        self.playing = false;
        self.stop_preview_decoder();
        self.stop_audio_preview();
        self.last_preview_time = None;
    }

    pub(crate) fn seek_timeline_position(&mut self, mut position: f64) {
        let total = timeline_duration(&self.clips, &self.audio_clips, self.speed);
        if total <= 0.0 {
            return;
        }
        position = position.clamp(0.0, total);
        self.current_time = position;
        if let Some(index) = self.clips.iter().rposition(|clip| {
            let end = clip.position + (clip.end - clip.start) / self.speed;
            position >= clip.position && position < end
        }) {
            self.active_clip = index;
            self.selected_clip = Some(index);
            self.selected_audio_clip = None;
        } else {
            self.active_clip = usize::MAX;
        }
        self.last_preview_time = None;
        if self.playing {
            self.start_preview_decoder();
            self.start_audio_preview();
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

        let Some(clip) = self.clips.iter().rev().copied().find(|clip| {
            let end = clip.position + (clip.end - clip.start) / self.speed;
            self.current_time >= clip.position && self.current_time < end
        }) else {
            self.preview = None;
            self.last_preview_time = Some(self.current_time);
            return;
        };
        let Some(video) = self.video_source(clip.source).cloned() else {
            self.preview = None;
            self.preview_error = Some("The selected video source is unavailable.".into());
            return;
        };
        let source_time = clip.start + (self.current_time - clip.position) * self.speed;
        let needs_preview = self
            .last_preview_time
            .map(|last| (self.current_time - last).abs() >= 1.0 / video.frame_rate)
            .unwrap_or(true);
        if !needs_preview {
            return;
        }

        match crate::preview::extract_preview(&video.path, source_time) {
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

fn open_export_location(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        let mut selection = OsString::from("/select,");
        selection.push(path.as_os_str());
        Command::new("explorer.exe")
            .arg(selection)
            .spawn()
            .map(|_| ())
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map(|_| ())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let directory = path
            .parent()
            .filter(|directory| !directory.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        Command::new("xdg-open")
            .arg(directory)
            .spawn()
            .map(|_| ())
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
    {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "opening the file location is not supported on this platform",
        ))
    }
}

fn preview_audio_segments(
    video: Option<&crate::media::VideoInfo>,
    additional_videos: &[crate::media::VideoInfo],
    video_clips: &[Clip],
    audio_clips: &[AudioClip],
    mute_video_audio: bool,
    mute_added_audio: bool,
    current_time: f64,
    speed: f64,
) -> Vec<AudioSegment> {
    let mut segments = Vec::new();
    if !mute_video_audio {
        for clip in video_clips {
            let source = if clip.source == 0 {
                video
            } else {
                additional_videos.get(clip.source - 1)
            };
            if let Some(video) = source.filter(|video| video.has_audio) {
                if let Some(segment) = audio_segment(
                    video.path.clone(),
                    clip.start,
                    clip.end,
                    clip.position,
                    current_time,
                    speed,
                ) {
                    segments.push(segment);
                }
            }
        }
    }
    if !mute_added_audio {
        for clip in audio_clips {
            if let Some(segment) = audio_segment(
                clip.media.path.clone(),
                clip.start,
                clip.end,
                clip.position,
                current_time,
                speed,
            ) {
                segments.push(segment);
            }
        }
    }
    segments
}

fn audio_segment(
    path: PathBuf,
    source_start: f64,
    source_end: f64,
    position: f64,
    current_time: f64,
    speed: f64,
) -> Option<AudioSegment> {
    let timeline_end = position + (source_end - source_start) / speed;
    if current_time >= timeline_end {
        return None;
    }
    let elapsed = (current_time - position).max(0.0);
    let source_start = source_start + elapsed * speed;
    if source_start >= source_end {
        return None;
    }
    Some(AudioSegment {
        path,
        source_start,
        source_end,
        timeline_start: (position - current_time).max(0.0),
    })
}

#[cfg(test)]
mod tests;
