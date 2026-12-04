use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[derive(Clone)]
pub(crate) struct VideoInfo {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) duration: f64,
    pub(crate) size: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) frame_rate: f64,
    pub(crate) rotation: f64,
    pub(crate) has_audio: bool,
}

#[derive(Clone)]
pub(crate) struct AudioInfo {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) duration: f64,
}

#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(crate) fn inspect_video(path: &Path) -> Result<VideoInfo, String> {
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

pub(crate) fn inspect_audio(path: &Path) -> Result<AudioInfo, String> {
    let output = command_without_console(ffprobe_executable())
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration:stream=codec_type",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .map_err(|error| {
            format!(
                "FFprobe was not found. Install FFmpeg (which includes FFprobe), then restart Videor.\n{error}"
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "FFprobe could not read this audio file:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("Could not read audio metadata: {error}"))?;
    if !metadata["streams"]
        .as_array()
        .map(|streams| {
            streams
                .iter()
                .any(|stream| stream["codec_type"].as_str() == Some("audio"))
        })
        .unwrap_or(false)
    {
        return Err("This file does not contain an audio stream.".into());
    }
    let duration = metadata["format"]["duration"]
        .as_str()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or("Could not read this audio file's duration.")?;
    Ok(AudioInfo {
        path: path.to_path_buf(),
        name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string(),
        duration,
    })
}

pub(crate) fn parse_frame_rate(value: &Value) -> Option<f64> {
    let value = value.as_str()?;
    let (numerator, denominator) = value.split_once('/')?;
    let numerator = numerator.parse::<f64>().ok()?;
    let denominator = denominator.parse::<f64>().ok()?;
    let frame_rate = numerator / denominator;
    (frame_rate.is_finite() && (0.001..=1000.0).contains(&frame_rate)).then_some(frame_rate)
}

pub(crate) fn parse_video_rotation(stream: &Value) -> f64 {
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

pub(crate) fn ffmpeg_executable() -> PathBuf {
    adjacent_executable("ffmpeg.exe").unwrap_or_else(|| PathBuf::from("ffmpeg"))
}

pub(crate) fn command_without_console(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

pub(crate) fn ffprobe_executable() -> PathBuf {
    adjacent_executable("ffprobe.exe").unwrap_or_else(|| PathBuf::from("ffprobe"))
}

pub(crate) fn adjacent_executable(name: &str) -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(|directory| directory.join(name))
        .filter(|path| path.is_file())
}
