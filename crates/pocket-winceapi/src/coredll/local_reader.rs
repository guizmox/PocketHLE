//! Offline reader for local help files on devices without an HTML association.
//! The document is passive. Never dispatch its links as shell commands.
use super::*;
use pocket_kernel::{
    framebuffer::pack_rgb565,
    local_document::{Document, Navigation, View},
    text, Framebuffer,
};
use quick_xml::{events::Event, Reader};

const BAR: i32 = 24;
const LINE: i32 = 16;
const BLUE: u16 = 0x0255;

fn relative(base: &str, url: &str) -> Option<String> {
    let url = url.split(['#', '?']).next()?.trim();
    if url.is_empty() || url.len() > 1024 {
        return None;
    }
    let mut bytes = url.bytes();
    let mut decoded = Vec::new();
    while let Some(b) = bytes.next() {
        decoded.push(if b == b'%' {
            let hi = (bytes.next()? as char).to_digit(16)?;
            let lo = (bytes.next()? as char).to_digit(16)?;
            (hi * 16 + lo) as u8
        } else {
            b
        });
    }
    let path = String::from_utf8(decoded).ok()?;
    if path.starts_with(['/', '\\']) || path.contains(':') || path.chars().any(char::is_control) {
        return None;
    }
    let mut parts: Vec<_> = base.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    parts.pop();
    for piece in path.split(['/', '\\']) {
        match piece {
            "" | "." => (),
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(piece),
        }
    }
    let result = format!("\\{}", parts.join("\\"));
    (result.len() <= 4096).then_some(result)
}

fn label(frame: &mut Framebuffer, x: i32, y: i32, s: &str, color: u16) -> i32 {
    let layout = text::layout(None, &s.encode_utf16().collect::<Vec<_>>());
    let clip = [0, 0, frame.width as i32, frame.height as i32];
    layout.draw(&mut Surface::Screen(frame), x, y, color, clip);
    layout.width
}

struct Page {
    view: View,
    x: i32,
    y: i32,
    link: Option<String>,
    image_budget: usize,
}
impl Page {
    fn newline(&mut self) {
        if self.x > 5 {
            self.y += LINE;
            self.x = 5;
        }
    }
    fn words(&mut self, value: &str) {
        let w = self.view.frame.width as i32;
        for word in value.split_whitespace() {
            let units: Vec<_> = word.encode_utf16().take(512).collect();
            let layout = text::layout(None, &units);
            if self.x + layout.width > w - 4 {
                self.newline();
            }
            if self.y + LINE > 0 && self.y < self.view.frame.height as i32 - BAR {
                let clip = [0, 0, w, self.view.frame.height as i32 - BAR];
                let color = if let Some(path) = &self.link {
                    self.view.links.push((
                        [self.x, self.y, self.x + layout.width + 3, self.y + LINE],
                        path.clone(),
                    ));
                    BLUE
                } else {
                    0
                };
                layout.draw(
                    &mut Surface::Screen(&mut self.view.frame),
                    self.x,
                    self.y,
                    color,
                    clip,
                );
            }
            self.x += layout.width + 3;
        }
    }

    fn image(&mut self, kernel: &mut KernelState, path: &str) {
        if self.image_budget == 0 {
            return;
        }
        self.image_budget -= 1;
        let Ok(bytes) = kernel.vfs.read_file_bytes(path, 2 * 1024 * 1024) else {
            return;
        };
        let Ok(format) = image::guess_format(&bytes) else {
            return;
        };
        let mut reader = image::io::Reader::with_format(std::io::Cursor::new(bytes), format);
        let mut limits = image::io::Limits::default();
        limits.max_image_width = Some(2048);
        limits.max_image_height = Some(2048);
        limits.max_alloc = Some(16 * 1024 * 1024);
        reader.limits(limits);
        let Ok(img) = reader.decode() else {
            return;
        };
        self.newline();
        let frame = &mut self.view.frame;
        let width = frame.width.saturating_sub(10).max(1);
        let img = if img.width() > width {
            img.thumbnail(width, 2048)
        } else {
            img
        };
        let left = (frame.width as i32 - img.width() as i32) / 2;
        if self.y < frame.height as i32 - BAR && self.y + img.height() as i32 > 0 {
            for (x, y, p) in img.to_rgb8().enumerate_pixels() {
                frame.put_pixel(
                    left + x as i32,
                    self.y + y as i32,
                    pack_rgb565(p[0], p[1], p[2]),
                );
            }
        }
        self.y += img.height() as i32 + 4;
    }
}

fn render(kernel: &mut KernelState, path: &str, scroll: i32) -> Result<View, u32> {
    let bytes = kernel.vfs.read_file_bytes(path, 256 * 1024)?;
    let source = String::from_utf8(bytes)
        .unwrap_or_else(|e| e.as_bytes().iter().copied().map(char::from).collect());
    let (w, h) = (kernel.framebuffer.width, kernel.framebuffer.height);
    if w < 96 || h < 64 {
        return Err(1155);
    }
    let mut frame = Framebuffer::new(w, h);
    frame.fill(0xffff);
    let mut page = Page {
        view: View {
            frame,
            links: Vec::new(),
            max_scroll: 0,
        },
        x: 5,
        y: 4 - scroll.clamp(0, 16_000_000),
        link: None,
        image_budget: 16,
    };
    let mut reader = Reader::from_str(&source);
    reader.config_mut().check_end_names = false;
    reader.config_mut().allow_unmatched_ends = true;
    reader.config_mut().allow_dangling_amp = true;
    let mut skip = None;
    let mut pending = String::new();
    loop {
        let event = reader.read_event().map_err(|_| 13u32)?;
        match event {
            Event::Text(t) if skip.is_none() => {
                pending.push_str(&t.decode().map_err(|_| 13u32)?);
                continue;
            }
            Event::GeneralRef(r) if skip.is_none() => {
                let name = r.decode().map_err(|_| 13u32)?;
                let entity = format!("&{name};");
                match name.as_ref() {
                    "nbsp" => pending.push(' '),
                    "reg" => pending.push('®'),
                    "copy" => pending.push('©'),
                    _ => pending.push_str(
                        &quick_xml::escape::unescape(&entity)
                            .unwrap_or_else(|_| entity.as_str().into()),
                    ),
                }
                continue;
            }
            _ => {}
        }
        page.words(&pending);
        pending.clear();
        match event {
            Event::Start(ref tag) | Event::Empty(ref tag) if skip.is_none() => {
                let name = String::from_utf8_lossy(tag.name().as_ref()).to_ascii_lowercase();
                let attr = |key: &[u8]| {
                    tag.html_attributes()
                        .flatten()
                        .find(|a| a.key.as_ref().eq_ignore_ascii_case(key))
                        .and_then(|a| relative(path, std::str::from_utf8(&a.value).ok()?))
                };
                match name.as_str() {
                    "head" | "script" | "style" if matches!(event, Event::Start(_)) => {
                        skip = Some(name)
                    }
                    "a" => {
                        page.link = attr(b"href").filter(|p| {
                            matches!(
                                p.rsplit_once('.')
                                    .map(|(_, e)| e.to_ascii_lowercase())
                                    .as_deref(),
                                Some("htm" | "html")
                            )
                        })
                    }
                    "img" => {
                        if let Some(src) = attr(b"src") {
                            page.image(kernel, &src);
                        }
                    }
                    "br" | "p" | "li" | "tr" | "div" | "h1" | "h2" | "h3" => page.newline(),
                    _ => {}
                }
            }
            Event::End(tag) => {
                let name = String::from_utf8_lossy(tag.name().as_ref()).to_ascii_lowercase();
                if skip.as_ref() == Some(&name) {
                    skip = None;
                }
                if name == "a" {
                    page.link = None;
                }
                if matches!(
                    name.as_str(),
                    "p" | "li" | "tr" | "div" | "h1" | "h2" | "h3"
                ) {
                    page.newline();
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let y = h as i32 - BAR;
    page.view.max_scroll = (page.y + scroll.clamp(0, 16_000_000) + LINE - y).max(0);
    let frame = &mut page.view.frame;
    frame.fill_rect(0, y, w as i32, BAR, BLUE);
    for (i, s) in ["Back", "Up", "Down", "Close"].iter().enumerate() {
        label(frame, i as i32 * w as i32 / 4 + 4, y + 5, s, 0xffff);
    }
    Ok(page.view)
}

pub(super) fn open(
    ctx: &mut CallCtx<'_>,
    owner: (usize, u32, u32),
    path: String,
) -> Result<(), u32> {
    let path = ctx.kernel.vfs.full_guest_path(&path);
    let view = render(ctx.kernel, &path, 0)?;
    ctx.kernel.local_document = Some(Box::new(Document {
        navigation: Navigation {
            owner,
            path,
            scroll: 0,
            history: Vec::new(),
        },
        view: Some(view),
    }));
    ctx.kernel.invalidate_presentation();
    Ok(())
}

pub(super) fn pump(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let owner = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    let Some(mut doc) = ctx.kernel.local_document.take() else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let nav = &mut doc.navigation;
    if nav.owner != owner {
        ctx.kernel.local_document = Some(doc);
        set_thread_error(ctx, 170);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let h = ctx.kernel.framebuffer.height as i32;
    let w = ctx.kernel.framebuffer.width as i32;
    if doc
        .view
        .as_ref()
        .is_none_or(|v| v.frame.width as i32 != w || v.frame.height as i32 != h)
    {
        doc.view = render(ctx.kernel, &nav.path, nav.scroll).ok();
        ctx.kernel.invalidate_presentation();
    }
    let Some(view) = doc.view.as_mut() else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    while let Some(event) = take_pending_input(ctx) {
        update_key_state(ctx, event);
        let mut target = None;
        let key = match event {
            InputEvent::PointerUp { x, y } if i32::from(y) >= h - BAR => {
                [8, 33, 34, 27][(i32::from(x) * 4 / w).clamp(0, 3) as usize]
            }
            InputEvent::PointerUp { x, y } => {
                target = view
                    .links
                    .iter()
                    .find(|(r, _)| {
                        (r[0]..r[2]).contains(&i32::from(x)) && (r[1]..r[3]).contains(&i32::from(y))
                    })
                    .map(|(_, path)| path.clone());
                0
            }
            InputEvent::KeyDown { vk } => vk,
            _ => continue,
        };
        let step = h - BAR - LINE;
        let (path, scroll) = match key {
            27 => {
                ctx.kernel.invalidate_presentation();
                return Ok(DispatchOutcome::ReturnedR0(1));
            }
            8 | 37 => match nav.history.last() {
                Some(previous) => previous.clone(),
                None => continue,
            },
            33 | 38 => (nav.path.clone(), nav.scroll.saturating_sub(step).max(0)),
            34 | 40 => (
                nav.path.clone(),
                nav.scroll.saturating_add(step).min(view.max_scroll),
            ),
            _ => match target {
                Some(path) => (path, 0),
                None => continue,
            },
        };
        if path == nav.path && scroll == nav.scroll {
            continue;
        }
        if let Ok(next) = render(ctx.kernel, &path, scroll) {
            if matches!(key, 8 | 37) {
                nav.history.pop();
            } else if path != nav.path {
                if nav.history.len() >= 32 {
                    nav.history.remove(0);
                }
                nav.history.push((nav.path.clone(), nav.scroll));
            }
            nav.path = path;
            nav.scroll = scroll;
            *view = next;
            ctx.kernel.invalidate_presentation();
        }
    }
    ctx.kernel.local_document = Some(doc);
    let until = std::time::Instant::now() + std::time::Duration::from_millis(16);
    Ok(wait_display_until(ctx, until)?.unwrap_or(DispatchOutcome::JumpTo(ctx.thunk.thunk_va)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relative_urls_allow_local_navigation_only() {
        let base = r"\Help\Pages\contents.htm";
        assert_eq!(
            relative(base, "../User%20Guide.htm#top").as_deref(),
            Some(r"\Help\User Guide.htm")
        );
        for bad in [
            "../../../outside.htm",
            "https://example.org",
            "file:///root",
            "%2fhost",
            "%00",
            "bad%",
        ] {
            assert!(relative(base, bad).is_none());
        }
    }

    #[test]
    fn links_history_and_close_preserve_the_underlying_screen() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("start.htm"),r#"<head><title>Hidden</title></head><body><a href="part%202.htm">Read now</a><script>hidden</script></body>"#).unwrap();
        std::fs::write(root.path().join("part 2.htm"), "<p>Hello</p>".repeat(100)).unwrap();
        let mut kernel = super::super::tests::fresh_kernel();
        kernel.vfs.mount_read_only(r"\Help", root.path());
        let before = kernel.framebuffer.cpu().unwrap().pixels.clone();
        let mut cpu = pocket_cpu::stub::StubCpu::new();
        let thunk = super::super::tests::dummy_thunk();
        let mut ctx = CallCtx {
            kernel: &mut kernel,
            cpu: &mut cpu,
            thunk: &thunk,
        };
        let owner = (
            ctx.kernel.current_thread,
            thunk.thunk_va,
            ctx.cpu.read_reg(ArmReg::Sp).unwrap(),
        );
        open(&mut ctx, owner, r"\Help\start.htm".to_owned()).unwrap();
        let mut send = |event| {
            ctx.kernel.pending_input.push_back(event);
            pump(&mut ctx).unwrap();
            ctx.kernel
                .local_document
                .as_ref()
                .map(|d| (d.navigation.path.clone(), d.navigation.scroll))
        };
        assert_eq!(
            send(InputEvent::PointerUp { x: 7, y: 6 }),
            Some((r"\Help\part 2.htm".into(), 0))
        );
        assert!(send(InputEvent::KeyDown { vk: 40 }).unwrap().1 > 0);
        assert_eq!(
            send(InputEvent::KeyDown { vk: 8 }),
            Some((r"\Help\start.htm".into(), 0))
        );
        assert_eq!(send(InputEvent::KeyDown { vk: 27 }), None);
        assert!(ctx.kernel.vfs.open_handles().is_empty());
        assert_eq!(ctx.kernel.framebuffer.cpu().unwrap().pixels, before);
    }
}
