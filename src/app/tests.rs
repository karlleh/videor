use super::*;
use crate::export::{build_export_filter_graph, should_copy_full_video_range, QUALITY};
use crate::media::{parse_frame_rate, VideoInfo};
use crate::preview::preview_dimensions;
use crate::state::reorder_clip;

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
