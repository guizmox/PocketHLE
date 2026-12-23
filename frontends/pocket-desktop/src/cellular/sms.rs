use pocket_core::kernel::sms::{Message, Operation, Outcome};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, Sender, TryRecvError},
    Arc, Mutex,
};
use std::time::Duration;

pub(super) type Transport = Box<dyn FnOnce(Message, &AtomicBool) -> bool + Send>;

#[derive(Debug, Default)]
pub(crate) struct Prompts {
    slot: Mutex<Option<Prompt>>,
    context: Mutex<Option<egui::Context>>,
}

struct Prompt {
    message: Message,
    active: Arc<AtomicBool>,
    result: Sender<Outcome>,
    transport: Transport,
}

impl std::fmt::Debug for Prompt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmsPrompt").finish_non_exhaustive()
    }
}

struct Pending {
    active: Arc<AtomicBool>,
    result: Receiver<Outcome>,
}

impl Operation for Pending {
    fn poll(&mut self) -> Option<Outcome> {
        match self.result.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Outcome::Failed),
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

impl Prompts {
    pub(super) fn submit(
        &self,
        message: Message,
        transport: Transport,
    ) -> Option<Box<dyn Operation>> {
        let mut slot = self.slot.lock().ok()?;
        if slot
            .as_ref()
            .is_some_and(|p| p.active.load(Ordering::Acquire))
        {
            return None;
        }
        let active = Arc::new(AtomicBool::new(true));
        let (reply, result) = mpsc::channel();
        *slot = Some(Prompt {
            message,
            active: active.clone(),
            result: reply,
            transport,
        });
        drop(slot);
        if let Ok(context) = self.context.lock() {
            if let Some(context) = context.as_ref() {
                context.request_repaint();
            }
        }
        Some(Box::new(Pending { active, result }))
    }

    pub(crate) fn show(&self, ctx: &egui::Context) -> bool {
        if let Ok(mut context) = self.context.lock() {
            if context.is_none() {
                *context = Some(ctx.clone());
            }
        }
        let Ok(mut slot) = self.slot.lock() else {
            return false;
        };
        if slot
            .as_ref()
            .is_some_and(|p| !p.active.load(Ordering::Acquire))
        {
            *slot = None;
        }
        let Some(prompt) = slot.as_ref() else {
            return false;
        };
        // Refresh while the prompt is visible so a terminated guest takes it down.
        ctx.request_repaint_after(Duration::from_millis(100));
        crate::controller_ui::claim_modal_input(ctx);
        egui::CentralPanel::default().show(ctx, |_| {});
        let mut cancel = ctx.input(|input| input.key_pressed(egui::Key::Escape));
        let mut send = false;
        egui::Window::new("PocketHLE-Reborn · Send SMS")
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.set_max_width((ctx.screen_rect().width() - 48.0).clamp(150.0, 400.0));
                ui.label(format!("To  {}", prompt.message.number));
                egui::ScrollArea::vertical()
                    .max_height(120.0)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(prompt.message.text.as_str()).wrap(true));
                    });
                ui.label("Your carrier may charge for sending this SMS.");
                ui.horizontal(|ui| {
                    cancel |= ui.button("Cancel").clicked();
                    send = ui.button("Send SMS").clicked();
                });
            });
        if cancel || send {
            if let Some(prompt) = slot.take() {
                if cancel {
                    let _ = prompt.result.send(Outcome::Cancelled);
                } else {
                    // Spawn only after an affirmative click. Dropping the
                    // prompt's result sender also handles spawn failure.
                    let _ = std::thread::Builder::new()
                        .name("wwan-sms".into())
                        .spawn(move || {
                            if prompt.active.load(Ordering::Acquire) {
                                let sent = (prompt.transport)(prompt.message, &prompt.active);
                                let _ = prompt.result.send(if sent {
                                    Outcome::Submitted
                                } else {
                                    Outcome::Failed
                                });
                            }
                        });
                }
            }
            ctx.request_repaint();
        }
        true
    }
}
