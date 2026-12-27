//! Presentation only: SDL supplies button labels; serialized input IDs stay positional.
use egui::{Context, Id};
use sdl3::gamepad::ButtonLabel;
use std::{collections::HashMap, sync::Arc};
type FaceLabels = [ButtonLabel; 4];

/// egui's default fonts lack the face symbols and direction arrows.
pub fn install_symbol_fallback(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();
    let name = "Unifont";
    fonts.font_data.insert(
        name.into(),
        egui::FontData::from_static(pocket_core::kernel::text::UNICODE_FALLBACK_FONT),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .push(name.into());
    ctx.set_fonts(fonts);
}

fn symbol(label: ButtonLabel, position: &'static str) -> &'static str {
    match label {
        ButtonLabel::A => "A",
        ButtonLabel::B => "B",
        ButtonLabel::X => "X",
        ButtonLabel::Y => "Y",
        ButtonLabel::Cross => "×",
        ButtonLabel::Circle => "○",
        ButtonLabel::Square => "□",
        ButtonLabel::Triangle => "△",
        ButtonLabel::Unknown => position,
    }
}

#[derive(Clone, Default)]
struct Labels {
    devices: Arc<HashMap<usize, FaceLabels>>,
    active: Option<usize>,
}
fn key() -> Id {
    Id::new("controller_button_labels")
}
pub fn replace(ctx: &Context, devices: impl Iterator<Item = (usize, FaceLabels)>) {
    ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<Labels>(key());
        state.devices = Arc::new(devices.collect());
        if !state
            .active
            .is_some_and(|id| state.devices.contains_key(&id))
        {
            state.active = if state.devices.len() == 1 {
                state.devices.keys().next().copied()
            } else {
                None
            };
        }
    });
}
pub fn activate(ctx: &Context, device: usize) {
    ctx.data_mut(|data| data.get_temp_mut_or_default::<Labels>(key()).active = Some(device));
}
pub fn text(ctx: &Context, template: &str) -> String {
    ctx.data(|data| {
        let state = data.get_temp::<Labels>(key()).unwrap_or_default();
        let labels = state.active.and_then(|id| state.devices.get(&id));
        let mut result = template.to_owned();
        for (index, (control, fallback)) in
            [("South", "↓"), ("East", "→"), ("West", "←"), ("North", "↑")]
                .iter()
                .enumerate()
        {
            let label = labels.map_or(*fallback, |l| symbol(l[index], fallback));
            result = result.replace(&format!("{{{control}}}"), label);
        }
        result
    })
}
pub fn button(ctx: &Context, control: &str, fallback: &str) -> String {
    if matches!(control, "South" | "East" | "West" | "North") {
        text(ctx, &format!("{{{control}}}"))
    } else {
        fallback.to_owned()
    }
}
pub fn grid(ctx: &Context, input: &pocket_library::stylus_grid::HostInput) -> String {
    use pocket_library::stylus_grid::HostInput;
    match input {
        HostInput::Keyboard(key) => format!("Key {key}"),
        HostInput::Controller(control) => button(ctx, control, control),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use ButtonLabel::*;

    #[test]
    fn launcher_font_covers_all_navigation_symbols() {
        let ctx = Context::default();
        install_symbol_fallback(&ctx);
        let _ = ctx.run(Default::default(), |ctx| {
            ctx.fonts(|f| assert!(f.has_glyphs(&egui::FontId::proportional(12.), "×○□△↓→←↑")));
        });
    }
    #[test]
    fn follows_active_device_and_forgets_disconnected_labels() {
        let ctx = Context::default();
        replace(
            &ctx,
            [(1, [B, A, Y, X]), (2, [Cross, Circle, Square, Triangle])].into_iter(),
        );
        activate(&ctx, 1);
        assert_eq!(
            grid(
                &ctx,
                &pocket_library::stylus_grid::HostInput::Controller("South".into())
            ),
            "B"
        );
        assert_eq!(
            grid(
                &ctx,
                &pocket_library::stylus_grid::HostInput::Keyboard("A".into())
            ),
            "Key A"
        );
        assert_eq!(text(&ctx, "{South} / {East}"), "B / A");
        activate(&ctx, 2);
        assert_eq!(text(&ctx, "{South} / {East}"), "× / ○");
        // Mapping updates refresh the same live device without a reconnect.
        replace(
            &ctx,
            [(2, [Triangle, Square, Unknown, Unknown])].into_iter(),
        );
        assert_eq!(text(&ctx, "{South} / {East}"), "△ / □");
        replace(&ctx, std::iter::empty());
        assert_eq!(text(&ctx, "{South}{East}{West}{North}"), "↓→←↑");
    }
}
