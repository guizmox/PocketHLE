//! Synchronous, single-button Forms dialogs. Keep the IL call suspended until
//! the user acknowledges the last page or the host requests shutdown.
use crate::host::{CaptureRequest, Poll};
use pocket_kernel::{gdi::Surface, text::layout, Framebuffer, InputEvent};

pub(crate) fn show(
    size: (u32, u32),
    message: &str,
    mut poll: impl FnMut(&mut Vec<InputEvent>, &mut Vec<CaptureRequest>) -> Poll,
    mut present: impl FnMut(&Framebuffer),
) -> bool {
    let (w, h) = (size.0 as i32, size.1 as i32);
    let mut frame = Framebuffer::new(size.0, size.1);
    let left = (w - 72) / 2;
    let top = h - 36;
    let mut lines = Vec::new();
    for line in message.split('\n') {
        let units = line
            .trim_end_matches('\r')
            .encode_utf16()
            .collect::<Vec<_>>();
        let run = layout(None, &units);
        if run.width <= w - 20 || units.is_empty() {
            lines.push(run);
            continue;
        }
        // Break at UTF-16 boundaries using cumulative glyph advances. Measuring
        // every remaining suffix would make long messages quadratic.
        let mut first = 0;
        let mut start_x = 0;
        for (i, &advance) in run.advances.iter().enumerate() {
            if i > first && advance - start_x > w - 20 && !(0xdc00..=0xdfff).contains(&units[i]) {
                lines.push(layout(None, &units[first..i]));
                first = i;
                start_x = run.advances[i - 1];
            }
        }
        lines.push(layout(None, &units[first..]));
    }
    let height = layout(None, &[65]).height.max(12) + 2;
    let mut pages = lines
        .chunks(((top - 12) / height).max(1) as usize)
        .peekable();
    let mut events = Vec::new();
    let mut captures = Vec::new();
    while let Some(page) = pages.next() {
        frame.fill(0xffff);
        frame.fill_rect(0, 0, w, 4, 0x2457);
        for (i, line) in page.iter().enumerate() {
            line.draw(
                &mut Surface::Screen(&mut frame),
                10,
                8 + i as i32 * height,
                0,
                [0, 0, w, top],
            );
        }
        frame.fill_rect(left, top, 72, 28, 0x2457);
        let label = if pages.peek().is_some() { "Next" } else { "OK" };
        let label = layout(None, &label.encode_utf16().collect::<Vec<_>>());
        label.draw(
            &mut Surface::Screen(&mut frame),
            (w - label.width) / 2,
            top + (28 - label.height) / 2,
            0xffff,
            [0, 0, w, h],
        );
        frame.mark_dirty();
        frame.presentation_stats.record_present();
        present(&frame);
        loop {
            if !matches!(poll(&mut events, &mut captures), Poll::Continue) {
                return false;
            }
            // A checkpoint cannot be taken in the middle of a managed call.
            captures.clear();
            let accepted = events.iter().any(|event| match *event {
                InputEvent::KeyDown { vk: 13 | 27 | 32 }
                | InputEvent::Text {
                    character: '\r' | '\n',
                } => true,
                InputEvent::PointerUp { x, y } => {
                    (left..left + 72).contains(&i32::from(x))
                        && (top..top + 28).contains(&i32::from(y))
                }
                _ => false,
            });
            events.clear();
            if accepted {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modal_input_requires_acknowledgment_and_honors_shutdown() {
        for (width, height) in [(240, 320), (320, 240)] {
            let mut polls = 0;
            let mut frames = 0;
            assert!(show(
                (width, height),
                "Hello",
                |events, _| {
                    polls += 1;
                    match polls {
                        1 => events.push(InputEvent::PointerUp { x: 3, y: 3 }),
                        2 => events.push(InputEvent::PointerUp {
                            x: width as u16 / 2,
                            y: height as u16 - 20,
                        }),
                        _ => return Poll::Stop,
                    }
                    Poll::Continue
                },
                |_| frames += 1
            ));
            assert_eq!((frames, polls), (1, 2));
            assert!(!show((width, height), "Wait", |_, _| Poll::Discard, |_| {}));
        }
    }
    #[test]
    fn long_unicode_prompts_require_each_page() {
        let mut pages = 0;
        assert!(show(
            (120, 100),
            &"ab😀".repeat(90),
            |events, _| {
                events.push(InputEvent::KeyDown { vk: 13 });
                Poll::Continue
            },
            |_| pages += 1
        ));
        assert!(pages > 1);
    }
}
