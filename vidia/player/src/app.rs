//! The window: the picture, a seek bar and the time.

use std::time::Duration;

use zelazo::{
    app::{App, Element, Key, Modifiers, Task, ViewCx, WindowRequest, WindowState},
    ir::{
        Align, Dimension, Edges, FlexDirection, Justify, LayoutStyle, MediaFit, Position, Size, Style,
        tokens::{color, typography},
    },
    widgets::{SliderLook, slider},
};

use crate::{
    clock::position_text,
    engine::{Engine, Event},
};

pub const VIDEO_SOURCE: &str = "video";
pub const BAR_HEIGHT: f32 = 36.0;

pub const ROOT: &str = "player";
/// The area around the picture.
pub const STAGE: &str = "stage";
pub const VIDEO: &str = "picture";
pub const SEEK_BAR: &str = "seek-bar";
pub const TIME: &str = "time";

const BLACK: &str = "#000000";
const BAR_FILL: &str = "#000000b0";
const PADDING: f32 = 14.0;
const SEEK_LOOK: SliderLook = SliderLook {
    fill: color::ACCENT,
    track: "#ffffff40",
    thumb: color::ACCENT,
    thumb_size: 12.0,
    track_height: 4.0,
};

const LONG_STEP: f64 = 10.0;
const SHORT_STEP: f64 = 1.0;
/// Units of layout of one notch of the wheel, as `WindowOptions::wheel_step` leaves it.
const WHEEL_NOTCH: f32 = 40.0;
const HIDE_AFTER: Duration = Duration::from_millis(2000);
const HIDE_TIMER: &str = "hide-bar";

#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    Engine(Event),
    SeekTo(f64),
    /// By this many steps, of a second with Ctrl held and of ten without.
    Step {
        steps: f64,
        short: bool,
    },
    Wheel {
        turned: f32,
        short: bool,
    },
    TogglePause,
    ToggleFullscreen,
    LeaveFullscreen,
    WindowChanged {
        fullscreen: bool,
    },
    PointerMoved,
    HideBar,
    Quit,
}

pub struct Player {
    /// `None` in tests of the view.
    engine: Option<Engine>,
    duration: f64,
    /// Of the picture on the screen, with square pixels.
    size: (u32, u32),
    position: f64,
    /// Number of the newest seek, older answers of the engine are ignored.
    seek: u64,
    paused: bool,
    ended: bool,
    fullscreen: bool,
    /// In full screen the bar shows only for a while after the pointer moved.
    bar_wanted: bool,
    /// The part of a notch turned so far.
    wheel: f32,
    failure: Option<String>,
}

impl Player {
    pub fn new(engine: Option<Engine>, duration: f64, size: (u32, u32)) -> Self {
        Self {
            engine,
            duration,
            size,
            position: 0.0,
            seek: 0,
            paused: false,
            ended: false,
            fullscreen: false,
            bar_wanted: false,
            wheel: 0.0,
            failure: None,
        }
    }

    pub fn engine(&self) -> Option<&Engine> {
        self.engine.as_ref()
    }

    fn hear(&mut self, event: Event) {
        match event {
            Event::Position { seek, seconds, size } if seek == self.seek => {
                self.position = seconds;
                self.size = size;
                // files that tell no length or a wrong one
                self.duration = self.duration.max(seconds);
            }
            Event::Ended { seek } if seek == self.seek => self.ended = true,
            Event::Position { .. } | Event::Ended { .. } => {}
            Event::Failed(message) => self.failure = Some(message),
        }
    }

    fn go_to(&mut self, seconds: f64) -> Task<Msg> {
        self.position = seconds.clamp(0.0, self.duration);
        self.ended = false;
        if let Some(engine) = &self.engine {
            self.seek = engine.seek(self.position);
        }
        self.show_bar()
    }

    fn step(&mut self, steps: f64, short: bool) -> Task<Msg> {
        let step = if short { SHORT_STEP } else { LONG_STEP };
        self.go_to(self.position + steps * step)
    }

    fn toggle_pause(&mut self) -> Task<Msg> {
        if self.ended {
            self.set_paused(false);
            return self.go_to(0.0);
        }
        self.set_paused(!self.paused);
        Task::none()
    }

    fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if let Some(engine) = &self.engine {
            engine.set_paused(paused);
        }
    }

    fn show_bar(&mut self) -> Task<Msg> {
        self.bar_wanted = true;
        Task::timer(HIDE_TIMER, HIDE_AFTER, Msg::HideBar)
    }

    /// Its frames do not tell the shape of their pixels, so they are stretched to the right size.
    fn picture(&self, cx: &ViewCx) -> Element<Msg> {
        let (width, height) = cx.window_size();
        let height = if self.fullscreen { height } else { height - BAR_HEIGHT };
        let [_, _, width, height] = MediaFit::Contain.place([0.0, 0.0, width, height.max(0.0)], self.size);
        Element::video(VIDEO, VIDEO_SOURCE)
            .named("Video")
            .layout(LayoutStyle {
                size: Size {
                    width: Dimension::Px(width),
                    height: Dimension::Px(height),
                },
                shrink: 0.0,
                ..LayoutStyle::default()
            })
            .style(Style::default().fit(MediaFit::Fill))
    }

    fn bar(&self, cx: &ViewCx) -> Element<Msg> {
        let text = position_text(self.position, self.duration);
        // as wide as the widest time, so that the bar does not move with the digits
        let widest: String = position_text(self.duration, self.duration)
            .chars()
            .map(|letter| if letter.is_ascii_digit() { '0' } else { letter })
            .collect();
        let estimate = widest.len() as f32 * 8.0;
        let time_width = cx.text_width(&widest, typography::BODY).unwrap_or(estimate).ceil() + 2.0;
        let track = (cx.window_size().0 - time_width - 3.0 * PADDING).max(1.0);
        Element::container("bar")
            .layout(LayoutStyle {
                direction: FlexDirection::Row,
                align_items: Align::Center,
                gap: PADDING,
                padding: Edges {
                    left: PADDING,
                    right: PADDING,
                    ..Edges::all(0.0)
                },
                size: Size {
                    width: Dimension::Percent(100.0),
                    height: Dimension::Px(BAR_HEIGHT),
                },
                shrink: 0.0,
                ..if self.fullscreen {
                    at_bottom()
                } else {
                    LayoutStyle::default()
                }
            })
            .style(Style {
                fill: Some(if self.fullscreen { BAR_FILL } else { BLACK }.into()),
                ..Style::default()
            })
            .child(
                slider(
                    SEEK_BAR,
                    "Position",
                    self.position,
                    0.0..=self.duration.max(f64::EPSILON),
                )
                .step(0.0)
                .width(track)
                .look(SEEK_LOOK)
                .on_change(Msg::SeekTo),
            )
            .child(
                Element::text(TIME, text)
                    .layout(LayoutStyle {
                        size: Size {
                            width: Dimension::Px(time_width),
                            height: Dimension::Auto,
                        },
                        shrink: 0.0,
                        ..LayoutStyle::default()
                    })
                    .style(Style {
                        foreground: Some("#ffffff".into()),
                        typography: Some(typography::BODY.into()),
                        ..Style::default()
                    }),
            )
    }
}

fn at_bottom() -> LayoutStyle {
    LayoutStyle {
        position: Position::Absolute,
        inset: Edges {
            top: None,
            right: Some(0.0),
            bottom: Some(0.0),
            left: Some(0.0),
        },
        ..LayoutStyle::default()
    }
}

fn shortcut(key: Key, modifiers: Modifiers) -> Option<Msg> {
    let step = |steps| {
        Some(Msg::Step {
            steps,
            short: modifiers.ctrl,
        })
    };
    match key {
        Key::Left => step(-1.0),
        Key::Right => step(1.0),
        Key::Space => Some(Msg::TogglePause),
        Key::Escape => Some(Msg::LeaveFullscreen),
        Key::Char('f' | 'F') if modifiers == Modifiers::NONE => Some(Msg::ToggleFullscreen),
        Key::Char('q' | 'Q') => Some(Msg::Quit),
        _ => None,
    }
}

impl App for Player {
    type Msg = Msg;

    fn update(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::Engine(event) => self.hear(event),
            Msg::SeekTo(seconds) => return self.go_to(seconds),
            Msg::Step { steps, short } => return self.step(steps, short),
            Msg::Wheel { turned, short } => {
                // away from the user goes on, as in mpv
                self.wheel -= turned / WHEEL_NOTCH;
                let notches = self.wheel.trunc();
                self.wheel -= notches;
                if notches != 0.0 {
                    return self.step(f64::from(notches), short);
                }
            }
            Msg::TogglePause => return self.toggle_pause(),
            Msg::ToggleFullscreen => return Task::window(WindowRequest::Fullscreen(!self.fullscreen)),
            Msg::LeaveFullscreen => return Task::window(WindowRequest::Fullscreen(false)),
            Msg::WindowChanged { fullscreen } => {
                self.fullscreen = fullscreen;
                self.bar_wanted = false;
            }
            Msg::PointerMoved => return self.show_bar(),
            Msg::HideBar => self.bar_wanted = false,
            Msg::Quit => return Task::quit(),
        }
        Task::none()
    }

    fn view(&self, cx: &ViewCx) -> Element<Msg> {
        let picture = Element::container(STAGE)
            .layout(LayoutStyle {
                grow: 1.0,
                basis: Dimension::Px(0.0),
                min_size: Size {
                    width: Dimension::Px(0.0),
                    height: Dimension::Px(0.0),
                },
                direction: FlexDirection::Row,
                align_items: Align::Center,
                justify: Justify::Center,
                ..LayoutStyle::default()
            })
            .on_double_press(Msg::ToggleFullscreen)
            .child(self.picture(cx));
        let root = Element::container(ROOT)
            .layout(LayoutStyle {
                direction: FlexDirection::Column,
                justify: Justify::End,
                size: Size {
                    width: Dimension::Percent(100.0),
                    height: Dimension::Percent(100.0),
                },
                ..LayoutStyle::default()
            })
            .style(Style {
                fill: Some(BLACK.into()),
                ..Style::default()
            })
            .on_shortcut(shortcut)
            .on_wheel(|wheel| {
                Some(Msg::Wheel {
                    turned: wheel.dy,
                    short: wheel.modifiers.ctrl,
                })
            })
            .on_pointer_move(|_| Some(Msg::PointerMoved))
            .child(picture);
        let root = match &self.failure {
            Some(message) => root.child(failure(message)),
            None => root,
        };
        if self.fullscreen && !self.bar_wanted {
            root
        } else {
            root.child(self.bar(cx))
        }
    }

    fn window_changed(&self, window: &WindowState) -> Option<Msg> {
        (window.fullscreen != self.fullscreen).then_some(Msg::WindowChanged {
            fullscreen: window.fullscreen,
        })
    }
}

fn failure(message: &str) -> Element<Msg> {
    Element::text("failure", message)
        .layout(LayoutStyle {
            margin: Edges::all(PADDING),
            shrink: 0.0,
            ..LayoutStyle::default()
        })
        .style(Style {
            foreground: Some(color::DANGER.into()),
            typography: Some(typography::BODY.into()),
            ..Style::default()
        })
}

#[cfg(test)]
mod tests;
