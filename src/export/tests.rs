use super::*;

fn video_source(name: &str, has_audio: bool) -> VideoInfo {
    VideoInfo {
        path: PathBuf::from(name),
        name: name.into(),
        duration: 12.0,
        size: 1024,
        width: 1920,
        height: 1080,
        frame_rate: 30.0,
        rotation: 0.0,
        has_audio,
    }
}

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
fn audio_only_filter_graph_mixes_sources_at_timeline_positions() {
    let clips = vec![Clip {
        source: 0,
        start: 1.0,
        end: 5.0,
        position: 3.0,
    }];
    let audio_clips = vec![AudioClip {
        media: crate::media::AudioInfo {
            path: PathBuf::from("music.wav"),
            name: "music.wav".into(),
            duration: 12.0,
        },
        start: 2.0,
        end: 8.0,
        position: 5.0,
    }];

    let graph = build_timeline_audio_filter_graph(
        &clips,
        &audio_clips,
        1.0,
        &[video_source("source.mp4", true)],
        true,
        11.0,
    )
    .unwrap();

    assert!(graph.contains("[0:a:0]"));
    assert!(graph.contains("[1:a:0]"));
    assert!(graph.contains("adelay=3000:all=1"));
    assert!(graph.contains("adelay=5000:all=1"));
    assert!(graph.contains("amix=inputs=2"));
    assert!(graph.contains("atrim=duration=11.000000[aout]"));
    assert!(!graph.contains("[vout]"));
}

#[test]
fn audio_only_filter_graph_is_absent_when_no_audio_is_unmuted() {
    let clips = vec![Clip {
        source: 0,
        start: 0.0,
        end: 4.0,
        position: 0.0,
    }];

    assert!(build_timeline_audio_filter_graph(
        &clips,
        &[],
        1.0,
        &[video_source("source.mp4", false)],
        true,
        4.0
    )
    .is_none());
}

#[test]
fn mixed_video_sources_only_mix_audio_from_sources_that_have_audio() {
    let clips = vec![
        Clip {
            source: 0,
            start: 0.0,
            end: 4.0,
            position: 0.0,
        },
        Clip {
            source: 1,
            start: 0.0,
            end: 4.0,
            position: 4.0,
        },
    ];
    let sources = [
        video_source("with-audio.mp4", true),
        video_source("silent.mp4", false),
    ];

    let graph = build_timeline_audio_filter_graph(&clips, &[], 1.0, &sources, true, 8.0).unwrap();

    assert!(graph.contains("[0:a:0]"));
    assert!(!graph.contains("[1:a:0]"));
    assert!(graph.contains("amix=inputs=1"));
}

#[test]
fn muted_video_audio_is_excluded_but_added_audio_remains_in_graph() {
    let clips = vec![Clip {
        source: 0,
        start: 0.0,
        end: 4.0,
        position: 0.0,
    }];
    let audio_clips = vec![AudioClip {
        media: crate::media::AudioInfo {
            path: PathBuf::from("music.wav"),
            name: "music.wav".into(),
            duration: 8.0,
        },
        start: 0.0,
        end: 4.0,
        position: 0.0,
    }];

    let graph = build_timeline_audio_filter_graph(
        &clips,
        &audio_clips,
        1.0,
        &[video_source("source.mp4", true)],
        false,
        4.0,
    )
    .unwrap();

    assert!(!graph.contains("[0:a:0]"));
    assert!(graph.contains("[1:a:0]"));
    assert!(graph.contains("amix=inputs=1"));
}

#[test]
fn estimated_size_accounts_for_clips_from_multiple_video_sources() {
    let sources = [
        video_source("first.mp4", false),
        video_source("second.mp4", false),
    ];
    let clips = [
        Clip {
            source: 0,
            start: 0.0,
            end: 6.0,
            position: 0.0,
        },
        Clip {
            source: 1,
            start: 0.0,
            end: 6.0,
            position: 6.0,
        },
    ];

    assert_eq!(estimated_size(&sources, &clips, 24, VideoCodec::H264), 1024);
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
fn h265_nvenc_uses_quality_rate_control_and_mp4_compatible_tag() {
    let mut command = Command::new("ffmpeg");
    command_h265_encoder(&mut command, "hevc_nvenc", 28, "medium");

    let arguments = command_arguments(&command);
    assert!(contains_pair(&arguments, "-c:v", "hevc_nvenc"));
    assert!(contains_pair(&arguments, "-preset", "p4"));
    assert!(contains_pair(&arguments, "-rc", "vbr"));
    assert!(contains_pair(&arguments, "-cq", "28"));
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
fn av1_nvenc_uses_quality_rate_control() {
    let mut command = Command::new("ffmpeg");
    command_av1_encoder(&mut command, "av1_nvenc", 33, "medium");

    let arguments = command_arguments(&command);
    assert!(contains_pair(&arguments, "-c:v", "av1_nvenc"));
    assert!(contains_pair(&arguments, "-preset", "p4"));
    assert!(contains_pair(&arguments, "-rc", "vbr"));
    assert!(contains_pair(&arguments, "-cq", "33"));
    assert!(contains_pair(&arguments, "-pix_fmt", "yuv420p"));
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
        additional_videos: Vec::new(),
        output: PathBuf::new(),
        clips: vec![Clip {
            source: 0,
            start: 0.0,
            end: 12.0,
            position: 0.0,
        }],
        audio_clips: Vec::new(),
        mute_video_audio: false,
        mute_added_audio: false,
        speed: 1.0,
        crf: 24,
        preset: "medium",
        encoder: VideoEncoder::Cpu,
        codec: VideoCodec::H264,
    };

    assert!(should_copy_full_video(&settings));
    settings.video.has_audio = true;
    settings.mute_video_audio = true;
    assert!(!should_copy_full_video(&settings));
    settings.mute_video_audio = false;
    assert!(should_copy_full_video(&settings));
    settings.codec = VideoCodec::H265;
    assert!(!should_copy_full_video(&settings));
    settings.codec = VideoCodec::Av1;
    assert!(!should_copy_full_video(&settings));
}
