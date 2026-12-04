//! Ordered physical-pointer gestures, independent of guest emulation.
use eframe::egui::{self, Event, Pos2, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stroke {
    Down(u16, u16),
    Move(u16, u16),
    Up(u16, u16),
    RightDown(u16, u16),
    RightUp(u16, u16),
}

/// Some backends report a disappearing touch pointer without its mouse Up.
/// Complete that lifecycle before egui sees it, so virtual controls cannot
/// become pressed again merely when a mouse later moves over the window.
pub fn finish_missing_releases(ctx: &egui::Context, raw: &mut egui::RawInput) {
    let (mut down, mut position) = ctx.input(|i| {
        (
            [i.pointer.primary_down(), i.pointer.secondary_down()],
            i.pointer.latest_pos().or(i.pointer.press_origin()),
        )
    });
    let buttons = [egui::PointerButton::Primary, egui::PointerButton::Secondary];
    let release = |down: &mut [bool; 2], position: Option<Pos2>, events: &mut Vec<Event>| {
        if let Some(pos) = position {
            for (index, button) in buttons.into_iter().enumerate() {
                if std::mem::take(&mut down[index]) {
                    events.push(Event::PointerButton {
                        pos,
                        button,
                        pressed: false,
                        modifiers: raw.modifiers,
                    });
                }
            }
        }
    };
    let mut events = Vec::with_capacity(raw.events.len() + 2);
    for event in std::mem::take(&mut raw.events) {
        match &event {
            Event::PointerButton {
                pos,
                button,
                pressed,
                ..
            } => {
                if let Some(index) = buttons.iter().position(|b| b == button) {
                    down[index] = *pressed;
                    position = Some(*pos);
                }
            }
            Event::PointerMoved(pos) => position = Some(*pos),
            Event::PointerGone | Event::WindowFocused(false) => {
                release(&mut down, position, &mut events);
            }
            _ => {}
        }
        events.push(event);
    }
    if !raw.focused {
        release(&mut down, position, &mut events);
    }

    raw.events = events;
}

/// Do not infer transitions from the button state at the end of a frame:
/// touch taps can start and end in that frame, and PointerGone does not
/// clear egui's cached primary_down flag when an Up event is missing.
pub fn gestures(
    events: &[Event],
    down: &mut Option<(u16, u16)>,
    right: &mut Option<(u16, u16)>,
    hit_rect: Rect,
    focused: bool,
    map: impl Fn(Pos2) -> (u16, u16),
) -> Vec<Stroke> {
    let mut output = Vec::new();
    let release = |down: &mut Option<(u16, u16)>,
                   right: &mut Option<(u16, u16)>,
                   output: &mut Vec<Stroke>| {
        if let Some((x, y)) = down.take() {
            output.push(Stroke::Up(x, y));
        }
        if let Some((x, y)) = right.take() {
            output.push(Stroke::RightUp(x, y));
        }
    };
    if !focused {
        release(down, right, &mut output);
        return output;
    }
    let mut accepting = true;
    for event in events {
        match *event {
            Event::WindowFocused(value) => {
                accepting = value;
                if !value {
                    release(down, right, &mut output);
                }
            }
            Event::PointerGone => release(down, right, &mut output),
            Event::PointerButton {
                pos,
                button,
                pressed,
                ..
            } if matches!(
                button,
                egui::PointerButton::Primary | egui::PointerButton::Secondary
            ) =>
            {
                let secondary = button == egui::PointerButton::Secondary;
                let held = if secondary { &mut *right } else { &mut *down };
                let up = |x, y| {
                    if secondary {
                        Stroke::RightUp(x, y)
                    } else {
                        Stroke::Up(x, y)
                    }
                };
                if pressed && accepting {
                    if let Some((x, y)) = held.take() {
                        output.push(up(x, y));
                    }
                    if hit_rect.contains(pos) {
                        let (x, y) = map(pos);
                        *held = Some((x, y));
                        output.push(if secondary {
                            Stroke::RightDown(x, y)
                        } else {
                            Stroke::Down(x, y)
                        });
                    }
                } else if !pressed && held.is_some() {
                    let (x, y) = map(pos);
                    *held = None;
                    output.push(up(x, y));
                }
            }
            Event::PointerMoved(pos) if (down.is_some() || right.is_some()) && accepting => {
                let point = map(pos);
                if down.is_some_and(|p| p != point) || right.is_some_and(|p| p != point) {
                    if down.is_some() {
                        *down = Some(point);
                    }
                    if right.is_some() {
                        *right = Some(point);
                    }
                    output.push(Stroke::Move(point.0, point.1));
                }
            }
            _ => {}
        }
    }

    output
}

pub fn held_in(ctx: &egui::Context, rect: &Rect) -> bool {
    ctx.input(|input| {
        input.viewport().focused.unwrap_or(true)
            && input.pointer.latest_pos().is_some()
            && input.pointer.primary_down()
            && input
                .pointer
                .press_origin()
                .is_some_and(|origin| rect.contains(origin))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn right_button(x: f32, pressed: bool) -> Event {
        Event::PointerButton {
            pos: Pos2::new(x, 20.0),
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Default::default(),
        }
    }
    #[test]
    fn secondary_button_keeps_event_order_capture_and_primary_release_independent() {
        let (mut left, mut right) = (None, None);
        assert_eq!(
            gestures(
                &[
                    right_button(10.0, true),
                    button(12.0, true),
                    right_button(13.0, false),
                    Event::PointerMoved(Pos2::new(150.0, 20.0)),
                    button(150.0, false)
                ],
                &mut left,
                &mut right,
                hit(),
                true,
                map
            ),
            [
                Stroke::RightDown(10, 20),
                Stroke::Down(12, 20),
                Stroke::RightUp(13, 20),
                Stroke::Move(99, 20),
                Stroke::Up(99, 20)
            ]
        );
        assert_eq!((left, right), (None, None));
        assert!(gestures(
            &[right_button(-10.0, true), right_button(10.0, false)],
            &mut left,
            &mut right,
            hit(),
            true,
            map
        )
        .is_empty());
        gestures(
            &[right_button(20.0, true)],
            &mut left,
            &mut right,
            hit(),
            true,
            map,
        );
        assert_eq!(
            gestures(
                &[Event::PointerGone],
                &mut left,
                &mut right,
                hit(),
                true,
                map
            ),
            [Stroke::RightUp(20, 20)]
        );
        assert!(gestures(
            &[right_button(25.0, false)],
            &mut left,
            &mut right,
            hit(),
            true,
            map
        )
        .is_empty());
        gestures(
            &[right_button(30.0, true)],
            &mut left,
            &mut right,
            hit(),
            true,
            map,
        );
        assert_eq!(
            gestures(&[], &mut left, &mut right, hit(), false, map),
            [Stroke::RightUp(30, 20)]
        );
    }
    #[test]
    fn raw_secondary_release_clears_egui_state_on_focus_loss() {
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![right_button(10.0, true)],
                ..Default::default()
            },
            |_| {},
        );
        assert!(ctx.input(|i| i.pointer.secondary_down()));
        let mut raw = egui::RawInput {
            focused: false,
            events: vec![Event::WindowFocused(false)],
            ..Default::default()
        };
        finish_missing_releases(&ctx, &mut raw);
        assert_eq!(
            raw.events
                .iter()
                .filter(|e| matches!(
                    e,
                    Event::PointerButton {
                        button: egui::PointerButton::Secondary,
                        pressed: false,
                        ..
                    }
                ))
                .count(),
            1
        );
        let _ = ctx.run(raw, |_| {});
        assert!(!ctx.input(|i| i.pointer.secondary_down()));
    }
    fn button(x: f32, pressed: bool) -> Event {
        Event::PointerButton {
            pos: Pos2::new(x, 20.0),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        }
    }
    fn hit() -> Rect {
        Rect::from_min_max(Pos2::ZERO, Pos2::new(100.0, 100.0))
    }
    fn map(p: Pos2) -> (u16, u16) {
        (p.x.clamp(0.0, 99.0) as u16, p.y.clamp(0.0, 99.0) as u16)
    }
    #[test]
    fn completed_release_clears_egui_button_and_prevents_a_ghost_press_after_touch() {
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![button(10.0, true)],
                ..Default::default()
            },
            |_| {},
        );
        let mut raw = egui::RawInput {
            events: vec![Event::PointerGone],
            ..Default::default()
        };
        finish_missing_releases(&ctx, &mut raw);
        assert_eq!(raw.events.len(), 2);
        let _ = ctx.run(raw, |_| {});
        assert!(!ctx.input(|i| i.pointer.primary_down()));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![Event::PointerMoved(Pos2::new(10.0, 20.0))],
                ..Default::default()
            },
            |_| {},
        );
        assert!(!held_in(&ctx, &hit()));
    }
    #[test]
    fn short_touch_tap_preserves_down_and_up_in_one_frame() {
        let mut down = None;
        assert_eq!(
            gestures(
                &[button(10.0, true), button(10.0, false), Event::PointerGone],
                &mut down,
                &mut None,
                hit(),
                true,
                map
            ),
            [Stroke::Down(10, 20), Stroke::Up(10, 20)]
        );
        assert_eq!(down, None);
    }
    #[test]
    fn missing_button_up_is_released_on_pointer_gone_and_next_touch_starts_fresh() {
        let mut down = None;
        assert_eq!(
            gestures(
                &[button(10.0, true)],
                &mut down,
                &mut None,
                hit(),
                true,
                map
            ),
            [Stroke::Down(10, 20)]
        );
        assert_eq!(
            gestures(
                &[Event::PointerGone],
                &mut down,
                &mut None,
                hit(),
                true,
                map
            ),
            [Stroke::Up(10, 20)]
        );
        assert!(gestures(
            &[Event::PointerMoved(Pos2::new(12.0, 20.0))],
            &mut down,
            &mut None,
            hit(),
            true,
            map
        )
        .is_empty());
        assert_eq!(
            gestures(
                &[button(15.0, true)],
                &mut down,
                &mut None,
                hit(),
                true,
                map
            ),
            [Stroke::Down(15, 20)]
        );
    }
    #[test]
    fn drag_keeps_capture_until_release_and_focus_loss_lifts_once() {
        let mut down = None;
        assert_eq!(
            gestures(
                &[button(-10.0, true)],
                &mut down,
                &mut None,
                hit(),
                true,
                map
            ),
            []
        );
        gestures(
            &[button(10.0, true)],
            &mut down,
            &mut None,
            hit(),
            true,
            map,
        );
        assert_eq!(
            gestures(
                &[
                    Event::PointerMoved(Pos2::new(110.0, 20.0)),
                    button(110.0, false)
                ],
                &mut down,
                &mut None,
                hit(),
                true,
                map
            ),
            [Stroke::Move(99, 20), Stroke::Up(99, 20)]
        );
        gestures(
            &[button(10.0, true)],
            &mut down,
            &mut None,
            hit(),
            true,
            map,
        );
        assert_eq!(
            gestures(&[], &mut down, &mut None, hit(), false, map),
            [Stroke::Up(10, 20)]
        );
        assert!(gestures(&[], &mut down, &mut None, hit(), false, map).is_empty());
    }
    #[test]
    fn egui_pointer_gone_must_not_keep_a_virtual_button_held() {
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![
                    Event::PointerMoved(Pos2::new(10.0, 20.0)),
                    button(10.0, true),
                ],
                ..Default::default()
            },
            |_| {},
        );
        assert!(held_in(&ctx, &hit()));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![Event::PointerGone],
                ..Default::default()
            },
            |_| {},
        );
        assert!(ctx.input(|i| i.pointer.primary_down())); // reproduces the stale state
        assert!(!held_in(&ctx, &hit()));
    }
}
