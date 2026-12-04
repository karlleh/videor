use crate::media::{command_without_console, ffmpeg_executable, VideoInfo};
use crate::state::{timeline_duration, AudioClip, Clip};
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Duration,
};

pub(crate) const QUALITY: [(&str, &str, u8, &str); 3] = [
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
pub(crate) enum VideoEncoder {
    Auto,
    Cpu,
    Nvidia,
    Amd,
    Intel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum VideoCodec {
    H264,
    H265,
    Av1,
}

pub(crate) const CODECS: [(&str, &str, VideoCodec); 3] = [
    ("H.264", "Most compatible", VideoCodec::H264),
    ("H.265", "Smaller files", VideoCodec::H265),
    ("AV1", "Most efficient · slower", VideoCodec::Av1),
];

pub(crate) const ENCODERS: [(&str, &str, VideoEncoder); 5] = [
    (
        "Automatic",
        "Hardware when available, otherwise CPU",
        VideoEncoder::Auto,
    ),
    ("CPU", "Software encoding", VideoEncoder::Cpu),
    ("NVIDIA NVENC", "GPU accelerated", VideoEncoder::Nvidia),
    ("AMD AMF", "GPU accelerated", VideoEncoder::Amd),
    ("Intel QSV", "GPU accelerated", VideoEncoder::Intel),
];

pub(crate) enum ExportEvent {
    Progress(f32),
    Finished(PathBuf, u64),
    Failed(String),
}

pub(crate) struct ExportSettings {
    pub(crate) video: VideoInfo,
    pub(crate) additional_videos: Vec<VideoInfo>,
    pub(crate) output: PathBuf,
    pub(crate) clips: Vec<Clip>,
    pub(crate) audio_clips: Vec<AudioClip>,
    pub(crate) mute_video_audio: bool,
    pub(crate) mute_added_audio: bool,
    pub(crate) speed: f64,
    pub(crate) crf: u8,
    pub(crate) preset: &'static str,
    pub(crate) encoder: VideoEncoder,
    pub(crate) codec: VideoCodec,
}

pub(crate) struct Mp3ExportSettings {
    pub(crate) video: Option<VideoInfo>,
    pub(crate) additional_videos: Vec<VideoInfo>,
    pub(crate) output: PathBuf,
    pub(crate) clips: Vec<Clip>,
    pub(crate) audio_clips: Vec<AudioClip>,
    pub(crate) mute_video_audio: bool,
    pub(crate) mute_added_audio: bool,
    pub(crate) speed: f64,
}

pub(crate) fn quality_settings(codec: VideoCodec, quality: usize) -> (u8, &'static str) {
    let preset = QUALITY[quality].3;
    let crf = match codec {
        VideoCodec::H264 => QUALITY[quality].2,
        VideoCodec::H265 => [24, 28, 32][quality],
        VideoCodec::Av1 => [28, 33, 38][quality],
    };
    (crf, preset)
}

fn available_av1_encoder() -> Option<&'static str> {
    ["libsvtav1", "libaom-av1"]
        .into_iter()
        .find(|name| probe_encoder(name))
}

pub(crate) fn available_video_encoders(codec: VideoCodec) -> Vec<VideoEncoder> {
    let mut available = Vec::new();
    let encoders = match codec {
        VideoCodec::H264 => &[
            ("libx264", VideoEncoder::Cpu),
            ("h264_nvenc", VideoEncoder::Nvidia),
            ("h264_amf", VideoEncoder::Amd),
            ("h264_qsv", VideoEncoder::Intel),
        ][..],
        VideoCodec::H265 => &[
            ("libx265", VideoEncoder::Cpu),
            ("hevc_nvenc", VideoEncoder::Nvidia),
        ][..],
        VideoCodec::Av1 => &[
            ("libsvtav1", VideoEncoder::Cpu),
            ("av1_nvenc", VideoEncoder::Nvidia),
        ][..],
    };
    for (name, encoder) in encoders {
        let is_av1_cpu = codec == VideoCodec::Av1 && *encoder == VideoEncoder::Cpu;
        let is_available = if is_av1_cpu {
            available_av1_encoder().is_some()
        } else {
            probe_encoder(name)
        };
        if is_available {
            available.push(*encoder);
        }
    }
    available
}

pub(crate) fn should_copy_full_video(settings: &ExportSettings) -> bool {
    settings.codec == VideoCodec::H264
        && settings.audio_clips.is_empty()
        && !(settings.mute_video_audio && settings.video.has_audio)
        && settings.clips.first().map(|clip| clip.source) == Some(0)
        && should_copy_full_video_range(&settings.clips, settings.speed, settings.video.duration)
}

pub(crate) fn should_copy_full_video_range(clips: &[Clip], speed: f64, duration: f64) -> bool {
    clips.len() == 1
        && clips[0].source == 0
        && (speed - 1.0).abs() < f64::EPSILON
        && clips[0].position.abs() < f64::EPSILON
        && (clips[0].start - 0.0).abs() < f64::EPSILON
        && (clips[0].end - duration).abs() < 0.001
}

pub(crate) fn build_timeline_filter_graph(
    clips: &[Clip],
    audio_clips: &[AudioClip],
    speed: f64,
    video_sources: &[VideoInfo],
    include_video_audio: bool,
    width: u32,
    height: u32,
    frame_rate: f64,
    duration: f64,
) -> String {
    let mut filters = vec![format!(
        "color=c=black:s={}x{}:r={frame_rate:.3}:d={duration:.6},format=yuv420p[base0]",
        width.max(2) + width.max(2) % 2,
        height.max(2) + height.max(2) % 2
    )];
    let mut video_label = "base0".to_string();
    for (index, clip) in clips.iter().enumerate() {
        let next = format!("base{}", index + 1);
        let clip_duration = (clip.end - clip.start) / speed;
        filters.push(format!(
            "[{index}:v:0]setpts=PTS-STARTPTS,setpts=PTS/{speed:.6}+{:.6}/TB,scale={}:{}:force_original_aspect_ratio=decrease,pad={}:{}:(ow-iw)/2:(oh-ih)/2,setsar=1,format=yuv420p[v{index}]",
            clip.position,
            width.max(2) + width.max(2) % 2,
            height.max(2) + height.max(2) % 2,
            width.max(2) + width.max(2) % 2,
            height.max(2) + height.max(2) % 2
        ));
        filters.push(format!(
            "[{video_label}][v{index}]overlay=0:0:eof_action=pass:enable='between(t,{:.6},{:.6})'[{next}]",
            clip.position,
            clip.position + clip_duration
        ));
        video_label = next;
    }
    filters.push(format!("[{video_label}]null[vout]"));

    if let Some(audio_graph) = build_timeline_audio_filter_graph(
        clips,
        audio_clips,
        speed,
        video_sources,
        include_video_audio,
        duration,
    ) {
        filters.extend(audio_graph.split(';').map(str::to_owned));
    }
    filters.join(";")
}

pub(crate) fn build_timeline_audio_filter_graph(
    clips: &[Clip],
    audio_clips: &[AudioClip],
    speed: f64,
    video_sources: &[VideoInfo],
    include_video_audio: bool,
    duration: f64,
) -> Option<String> {
    let mut filters = Vec::new();
    let mut audio_labels = Vec::new();
    for (index, clip) in clips.iter().enumerate() {
        if include_video_audio
            && video_sources
                .get(clip.source)
                .map(|video| video.has_audio)
                .unwrap_or(false)
        {
            let label = format!("va{index}");
            filters.push(format!(
                "[{index}:a:0]asetpts=PTS-STARTPTS,atempo={speed:.6},adelay={}:all=1[{label}]",
                (clip.position * 1000.0).round() as u64
            ));
            audio_labels.push(format!("[{label}]"));
        }
    }
    for (index, clip) in audio_clips.iter().enumerate() {
        let label = format!("a{index}");
        let input = clips.len() + index;
        filters.push(format!(
            "[{input}:a:0]atrim=start=0:duration={:.6},asetpts=PTS-STARTPTS,atempo={speed:.6},adelay={}:all=1[{label}]",
            clip.end - clip.start,
            (clip.position * 1000.0).round() as u64
        ));
        audio_labels.push(format!("[{label}]"));
    }
    if audio_labels.is_empty() {
        return None;
    }
    filters.push(format!(
        "{}amix=inputs={}:duration=longest:dropout_transition=0,apad,atrim=duration={duration:.6}[aout]",
        audio_labels.join(""),
        audio_labels.len()
    ));
    Some(filters.join(";"))
}

fn probe_encoder(name: &str) -> bool {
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
        VideoEncoder::Nvidia if probe_encoder("h264_nvenc") => VideoEncoder::Nvidia,
        VideoEncoder::Amd if probe_encoder("h264_amf") => VideoEncoder::Amd,
        VideoEncoder::Intel if probe_encoder("h264_qsv") => VideoEncoder::Intel,
        VideoEncoder::Auto => {
            for encoder in [
                ("h264_nvenc", VideoEncoder::Nvidia),
                ("h264_amf", VideoEncoder::Amd),
                ("h264_qsv", VideoEncoder::Intel),
            ] {
                if probe_encoder(encoder.0) {
                    return encoder.1;
                }
            }
            VideoEncoder::Cpu
        }
        VideoEncoder::Cpu => VideoEncoder::Cpu,
        _ => VideoEncoder::Cpu,
    }
}

fn command_h264_encoder(command: &mut Command, encoder: VideoEncoder, crf: u8, preset: &str) {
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

fn command_video_codec(
    command: &mut Command,
    codec: VideoCodec,
    encoder: VideoEncoder,
    crf: u8,
    preset: &str,
) {
    match codec {
        VideoCodec::H264 => {
            let encoder = select_h264_encoder(encoder);
            command_h264_encoder(command, encoder, crf, preset);
        }
        VideoCodec::H265 => {
            let encoder = if matches!(encoder, VideoEncoder::Auto | VideoEncoder::Nvidia)
                && probe_encoder("hevc_nvenc")
            {
                "hevc_nvenc"
            } else {
                "libx265"
            };
            command_h265_encoder(command, encoder, crf, preset);
        }
        VideoCodec::Av1 => {
            let encoder = if matches!(encoder, VideoEncoder::Auto | VideoEncoder::Nvidia)
                && probe_encoder("av1_nvenc")
            {
                "av1_nvenc"
            } else {
                available_av1_encoder().unwrap_or("libsvtav1")
            };
            command_av1_encoder(command, encoder, crf, preset);
        }
    }
}

fn command_h265_encoder(command: &mut Command, encoder: &str, crf: u8, preset: &str) {
    if encoder == "hevc_nvenc" {
        command_nvenc_encoder(command, encoder, crf, preset);
    } else {
        command
            .args(["-c:v", "libx265", "-preset"])
            .arg(preset)
            .args(["-crf"])
            .arg(crf.to_string())
            .args(["-pix_fmt", "yuv420p"]);
    }
    command.args(["-tag:v", "hvc1"]);
}

fn command_av1_encoder(command: &mut Command, encoder: &str, crf: u8, preset: &str) {
    if encoder == "av1_nvenc" {
        command_nvenc_encoder(command, encoder, crf, preset);
        return;
    }
    command.args(["-c:v", encoder]);
    if encoder == "libsvtav1" {
        let svt_preset = match preset {
            "slow" => "5",
            "veryfast" => "10",
            _ => "7",
        };
        command.args(["-preset", svt_preset]);
    } else {
        let cpu_used = match preset {
            "slow" => "2",
            "veryfast" => "6",
            _ => "4",
        };
        command.args(["-cpu-used", cpu_used]);
    }
    command
        .args(["-crf"])
        .arg(crf.to_string())
        .args(["-b:v", "0", "-pix_fmt", "yuv420p"]);
}

fn command_nvenc_encoder(command: &mut Command, encoder: &str, crf: u8, preset: &str) {
    let nvenc_preset = match preset {
        "slow" => "p7",
        "veryfast" => "p1",
        _ => "p4",
    };
    command
        .args(["-c:v", encoder, "-preset", nvenc_preset])
        .args(["-tune", "hq", "-rc", "vbr", "-cq"])
        .arg(crf.to_string())
        .args(["-b:v", "0", "-pix_fmt", "yuv420p"]);
}

#[cfg(test)]
mod tests;

pub(crate) fn estimated_size(
    video_sources: &[VideoInfo],
    clips: &[Clip],
    crf: u8,
    codec: VideoCodec,
) -> u64 {
    let retained_size = clips
        .iter()
        .filter_map(|clip| {
            let video = video_sources.get(clip.source)?;
            if video.duration <= 0.0 {
                return None;
            }
            Some(video.size as f64 * ((clip.end - clip.start).max(0.0) / video.duration))
        })
        .sum::<f64>();
    let codec_factor = match codec {
        VideoCodec::H264 => 1.0,
        VideoCodec::H265 => 0.75,
        VideoCodec::Av1 => 0.6,
    };
    (retained_size * 2.0_f64.powf((24.0 - crf as f64) / 6.0) * codec_factor).max(1.0) as u64
}

pub(crate) fn run_export(
    settings: ExportSettings,
    events: Sender<ExportEvent>,
    cancel: Receiver<()>,
) {
    let duration = timeline_duration(&settings.clips, &settings.audio_clips, settings.speed);
    let temporary = temporary_export_path(&settings.output, "mp4");
    let video_sources = std::iter::once(settings.video.clone())
        .chain(settings.additional_videos.iter().cloned())
        .collect::<Vec<_>>();
    if settings
        .clips
        .iter()
        .any(|clip| clip.source >= video_sources.len())
    {
        let _ = events.send(ExportEvent::Failed(
            "A video clip refers to a missing source file.".into(),
        ));
        return;
    }
    let copy_full_video = should_copy_full_video(&settings);
    let mut command = command_without_console(ffmpeg_executable());
    command.args(["-y", "-hide_banner", "-loglevel", "error"]);
    if copy_full_video {
        command.arg("-i").arg(&settings.video.path);
        command.args(["-map", "0:v:0", "-map", "0:a:0?"]);
        command.args(["-c", "copy"]);
    } else {
        let has_video_audio = !settings.mute_video_audio
            && settings.clips.iter().any(|clip| {
                video_sources
                    .get(clip.source)
                    .map(|video| video.has_audio)
                    .unwrap_or(false)
            });
        let has_added_audio = !settings.mute_added_audio && !settings.audio_clips.is_empty();
        let audio_clips = if settings.mute_added_audio {
            &[][..]
        } else {
            &settings.audio_clips
        };
        for clip in &settings.clips {
            command
                .arg("-ss")
                .arg(format!("{:.3}", clip.start))
                .arg("-t")
                .arg(format!("{:.3}", clip.end - clip.start))
                .arg("-i")
                .arg(&video_sources[clip.source].path);
        }
        for clip in &settings.audio_clips {
            command
                .arg("-ss")
                .arg(format!("{:.3}", clip.start))
                .arg("-t")
                .arg(format!("{:.3}", clip.end - clip.start))
                .arg("-i")
                .arg(&clip.media.path);
        }
        let filter_graph = build_timeline_filter_graph(
            &settings.clips,
            audio_clips,
            settings.speed,
            &video_sources,
            !settings.mute_video_audio,
            settings.video.width,
            settings.video.height,
            settings.video.frame_rate,
            duration,
        );
        command
            .arg("-filter_complex")
            .arg(filter_graph)
            .args(["-map", "[vout]"]);
        if has_video_audio || has_added_audio {
            command.args(["-map", "[aout]"]);
        }
        if has_video_audio || has_added_audio {
            command.args(["-c:a", "aac", "-b:a", "160k"]);
        }
        command_video_codec(
            &mut command,
            settings.codec,
            settings.encoder,
            settings.crf,
            settings.preset,
        );
    }
    command
        .args(["-movflags", "+faststart", "-progress", "pipe:1", "-nostats"])
        .arg(&temporary);
    run_ffmpeg_export(
        command,
        duration,
        settings.output,
        temporary,
        events,
        cancel,
    );
}

pub(crate) fn run_mp3_export(
    settings: Mp3ExportSettings,
    events: Sender<ExportEvent>,
    cancel: Receiver<()>,
) {
    let duration = timeline_duration(&settings.clips, &settings.audio_clips, settings.speed);
    let video_sources = settings
        .video
        .iter()
        .chain(settings.additional_videos.iter())
        .cloned()
        .collect::<Vec<_>>();
    if settings
        .clips
        .iter()
        .any(|clip| clip.source >= video_sources.len())
    {
        let _ = events.send(ExportEvent::Failed(
            "A video clip refers to a missing source file.".into(),
        ));
        return;
    }
    let audio_clips = if settings.mute_added_audio {
        &[][..]
    } else {
        &settings.audio_clips
    };
    let Some(filter_graph) = build_timeline_audio_filter_graph(
        &settings.clips,
        audio_clips,
        settings.speed,
        &video_sources,
        !settings.mute_video_audio,
        duration,
    ) else {
        let _ = events.send(ExportEvent::Failed(
            "There is no unmuted audio to export. Unmute an audio source or add an audio clip."
                .into(),
        ));
        return;
    };
    let mut command = command_without_console(ffmpeg_executable());
    command.args(["-y", "-hide_banner", "-loglevel", "error"]);
    for clip in &settings.clips {
        let Some(video) = video_sources.get(clip.source) else {
            let _ = events.send(ExportEvent::Failed(
                "A video clip refers to a missing source file.".into(),
            ));
            return;
        };
        command
            .arg("-ss")
            .arg(format!("{:.3}", clip.start))
            .arg("-t")
            .arg(format!("{:.3}", clip.end - clip.start))
            .arg("-i")
            .arg(&video.path);
    }
    for clip in &settings.audio_clips {
        command
            .arg("-ss")
            .arg(format!("{:.3}", clip.start))
            .arg("-t")
            .arg(format!("{:.3}", clip.end - clip.start))
            .arg("-i")
            .arg(&clip.media.path);
    }
    command.args([
        "-filter_complex",
        &filter_graph,
        "-map",
        "[aout]",
        "-vn",
        "-c:a",
        "libmp3lame",
        "-b:a",
        "192k",
        "-progress",
        "pipe:1",
        "-nostats",
    ]);
    let temporary = temporary_export_path(&settings.output, "mp3");
    command.arg(&temporary);
    run_ffmpeg_export(
        command,
        duration,
        settings.output,
        temporary,
        events,
        cancel,
    );
}

fn temporary_export_path(output: &PathBuf, extension: &str) -> PathBuf {
    let stem = output.file_stem().unwrap_or_default().to_string_lossy();
    output.with_file_name(format!(".{stem}-{}.tmp.{extension}", std::process::id()))
}

fn run_ffmpeg_export(
    mut command: Command,
    duration: f64,
    output: PathBuf,
    temporary: PathBuf,
    events: Sender<ExportEvent>,
    cancel: Receiver<()>,
) {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match command.spawn() {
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
        let _ = child.wait();
        let _ = events.send(ExportEvent::Failed(
            "Could not read FFmpeg export progress.".into(),
        ));
        return;
    };
    let Some(stderr) = child.stderr.take() else {
        let _ = child.kill();
        let _ = child.wait();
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
        let _ = Read::read_to_string(&mut reader, &mut text);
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
            fs::copy(&temporary, &output)
                .map(|_| metadata.len())
                .map_err(|error| format!("Could not save the export: {error}"))
        });
    let _ = fs::remove_file(&temporary);
    match result {
        Ok(size) => {
            let _ = events.send(ExportEvent::Progress(1.0));
            let _ = events.send(ExportEvent::Finished(output, size));
        }
        Err(error) => {
            let _ = events.send(ExportEvent::Failed(error));
        }
    }
}
