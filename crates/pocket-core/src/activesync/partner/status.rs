//! Desktop status channel used by the ROM's replication UI, separate
//! from the control and RAPI streams. Only the guest creates windows.
use super::*;
use std::sync::Mutex;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Syncing,
    Current,
    Failed,
}

#[derive(Default)]
struct State {
    phase: Phase,
    requested: bool,
}

#[derive(Default)]
pub(in crate::activesync) struct Ui(Mutex<State>);

impl Ui {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(in crate::activesync) fn take_request(&self) -> bool {
        let mut state = self.state();
        if !std::mem::take(&mut state.requested) {
            return false;
        }
        // Never expose the previous result while the worker starts a new merge.
        state.phase = Phase::Syncing;
        true
    }

    pub(in crate::activesync) fn begin(&self) -> Exchange<'_> {
        self.state().phase = Phase::Syncing;
        Exchange(self)
    }
}
pub(in crate::activesync) struct Exchange<'a>(&'a Ui);
impl Exchange<'_> {
    pub(in crate::activesync) fn complete(self, clean: bool) {
        if clean {
            self.0.state().phase = Phase::Current;
        }
    }
}
impl Drop for Exchange<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        if state.phase == Phase::Syncing {
            state.phase = Phase::Failed;
        }
    }
}

pub(super) struct Channel {
    listener: Server,
    ui: Arc<Ui>,
    opened: bool,
    peer: Option<Stream>,
    sent: Phase,
    ready: bool,
    current: Vec<u16>,
}

impl Channel {
    pub(super) fn new(
        link: &Link,
        ui: Arc<Ui>,
        state: &KernelState,
        cpu: &mut dyn pocket_cpu::Cpu,
    ) -> Result<Self> {
        // Legacy repllog compares the status with its localized STRINGTABLE
        // entry (64 WCHAR buffer). Later agents recognize a protocol token.
        let current = if state.is_ce2_or_3_image() {
            use crate::pe::ResourceKey::Id;
            const UP_TO_DATE: u32 = 2053;
            let block = state
                .resources
                .iter()
                .find(|e| e.ty == Id(6) && e.name == Id(UP_TO_DATE / 16 + 1));
            block
                .filter(|e| e.size <= 65536)
                .and_then(|e| {
                    let address = state.image_base.checked_add(e.data_rva)?;
                    cpu.read_mem(address, e.size).ok()
                })
                .map(|bytes| pocket_winceapi::coredll::decode_resource_string(&bytes, UP_TO_DATE))
                .filter(|text| !text.is_empty() && text.len() < 64)
        } else {
            None
        }
        .unwrap_or_else(|| "$UPTODATE$".encode_utf16().collect());
        let listener = link
            .listen(SocketAddrV4::new(HOST, 999), 1)
            .map_err(|e| anyhow::anyhow!("Status listener: {e}"))?;
        Ok(Self {
            listener,
            ui,
            opened: false,
            peer: None,
            sent: Phase::Idle,
            ready: false,
            current,
        })
    }
    pub(super) fn poll(&mut self, state: &mut KernelState) -> Result<bool> {
        if !self.opened && self.ui.state().phase != Phase::Idle {
            // Same activation request as a second invocation of repllog.
            if let Some(hwnd) = service_window(state, "ReplLog") {
                state.posted_messages.push_back((hwnd, 0x400 + 113, 1, 0));
                self.opened = true;
            }
        }
        if self.peer.is_none() {
            match self.listener.accept() {
                Ok(stream) => {
                    self.peer = Some(stream);
                    self.ready = false;
                    self.sent = Phase::Idle;
                }
                Err(WOULD_BLOCK) => return Ok(false),
                Err(e) => bail!("Status accept: {e}"),
            }
        }
        let peer = self.peer.as_ref().context("Missing UI stream")?;
        let mut command = [0; 4];
        match peer.read(&mut command, true) {
            Ok(0) => {
                self.peer = None;
                return Ok(false);
            }
            Ok(4) => {
                ensure!(
                    peer.read(&mut command, false) == Ok(4),
                    "Short status command"
                );
                match u32::from_le_bytes(command) {
                    0 => return Ok(true),
                    // The initial status request follows WM_INITDIALOG.
                    1 => {
                        self.ready = true;
                        self.sent = Phase::Idle;
                    }
                    2 => {
                        self.ui.state().requested = true;
                        self.sent = Phase::Idle;
                    }
                    _ => {}
                }
            }
            Ok(_) | Err(WOULD_BLOCK) => {}
            Err(e) => bail!("Status read: {e}"),
        }
        if !self.ready {
            return Ok(false);
        }
        let phase = {
            let state = self.ui.state();
            if state.requested {
                return Ok(false);
            }
            state.phase
        };
        if phase != self.sent {
            let data = packet(phase, &self.current);
            ensure!(peer.write(&data) == Ok(data.len()), "Status write failed");
            self.sent = phase;
        }
        Ok(false)
    }
}

fn packet(phase: Phase, current: &[u16]) -> Vec<u8> {
    // High word = command, low word = payload size in bytes.
    const END_SYNC: u32 = 91 << 16;
    match phase {
        Phase::Idle => Vec::new(),
        Phase::Syncing => words(&[90 << 16]),
        Phase::Current => {
            // repllog chooses the label when it reads the status text.
            // End the busy state first, otherwise it keeps "synchronizing".
            let header = (1 << 16) | ((current.len() + 1) * 2) as u32;
            let mut data = words(&[END_SYNC, header]);
            data.extend(
                current
                    .iter()
                    .copied()
                    .chain([0])
                    .flat_map(u16::to_le_bytes),
            );
            data
        }
        // Report the error before the optional disconnect on completion.
        Phase::Failed => {
            let mut data = words(&[(10 << 16) | 2]);
            data.extend_from_slice(&0u16.to_le_bytes());
            data.extend_from_slice(&END_SYNC.to_le_bytes());
            data
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_sync_activates_the_guest_dialog_once_when_its_window_is_ready() -> Result<()> {
        let mut agent = crate::snapshot::tests::fixture(0);
        let state = &mut agent.process.as_mut().unwrap().state;
        let ui = Arc::new(Ui::default());
        let link = Link::default();
        let mut channel = Channel::new(&link, ui.clone(), state, agent.cpu.as_mut())?;
        ui.begin().complete(true);
        channel.poll(state)?;
        assert!(!channel.opened);
        state.window_classes.insert(1, "#32770".into());
        state.window_procs.insert(1, 123);
        state.window_classes.insert(42, "REPLLOG".into());
        channel.poll(state)?;
        assert!(!channel.opened);
        state.window_procs.insert(42, 456);
        state.window_classes.insert(43, "ReplLog".into());
        state.window_procs.insert(43, 789);
        channel.poll(state)?;
        assert!(!channel.opened);
        state.window_classes.insert(43, "RapiSrv".into());
        assert_eq!(service_window(state, "RapiSrv"), Some(43));
        channel.poll(state)?;
        channel.poll(state)?;
        assert_eq!(
            state.posted_messages.pop_front(),
            Some((42, 0x400 + 113, 1, 0))
        );
        assert!(state.posted_messages.is_empty());
        Ok(())
    }

    #[test]
    fn guest_request_cannot_replay_previous_success() {
        let ui = Ui::default();
        ui.begin().complete(true);
        ui.state().requested = true;
        assert!(ui.take_request());
        assert!(ui.state().phase == Phase::Syncing);
        assert!(!ui.take_request());
        drop(ui.begin());
        assert!(ui.state().phase == Phase::Failed);
    }

    #[test]
    fn only_a_clean_exchange_reports_current() {
        let ui = Ui::default();
        for outcome in [None, Some(false), Some(true)] {
            {
                let exchange = ui.begin();
                assert!(ui.state().phase == Phase::Syncing);
                if let Some(clean) = outcome {
                    exchange.complete(clean);
                }
            }
            let packet = packet(
                ui.state().phase,
                &"$UPTODATE$".encode_utf16().collect::<Vec<_>>(),
            );
            if outcome == Some(true) {
                assert_eq!(&packet[..8], &[0, 0, 91, 0, 22, 0, 1, 0]);
                assert_eq!(packet.len(), 30);
            } else {
                assert_eq!(packet, [2, 0, 10, 0, 0, 0, 0, 0, 91, 0]);
            }
        }
    }

    #[test]
    fn sync_ends_before_publishing_localized_status() {
        let current: Vec<_> = "À jour".encode_utf16().collect();
        let mut data = packet(Phase::Syncing, &current);
        data.extend(packet(Phase::Current, &current));
        assert_eq!(&data[..12], &[0, 0, 90, 0, 0, 0, 91, 0, 14, 0, 1, 0]);
        let text: Vec<_> = data[12..]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(String::from_utf16(&text).unwrap(), "À jour\0");
    }
}
