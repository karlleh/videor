use super::*;
use crate::export::{build_timeline_filter_graph, should_copy_full_video_range, QUALITY};
use crate::media::{parse_frame_rate, AudioInfo, VideoInfo};
use crate::preview::preview_dimensions;

fn audio_clip(position: f64, start: f64, end: f64) -> AudioClip {
    AudioClip {
        media: AudioInfo {
            path: PathBuf::from("music.wav"),
            name: "music.wav".into(),
            duration: 12.0,
        },
        start,
        end,
        position,
    }
}

#[test]
fn splitting_video_preserves_timeline_position_and_selects_second_part() {
    let mut app = VideorApp::default();
    app.clips = vec![Clip {
        source: 1,
        start: 0.0,
        end: 10.0,
        position: 3.0,
    }];
    app.selected_clip = Some(0);
    app.current_time = 7.0;

    app.split_selected_clip();

    assert_eq!(app.clips.len(), 2);
    assert_eq!(app.clips[0].start, 0.0);
    assert_eq!(app.clips[0].end, 4.0);
    assert_eq!(app.clips[0].position, 3.0);
    assert_eq!(app.clips[1].start, 4.0);
    assert_eq!(app.clips[1].end, 10.0);
    assert_eq!(app.clips[1].position, 7.0);
    assert_eq!(app.clips[0].source, 1);
    assert_eq!(app.clips[1].source, 1);
    assert_eq!(app.selected_clip, Some(1));
}

#[test]
fn undo_restores_video_clip_after_split() {
    let mut app = VideorApp::default();
    app.clips = vec![Clip {
        source: 0,
        start: 1.0,
        end: 9.0,
        position: 3.0,
    }];
    app.selected_clip = Some(0);
    app.current_time = 7.0;

    app.split_selected_clip();
    app.undo_timeline_edit();

    assert_eq!(app.clips.len(), 1);
    assert_eq!(app.clips[0].start, 1.0);
    assert_eq!(app.clips[0].end, 9.0);
    assert_eq!(app.clips[0].position, 3.0);
    assert_eq!(app.selected_clip, Some(0));
    assert_eq!(app.current_time, 7.0);
}

#[test]
fn trimming_video_start_preserves_timeline_position_and_supports_undo() {
    let mut app = VideorApp::default();
    app.video = Some(VideoInfo {
        path: PathBuf::from("source.mp4"),
        name: "source.mp4".into(),
        duration: 12.0,
        size: 1024,
        width: 1920,
        height: 1080,
        frame_rate: 30.0,
        rotation: 0.0,
        has_audio: false,
    });
    app.clips = vec![Clip {
        source: 0,
        start: 1.0,
        end: 9.0,
        position: 3.0,
    }];
    app.speed = 2.0;
    app.selected_clip = Some(0);
    app.record_timeline_edit();

    app.trim_video_clip(0, TimelineTrimEdge::Start, 4.0);

    assert_eq!(app.clips[0].start, 5.0);
    assert_eq!(app.clips[0].position, 5.0);

    app.undo_timeline_edit();

    assert_eq!(app.clips[0].start, 1.0);
    assert_eq!(app.clips[0].end, 9.0);
    assert_eq!(app.clips[0].position, 3.0);
}

#[test]
fn trimming_clip_edges_respects_source_bounds_and_minimum_duration() {
    let mut app = VideorApp::default();
    app.video = Some(VideoInfo {
        path: PathBuf::from("source.mp4"),
        name: "source.mp4".into(),
        duration: 12.0,
        size: 1024,
        width: 1920,
        height: 1080,
        frame_rate: 30.0,
        rotation: 0.0,
        has_audio: false,
    });
    app.clips = vec![Clip {
        source: 0,
        start: 1.0,
        end: 9.0,
        position: 0.2,
    }];

    app.trim_video_clip(0, TimelineTrimEdge::Start, -5.0);
    assert_eq!(app.clips[0].start, 0.8);
    assert!(app.clips[0].position.abs() < f64::EPSILON);

    app.trim_video_clip(0, TimelineTrimEdge::End, 50.0);
    assert_eq!(app.clips[0].end, 12.0);

    app.trim_video_clip(0, TimelineTrimEdge::End, -50.0);
    assert!((app.clips[0].end - 0.9).abs() < f64::EPSILON);
}

#[test]
fn trimming_video_uses_the_selected_sources_duration() {
    let mut app = VideorApp::default();
    app.video = Some(VideoInfo {
        path: PathBuf::from("first.mp4"),
        name: "first.mp4".into(),
        duration: 12.0,
        size: 1024,
        width: 1920,
        height: 1080,
        frame_rate: 30.0,
        rotation: 0.0,
        has_audio: false,
    });
    app.additional_videos.push(VideoInfo {
        path: PathBuf::from("second.mp4"),
        name: "second.mp4".into(),
        duration: 6.0,
        size: 512,
        width: 1280,
        height: 720,
        frame_rate: 24.0,
        rotation: 0.0,
        has_audio: false,
    });
    app.clips = vec![Clip {
        source: 1,
        start: 0.0,
        end: 5.0,
        position: 0.0,
    }];

    app.trim_video_clip(0, TimelineTrimEdge::End, 50.0);

    assert_eq!(app.clips[0].end, 6.0);
}

#[test]
fn trimming_audio_clip_uses_playback_speed_and_audio_source_bounds() {
    let mut app = VideorApp::default();
    app.audio_clips = vec![audio_clip(2.0, 1.0, 9.0)];
    app.speed = 2.0;

    app.trim_audio_clip(0, TimelineTrimEdge::Start, 2.0);
    assert_eq!(app.audio_clips[0].start, 3.0);
    assert_eq!(app.audio_clips[0].position, 3.0);

    app.trim_audio_clip(0, TimelineTrimEdge::End, 50.0);
    assert_eq!(app.audio_clips[0].end, 12.0);
}

#[test]
fn timeline_duration_accounts_for_absolute_clip_positions_and_speed() {
    let clips = vec![
        Clip {
            source: 0,
            start: 5.0,
            end: 9.0,
            position: 0.0,
        },
        Clip {
            source: 0,
            start: 20.0,
            end: 24.0,
            position: 8.0,
        },
    ];
    let audio = vec![audio_clip(2.0, 0.0, 12.0)];

    assert_eq!(timeline_duration(&clips, &audio, 1.0), 14.0);
    assert_eq!(timeline_duration(&clips, &audio, 2.0), 10.0);
}

#[test]
fn deleting_a_video_clip_keeps_the_other_clip_at_its_timeline_position() {
    let mut app = VideorApp::default();
    app.clips = vec![
        Clip {
            source: 0,
            start: 0.0,
            end: 2.0,
            position: 0.0,
        },
        Clip {
            source: 0,
            start: 4.0,
            end: 6.0,
            position: 4.0,
        },
    ];
    app.selected_clip = Some(0);

    app.delete_selected_clip();

    assert_eq!(app.clips.len(), 1);
    assert_eq!(app.clips[0].start, 4.0);
    assert_eq!(app.clips[0].end, 6.0);
    assert_eq!(app.clips[0].position, 4.0);
    assert_eq!(app.current_time, 4.0);
}

#[test]
fn seeking_selects_clip_at_absolute_timeline_position() {
    let mut app = VideorApp::default();
    app.clips = vec![
        Clip {
            source: 0,
            start: 5.0,
            end: 9.0,
            position: 0.0,
        },
        Clip {
            source: 0,
            start: 20.0,
            end: 26.0,
            position: 5.0,
        },
    ];

    app.seek_timeline_position(6.0);

    assert_eq!(app.active_clip, 1);
    assert_eq!(app.selected_clip, Some(1));
    assert_eq!(app.current_time, 6.0);
}

#[test]
fn stepping_by_one_frame_uses_source_frame_rate_and_speed() {
    let mut app = VideorApp::default();
    app.video = Some(VideoInfo {
        path: PathBuf::from("source.mp4"),
        name: "source.mp4".into(),
        duration: 10.0,
        size: 0,
        width: 1920,
        height: 1080,
        frame_rate: 30.0,
        rotation: 0.0,
        has_audio: true,
    });
    app.clips = vec![Clip {
        source: 0,
        start: 0.0,
        end: 10.0,
        position: 0.0,
    }];
    app.speed = 2.0;
    app.current_time = 1.0;

    app.step_one_frame(true);
    assert!((app.current_time - (1.0 + 1.0 / 60.0)).abs() < 0.000001);

    app.step_one_frame(false);
    assert!((app.current_time - 1.0).abs() < 0.000001);
}

#[test]
fn full_unchanged_video_copy_requires_zero_timeline_offset() {
    assert!(should_copy_full_video_range(
        &[Clip {
            source: 0,
            start: 0.0,
            end: 12.0,
            position: 0.0,
        }],
        1.0,
        12.0
    ));
    assert!(!should_copy_full_video_range(
        &[Clip {
            source: 0,
            start: 0.0,
            end: 12.0,
            position: 2.0,
        }],
        1.0,
        12.0
    ));
}

#[test]
fn timeline_filter_graph_delays_video_and_audio_to_their_positions() {
    let clips = vec![Clip {
        source: 0,
        start: 1.0,
        end: 5.0,
        position: 3.0,
    }];
    let audio = vec![audio_clip(2.0, 1.0, 7.0)];
    let video_sources = vec![VideoInfo {
        path: PathBuf::from("source.mp4"),
        name: "source.mp4".into(),
        duration: 12.0,
        size: 1024,
        width: 1920,
        height: 1080,
        frame_rate: 30.0,
        rotation: 0.0,
        has_audio: true,
    }];
    let graph = build_timeline_filter_graph(
        &clips,
        &audio,
        1.0,
        &video_sources,
        true,
        1920,
        1080,
        30.0,
        9.0,
    );

    assert!(graph.contains("setpts=PTS/1.000000+3.000000/TB"));
    assert!(graph.contains("between(t,3.000000,7.000000)"));
    assert!(graph.contains("[1:a:0]atrim=start=0:duration=6.000000"));
    assert!(graph.contains("adelay=2000:all=1"));
    assert!(graph.contains("amix=inputs=2"));
    assert!(graph.contains("atrim=duration=9.000000[aout]"));
}

#[test]
fn audio_preview_seek_maps_playhead_to_source_and_retains_future_delay() {
    let active = audio_segment(PathBuf::from("music.wav"), 2.0, 10.0, 5.0, 7.0, 2.0).unwrap();
    let upcoming = audio_segment(PathBuf::from("music.wav"), 2.0, 10.0, 12.0, 7.0, 2.0).unwrap();

    assert_eq!(active.source_start, 6.0);
    assert_eq!(active.source_end, 10.0);
    assert_eq!(active.timeline_start, 0.0);
    assert_eq!(upcoming.source_start, 2.0);
    assert_eq!(upcoming.timeline_start, 5.0);
}

#[test]
fn preview_mute_controls_filter_source_audio_independently() {
    let video = VideoInfo {
        path: PathBuf::from("source.mp4"),
        name: "source.mp4".into(),
        duration: 12.0,
        size: 1024,
        width: 1920,
        height: 1080,
        frame_rate: 30.0,
        rotation: 0.0,
        has_audio: true,
    };
    let video_clips = vec![Clip {
        source: 0,
        start: 0.0,
        end: 8.0,
        position: 0.0,
    }];
    let audio_clips = vec![audio_clip(0.0, 0.0, 8.0)];

    let both = preview_audio_segments(
        Some(&video),
        &[],
        &video_clips,
        &audio_clips,
        false,
        false,
        0.0,
        1.0,
    );
    let added_only = preview_audio_segments(
        Some(&video),
        &[],
        &video_clips,
        &audio_clips,
        true,
        false,
        0.0,
        1.0,
    );
    let video_only = preview_audio_segments(
        Some(&video),
        &[],
        &video_clips,
        &audio_clips,
        false,
        true,
        0.0,
        1.0,
    );

    assert_eq!(both.len(), 2);
    assert_eq!(added_only.len(), 1);
    assert_eq!(added_only[0].path, PathBuf::from("music.wav"));
    assert_eq!(video_only.len(), 1);
    assert_eq!(video_only[0].path, PathBuf::from("source.mp4"));
}

#[test]
fn preview_audio_resolves_each_video_clip_to_its_own_source() {
    let first = VideoInfo {
        path: PathBuf::from("first.mp4"),
        name: "first.mp4".into(),
        duration: 8.0,
        size: 1024,
        width: 1920,
        height: 1080,
        frame_rate: 30.0,
        rotation: 0.0,
        has_audio: true,
    };
    let second = VideoInfo {
        path: PathBuf::from("second.mp4"),
        name: "second.mp4".into(),
        duration: 6.0,
        size: 512,
        width: 1280,
        height: 720,
        frame_rate: 24.0,
        rotation: 0.0,
        has_audio: true,
    };
    let video_clips = vec![
        Clip {
            source: 0,
            start: 0.0,
            end: 8.0,
            position: 0.0,
        },
        Clip {
            source: 1,
            start: 0.0,
            end: 6.0,
            position: 8.0,
        },
    ];

    let segments = preview_audio_segments(
        Some(&first),
        &[second],
        &video_clips,
        &[],
        false,
        false,
        8.0,
        1.0,
    );

    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].path, PathBuf::from("second.mp4"));
}

#[test]
fn deleting_the_last_video_clip_does_not_invalidate_audio_timeline() {
    let mut app = VideorApp::default();
    app.clips = vec![Clip {
        source: 0,
        start: 2.0,
        end: 4.0,
        position: 0.0,
    }];
    app.audio_clips = vec![audio_clip(5.0, 0.0, 4.0)];
    app.selected_clip = Some(0);

    app.delete_selected_clip();

    assert!(app.clips.is_empty());
    assert_eq!(timeline_duration(&app.clips, &app.audio_clips, 1.0), 9.0);
}

#[test]
fn splitting_audio_trims_source_and_places_second_part_at_playhead() {
    let mut app = VideorApp::default();
    app.audio_clips = vec![audio_clip(2.0, 1.0, 9.0)];
    app.selected_audio_clip = Some(0);
    app.current_time = 5.0;

    app.split_selected_audio_clip();

    assert_eq!(app.audio_clips.len(), 2);
    assert_eq!(app.audio_clips[0].end, 4.0);
    assert_eq!(app.audio_clips[1].start, 4.0);
    assert_eq!(app.audio_clips[1].end, 9.0);
    assert_eq!(app.audio_clips[1].position, 5.0);
}

#[test]
fn undo_restores_audio_clip_after_split() {
    let mut app = VideorApp::default();
    app.audio_clips = vec![audio_clip(2.0, 1.0, 9.0)];
    app.selected_audio_clip = Some(0);
    app.current_time = 5.0;

    app.split_selected_audio_clip();
    app.undo_timeline_edit();

    assert_eq!(app.audio_clips.len(), 1);
    assert_eq!(app.audio_clips[0].start, 1.0);
    assert_eq!(app.audio_clips[0].end, 9.0);
    assert_eq!(app.audio_clips[0].position, 2.0);
    assert_eq!(app.selected_audio_clip, Some(0));
    assert_eq!(app.current_time, 5.0);
}

#[test]
fn undo_restores_deleted_audio_clip() {
    let mut app = VideorApp::default();
    app.audio_clips = vec![audio_clip(2.0, 1.0, 9.0)];
    app.selected_audio_clip = Some(0);

    app.delete_selected_clip();
    assert!(app.audio_clips.is_empty());

    app.undo_timeline_edit();

    assert_eq!(app.audio_clips.len(), 1);
    assert_eq!(app.audio_clips[0].start, 1.0);
    assert_eq!(app.audio_clips[0].end, 9.0);
    assert_eq!(app.audio_clips[0].position, 2.0);
    assert_eq!(app.selected_audio_clip, Some(0));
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
