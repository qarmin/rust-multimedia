use zelazo::{
    app::WindowRequest,
    test::Harness,
    video::{VideoFrame, Videos},
};

use super::*;

const DURATION: f64 = 100.0;
const WINDOW: (u32, u32) = (640, 400);
const WIDE: (u32, u32) = (200, 100);
const TALL: (u32, u32) = (100, 200);

fn window() -> Harness<Player> {
    let videos = Videos::new();
    videos.publish(VIDEO_SOURCE, VideoFrame::rgba(2, 1, vec![255; 8]).unwrap());
    Harness::new(Player::new(None, DURATION, WIDE))
        .size(WINDOW.0, WINDOW.1)
        .videos(videos)
}

fn position_of(seek: u64) -> Event {
    Event::Position {
        seek,
        seconds: 5.0,
        size: TALL,
    }
}

fn position(harness: &Harness<Player>) -> f64 {
    harness.app().position
}

fn turn_wheel(harness: &mut Harness<Player>, dy: f32, modifiers: Modifiers) {
    harness.set_modifiers(modifiers);
    harness.scroll_at(300.0, 150.0, 0.0, dy).unwrap();
}

#[test]
fn the_wheel_steps_ten_seconds_and_one_with_ctrl() {
    let mut harness = window();
    turn_wheel(&mut harness, -3.0 * WHEEL_NOTCH, Modifiers::NONE);
    assert_eq!(position(&harness).to_bits(), 30.0_f64.to_bits());
    turn_wheel(&mut harness, 2.0 * WHEEL_NOTCH, Modifiers::CTRL);
    assert_eq!(position(&harness).to_bits(), 28.0_f64.to_bits());
    turn_wheel(&mut harness, 5.0 * WHEEL_NOTCH, Modifiers::NONE);
    assert_eq!(position(&harness).to_bits(), 0.0_f64.to_bits());
    assert_eq!(harness.text(TIME).as_deref(), Some("0:00 / 1:40"));
}

#[test]
fn half_turns_of_a_touchpad_add_up() {
    let mut harness = window();
    turn_wheel(&mut harness, -0.5 * WHEEL_NOTCH, Modifiers::NONE);
    assert_eq!(position(&harness).to_bits(), 0.0_f64.to_bits());
    turn_wheel(&mut harness, -0.5 * WHEEL_NOTCH, Modifiers::NONE);
    assert_eq!(position(&harness).to_bits(), 10.0_f64.to_bits());
}

#[test]
fn a_click_in_the_middle_of_the_bar_goes_to_the_middle() {
    let mut harness = window();
    harness.click(SEEK_BAR).unwrap();
    assert!((position(&harness) - DURATION / 2.0).abs() < 0.5);
    harness.assert_clean();
}

#[test]
fn a_double_click_on_the_picture_toggles_full_screen_where_the_bar_hides() {
    let mut harness = window();
    harness.double_click(STAGE).unwrap();
    assert_eq!(harness.take_window_requests(), [WindowRequest::Fullscreen(true)]);
    harness.set_window_filling(false, true);
    harness.rect(SEEK_BAR).unwrap_err();

    harness.pointer_moved_within(300.0, 150.0).unwrap();
    let bar = harness.rect("bar").unwrap();
    assert_eq!((bar.y + bar.height).round() as u32, WINDOW.1);
    assert_eq!(harness.rect(STAGE).unwrap().height.round() as u32, WINDOW.1);
    harness.advance(HIDE_AFTER.as_millis() as u64 + 1);
    harness.rect(SEEK_BAR).unwrap_err();

    harness.double_click(STAGE).unwrap();
    assert_eq!(harness.take_window_requests(), [WindowRequest::Fullscreen(false)]);
    harness.set_window_filling(false, false);
    harness.rect(SEEK_BAR).unwrap();
}

#[test]
fn space_pauses_and_answers_to_older_seeks_are_ignored() {
    let mut harness = window();
    harness.key(Key::Space).unwrap();
    assert!(harness.app().paused);
    let mut player = Player::new(None, DURATION, WIDE);
    player.seek = 2;
    player.hear(position_of(1));
    assert_eq!(player.position.to_bits(), 0.0_f64.to_bits());
    player.hear(position_of(2));
    assert_eq!(player.position.to_bits(), 5.0_f64.to_bits());
}

#[test]
fn the_picture_has_the_shape_it_is_said_to_have() {
    let mut harness = window();
    let picture = harness.rect(VIDEO).unwrap();
    assert_eq!(
        (picture.width.round() as u32, picture.height.round() as u32),
        (640, 320)
    );
    harness.send(Msg::Engine(position_of(0)));
    let picture = harness.rect(VIDEO).unwrap();
    assert_eq!(
        (picture.width.round() as u32, picture.height.round() as u32),
        (182, 364)
    );
    assert_eq!((picture.x.round() as u32, picture.y.round() as u32), (229, 0));
}
