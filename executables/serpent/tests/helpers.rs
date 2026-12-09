use serpent::{
    game::{Direction, HEIGHT, WIDTH},
    input::{Command, KEY_CHARACTER_BASE, SwipeTracker, command_from_key},
    layout::{self, BORDER, GAP},
    measurement::{Measurement, Series},
    score,
    tone::{EAT, GAME_OVER, Tone},
};

#[test]
fn keys_map_to_commands() {
    assert_eq!(command_from_key(17), Some(Command::Turn(Direction::Up)));
    assert_eq!(command_from_key(18), Some(Command::Turn(Direction::Down)));
    assert_eq!(command_from_key(19), Some(Command::Turn(Direction::Right)));
    assert_eq!(command_from_key(20), Some(Command::Turn(Direction::Left)));
    let character = |byte: u8| KEY_CHARACTER_BASE | u32::from(byte);
    assert_eq!(
        command_from_key(character(b'w')),
        Some(Command::Turn(Direction::Up))
    );
    assert_eq!(
        command_from_key(character(b'A')),
        Some(Command::Turn(Direction::Left))
    );
    assert_eq!(
        command_from_key(character(b'p')),
        Some(Command::TogglePause)
    );
    assert_eq!(
        command_from_key(character(b' ')),
        Some(Command::TogglePause)
    );
    assert_eq!(command_from_key(character(b'r')), Some(Command::Restart));
    assert_eq!(
        command_from_key(10),
        None,
        "Enter clicks the focused button"
    );
    assert_eq!(command_from_key(0), None);
    assert_eq!(command_from_key(character(b'x')), None);
    assert_eq!(command_from_key(u32::MAX), None);
}

#[test]
fn a_swipe_needs_the_threshold_and_follows_the_main_axis() {
    let mut swipe = SwipeTracker::new();
    swipe.begin(50, 50);
    assert_eq!(swipe.update(55, 52, 10), None);
    assert_eq!(swipe.update(62, 54, 10), Some(Direction::Right));
    // The origin moved to the last report: a second swipe needs new movement.
    assert_eq!(swipe.update(64, 55, 10), None);
    assert_eq!(swipe.update(64, 70, 10), Some(Direction::Down));
    assert_eq!(swipe.update(64, 55, 10), Some(Direction::Up));
    assert_eq!(swipe.update(40, 55, 10), Some(Direction::Left));
    swipe.end();
    // A move without a press only sets the origin.
    assert_eq!(swipe.update(0, 0, 10), None);
    assert_eq!(swipe.update(0, 12, 10), Some(Direction::Down));
    // A threshold of zero still needs some movement.
    swipe.begin(0, 0);
    assert_eq!(swipe.update(0, 0, 0), None);
}

#[test]
fn the_layout_fits_every_window_size() {
    for (width, height) in [
        (1, 1),
        (100, 100),
        (320, 240),
        (240, 320),
        (480, 320),
        (320, 480),
        (800, 480),
        (1024, 600),
        (1920, 1080),
    ] {
        let layout = layout::compute(width, height);
        assert!(layout.cell >= 1);
        assert_eq!(layout.field_width, WIDTH as i32 * layout.cell + 2 * BORDER);
        assert_eq!(
            layout.field_height,
            HEIGHT as i32 * layout.cell + 2 * BORDER
        );
        assert!(layout.object_size() >= 1);
        if width >= 100 && height >= 100 && layout.cell > 1 {
            assert!(
                layout.field_x >= 0 && layout.field_y >= 0,
                "{width}x{height}"
            );
            assert!(
                layout.field_x + layout.field_width <= width,
                "{width}x{height}"
            );
            assert!(
                layout.field_y + layout.field_height <= height,
                "{width}x{height}"
            );
            let pad_width = 3 * layout.button;
            let pad_height = 2 * layout.button;
            assert!(layout.pad_x >= 0 && layout.pad_x + pad_width <= width);
            assert!(layout.pad_y >= 0 && layout.pad_y + pad_height <= height);
            let apart_horizontally = layout.field_x + layout.field_width + GAP <= layout.pad_x
                || layout.pad_x + pad_width + GAP <= layout.field_x;
            let apart_vertically = layout.field_y + layout.field_height + GAP <= layout.pad_y
                || layout.pad_y + pad_height + GAP <= layout.field_y;
            assert!(
                apart_horizontally || apart_vertically,
                "{width}x{height}: field and buttons overlap"
            );
        }
    }
    let wide = layout::compute(1024, 600);
    let tall = layout::compute(320, 480);
    assert!(
        wide.pad_x > wide.field_x + wide.field_width,
        "buttons beside the field"
    );
    assert!(
        tall.pad_y > tall.field_y + tall.field_height,
        "buttons below the field"
    );
    let (x, y) = wide.object_position(2, 3);
    assert_eq!(
        (x, y),
        (2 * wide.cell + wide.inset(), 3 * wide.cell + wide.inset())
    );
}

#[test]
fn the_best_score_file_round_trips_and_rejects_invalid_content() {
    for best in [0, 1, 4242, u32::MAX] {
        assert_eq!(score::decode(&score::encode(best)), best);
    }
    assert_eq!(score::decode(&[]), 0);
    assert_eq!(score::decode(b"SRPT"), 0);
    assert_eq!(score::decode(b"XXXX\x01\0\0\0"), 0);
    assert_eq!(score::decode(b"SRPT\x01\0\0\0\0"), 0, "trailing data");
    assert_eq!(score::decode(&[0xff; 64]), 0);
}

#[test]
fn a_tone_has_the_duration_of_its_notes_then_goes_silent() {
    for (notes, expected_ms) in [(EAT, 120u32), (GAME_OVER, 500)] {
        for channels in [1usize, 2] {
            let mut tone = Tone::new(48_000);
            assert!(!tone.is_playing());
            tone.start(notes);
            assert!(tone.is_playing());
            let mut frames = 0;
            let mut peak = 0f32;
            let mut buffer = [0f32; 256 * 2];
            while tone.is_playing() {
                let rendered = tone.render(&mut buffer[..256 * channels], channels);
                assert!(rendered > 0);
                for frame in buffer[..rendered * channels].chunks(channels) {
                    assert!(frame.iter().all(|sample| *sample == frame[0]));
                    peak = peak.max(frame[0].abs());
                }
                frames += rendered;
            }
            assert_eq!(frames as u32, 48 * expected_ms);
            assert!(peak > 0.05 && peak <= 0.2, "peak {peak}");
            assert_eq!(tone.render(&mut buffer, channels), 0);
        }
    }
}

#[test]
fn a_tone_writes_only_whole_frames_and_a_new_sequence_replaces_the_old_one() {
    let mut tone = Tone::new(8_000);
    tone.start(EAT);
    let mut buffer = [1f32; 7];
    assert_eq!(
        tone.render(&mut buffer, 2),
        3,
        "7 samples hold 3 stereo frames"
    );
    assert_eq!(buffer[6], 1.0, "the unused sample stays untouched");
    tone.start(GAME_OVER);
    let mut frames = 0;
    let mut chunk = [0f32; 64];
    while tone.is_playing() {
        frames += tone.render(&mut chunk, 1);
    }
    assert_eq!(frames, 8 * 500);
}

#[test]
fn measurements_report_average_maximum_and_counts() {
    let mut measurement = Measurement::default();
    assert_eq!(measurement.ticks(), 0);
    assert_eq!(Series::default().average(), 0);
    measurement.record_tick(10, 100, 1);
    measurement.record_tick(30, 300, 5);
    measurement.record_tick(20, 200, 1);
    assert_eq!(measurement.ticks(), 3);
    assert_eq!(measurement.logic.average(), 20);
    assert_eq!(measurement.logic.maximum(), 30);
    assert_eq!(measurement.update.average(), 200);
    assert_eq!(measurement.calls.maximum(), 5);
    let text = measurement.to_string();
    assert!(text.contains("ticks: 3"));
    assert!(text.contains("game logic per tick: average 20 us, maximum 30 us"));
    assert!(text.contains("object update per tick: average 200 us, maximum 300 us"));
    assert!(text.contains("graphics calls per tick: average 2, maximum 5"));
    let mut saturated = Series::default();
    saturated.record(u32::MAX);
    saturated.record(u32::MAX);
    assert_eq!(saturated.average(), u32::MAX);
}
