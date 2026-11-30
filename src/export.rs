use crate::media::{command_without_console, ffmpeg_executable, VideoInfo};
use crate::state::{total_duration, Clip};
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
    ("Automatic", "Best available hardware", VideoEncoder::Auto),
    ("CPU (H.264)", "Most compatible", VideoEncoder::Cpu),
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
    pub(crate) output: PathBuf,
    pub(crate) clips: Vec<Clip>,
    pub(crate) speed: f64,
    pub(crate) crf: u8,
    pub(crate) preset: &'static str,
    pub(crate) encoder: VideoEncoder,
    pub(crate) codec: VideoCodec,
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

pub(crate) fn available_video_codecs() -> Vec<VideoCodec> {
    let mut available = vec![VideoCodec::H264];
    if probe_encoder("libx265") {
        available.push(VideoCodec::H265);
    }
    if available_av1_encoder().is_some() {
        available.push(VideoCodec::Av1);
    }
    available
}

fn available_av1_encoder() -> Option<&'static str> {
    ["libsvtav1", "libaom-av1"]
        .into_iter()
        .find(|name| probe_encoder(name))
}

pub(crate) fn available_h264_encoders() -> Vec<VideoEncoder> {
    let mut available = vec![VideoEncoder::Cpu];
    for (name, encoder) in [
        ("h264_nvenc", VideoEncoder::Nvidia),
        ("h264_amf", VideoEncoder::Amd),
        ("h264_qsv", VideoEncoder::Intel),
    ] {
        if probe_encoder(name) {
            available.push(encoder);
        }
    }
    available
}

pub(crate) fn should_copy_full_video(settings: &ExportSettings) -> bool {
    settings.codec == VideoCodec::H264
        && should_copy_full_video_range(&settings.clips, settings.speed, settings.video.duration)
}

pub(crate) fn should_copy_full_video_range(clips: &[Clip], speed: f64, duration: f64) -> bool {
    clips.len() == 1
        && (speed - 1.0).abs() < f64::EPSILON
        && (clips[0].start - 0.0).abs() < f64::EPSILON
        && (clips[0].end - duration).abs() < 0.001
}

pub(crate) fn build_export_filter_graph(clip_count: usize, speed: f64, has_audio: bool) -> String {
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
            command
                .args(["-c:v", "libx265", "-preset"])
                .arg(preset)
                .args(["-crf"])
                .arg(crf.to_string())
                .args(["-pix_fmt", "yuv420p", "-tag:v", "hvc1"]);
        }
        VideoCodec::Av1 => {
            let encoder = available_av1_encoder().unwrap_or("libsvtav1");
            command_av1_encoder(command, encoder, crf, preset);
        }
    }
}

fn command_av1_encoder(command: &mut Command, encoder: &str, crf: u8, preset: &str) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn command_arguments(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect()
    }

    fn contains_pair(arguments: &[String], first: &str, second: &str) -> bool {
        arguments
            .windows(2)
            .any(|pair| pair[0] == first && pair[1] == second)
    }

    #[test]
    fn codec_quality_settings_use_codec_appropriate_crf_ranges() {
        assert_eq!(quality_settings(VideoCodec::H264, 1), (24, "medium"));
        assert_eq!(quality_settings(VideoCodec::H265, 1), (28, "medium"));
        assert_eq!(quality_settings(VideoCodec::Av1, 1), (33, "medium"));
    }

    #[test]
    fn h265_uses_x265_and_an_mp4_compatible_tag() {
        let mut command = Command::new("ffmpeg");
        command_video_codec(
            &mut command,
            VideoCodec::H265,
            VideoEncoder::Cpu,
            28,
            "medium",
        );

        let arguments = command_arguments(&command);
        assert!(contains_pair(&arguments, "-c:v", "libx265"));
        assert!(contains_pair(&arguments, "-tag:v", "hvc1"));
    }

    #[test]
    fn av1_uses_svt_av1_rate_control_options() {
        let mut command = Command::new("ffmpeg");
        command_av1_encoder(&mut command, "libsvtav1", 33, "medium");

        let arguments = command_arguments(&command);
        assert!(contains_pair(&arguments, "-c:v", "libsvtav1"));
        assert!(contains_pair(&arguments, "-crf", "33"));
        assert!(contains_pair(&arguments, "-preset", "7"));
    }

    #[test]
    fn av1_uses_libaom_cpu_used_option_when_svt_is_unavailable() {
        let mut command = Command::new("ffmpeg");
        command_av1_encoder(&mut command, "libaom-av1", 33, "medium");

        let arguments = command_arguments(&command);
        assert!(contains_pair(&arguments, "-c:v", "libaom-av1"));
        assert!(contains_pair(&arguments, "-cpu-used", "4"));
        assert!(!arguments.iter().any(|argument| argument == "-preset"));
    }

    #[test]
    fn non_h264_full_video_exports_are_reencoded() {
        let mut settings = ExportSettings {
            video: VideoInfo {
                path: PathBuf::new(),
                name: String::new(),
                duration: 12.0,
                size: 0,
                width: 1920,
                height: 1080,
                frame_rate: 30.0,
                rotation: 0.0,
                has_audio: false,
            },
            output: PathBuf::new(),
            clips: vec![Clip {
                start: 0.0,
                end: 12.0,
            }],
            speed: 1.0,
            crf: 24,
            preset: "medium",
            encoder: VideoEncoder::Cpu,
            codec: VideoCodec::H264,
        };

        assert!(should_copy_full_video(&settings));
        settings.codec = VideoCodec::H265;
        assert!(!should_copy_full_video(&settings));
        settings.codec = VideoCodec::Av1;
        assert!(!should_copy_full_video(&settings));
    }
}

pub(crate) fn estimated_size(
    video: &VideoInfo,
    timeline_duration: f64,
    speed: f64,
    crf: u8,
    codec: VideoCodec,
) -> u64 {
    let retained_fraction = (timeline_duration.max(0.0) / video.duration) / speed;
    let codec_factor = match codec {
        VideoCodec::H264 => 1.0,
        VideoCodec::H265 => 0.75,
        VideoCodec::Av1 => 0.6,
    };
    (video.size as f64 * retained_fraction * 2.0_f64.powf((24.0 - crf as f64) / 6.0) * codec_factor)
        .max(1.0) as u64
}

pub(crate) fn run_export(
    settings: ExportSettings,
    events: Sender<ExportEvent>,
    cancel: Receiver<()>,
) {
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
        .arg(&temporary)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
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
