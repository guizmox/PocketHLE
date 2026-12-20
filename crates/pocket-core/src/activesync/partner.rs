//! CE connection manager. The original replication agent initiates the
//! control connection. No TCP, DNS, USB or host RAS provider is involved.
use super::*;
mod status;
use pocket_kernel::local_stream::Server;
pub(super) use status::Ui;

pub(super) const AGENT: &str = r"\Windows\repllog.exe";
const CONTROL: u16 = 5679;
const PING: u32 = 0x12345678;
const RAS_CONNECTION: u32 = 1022;

pub(super) struct Control {
    listener: Server,
    stream: Option<Stream>,
    pending: Vec<u8>,
    slots: Option<[u32; 2]>,
    last_ping: Instant,
}

impl Control {
    fn new(link: &Link) -> Result<Self> {
        let listener = link
            .listen(SocketAddrV4::new(HOST, CONTROL), 1)
            .map_err(|e| anyhow::anyhow!("Control listener error {e}"))?;
        Ok(Self {
            listener,
            stream: None,
            pending: Vec::new(),
            slots: None,
            last_ping: Instant::now(),
        })
    }

    fn poll(&mut self) -> Result<()> {
        if self.stream.is_none() {
            match self.listener.accept() {
                Ok(stream) => self.stream = Some(stream),
                Err(WOULD_BLOCK) => return Ok(()),
                Err(e) => bail!("Control accept error {e}"),
            }
        }
        let stream = self.stream.as_ref().context("Missing control channel")?;
        if self.slots.is_some() && self.last_ping.elapsed() >= Duration::from_secs(30) {
            ensure!(
                stream.write(&PING.to_le_bytes()) == Ok(4),
                "Control keep-alive failed"
            );
            self.last_ping = Instant::now();
        }
        let mut bytes = [0; 512];
        match stream.read(&mut bytes, false) {
            Ok(0) => bail!("Replication agent disconnected"),
            Ok(n) => self.pending.extend_from_slice(&bytes[..n]),
            Err(WOULD_BLOCK) => return Ok(()),
            Err(e) => bail!("Control read error {e}"),
        }
        while self.pending.len() >= 4 {
            let tag = word(&self.pending)?;
            match tag {
                0 => {}
                PING => {} // Reply to our keep-alive. Never echo a reply.
                36..=4096 => {
                    let end = 4 + tag as usize;
                    if self.pending.len() < end {
                        break;
                    }
                    let info = &self.pending[4..end];
                    let name = identity(info)?;

                    log::info!("ActiveSync agent: {name}, CE {}.{}", info[4], info[5]);
                    ensure!(
                        stream.write(&PING.to_le_bytes()) == Ok(4),
                        "Control acknowledgement failed"
                    );
                    self.slots = Some([word(&info[16..])?, word(&info[20..])?]);
                    self.pending.drain(..end);
                    continue;
                }
                _ => bail!("Unsupported or locked ActiveSync device"),
            }
            self.pending.drain(..4);
        }
        Ok(())
    }
}

fn identity(info: &[u8]) -> Result<String> {
    ensure!(
        matches!(word(info)?, 36 | 40) && info.len() >= word(info)? as usize,
        "Invalid ActiveSync identity"
    );
    let offset = word(&info[24..])? as usize;
    if offset == 0 {
        return Ok(String::new());
    }
    ensure!(
        offset >= word(info)? as usize && offset.is_multiple_of(2),
        "Invalid device name offset"
    );
    let mut name = Vec::new();
    for pair in info
        .get(offset..)
        .context("Device name out of bounds")?
        .chunks_exact(2)
    {
        let ch = u16::from_le_bytes([pair[0], pair[1]]);
        if ch == 0 {
            return Ok(String::from_utf16(&name)?);
        }
        name.push(ch);
    }
    bail!("Unterminated device name")
}

/// WM_NETCONNECT carries the link handle at 4 and the connectoid at 16.
/// CE 2 verifies the legacy phonebook entry. Newer agents use the
/// unnamed point-to-point connection provided by the dock.
fn ras_connection(state: &KernelState) -> Result<Vec<u8>> {
    let mut record = vec![0; 16];
    if matches!(state.ce_version, Some((2, _, _))) {
        let name = match state.registry.value(r"HKCU\ControlPanel\Comm", "Cnct") {
            Some(pocket_kernel::registry::RegistryValue::Sz(name)) if !name.is_empty() => name,
            _ => "Direct".to_owned(),
        };
        ensure!(
            name.encode_utf16().count() <= 128,
            "Connection name is too long"
        );
        record.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    }
    record.resize(record.len().max(60), 0);
    let size = record.len() as u32;
    record[..4].copy_from_slice(&size.to_le_bytes());
    record[4..8].copy_from_slice(&1u32.to_le_bytes());
    Ok(record)
}

impl Device {
    // CE6 starts its relay before signalling the connection-status event.
    // Load the ROM executable before reporting CreateProcess success.
    fn start_relay(
        &self,
        link: Link,
        context: pocket_kernel::ProcessHandleContext,
        args: &str,
    ) -> Result<Service> {
        let device = self.clone();
        let args = args.to_owned();
        let (ready, rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let worker = thread::Builder::new()
            .name("CE relay".into())
            .spawn(move || {
                let mut emu = device.load(r"\Windows\udp2tcp.exe", link)?;
                emu.process_mut()
                    .context("Missing relay")?
                    .state
                    .attach_handle_context(context)?;
                emu.set_startup_command_line(&args)?;
                ready.send(())?;
                emu.run_with_hook(&mut |_: &mut KernelState| {
                    if cancel.load(Ordering::Acquire) {
                        FrameAction::Stop
                    } else {
                        FrameAction::Continue
                    }
                })
            })?;
        let mut service = Service {
            stop,
            worker: Some(worker),
        };
        if rx.recv_timeout(TIMEOUT).is_err() {
            service.finish()?;
            bail!("Relay startup failed");
        }
        Ok(service)
    }

    pub(super) fn run_agent(
        self,
        link: Link,
        stop: Arc<AtomicBool>,
        ready: std::sync::mpsc::Sender<Option<[u32; 2]>>,
        ui: Arc<Ui>,
    ) -> Result<()> {
        let mut view = self.views.as_ref().map(|f| f());

        let mut relay = None;
        let mut control = Control::new(&link)?;
        let mut agent = self.load(AGENT, link.clone())?;
        agent.set_startup_command_line("/auto")?;
        let state = &mut agent
            .process_mut()
            .context("Missing replication agent")?
            .state;
        state.process_launch_enabled = true;
        // A stripped resource directory makes the guest abort the connection
        // when asked to show a dialog. Keep background replication available.
        let has_dialogs = state
            .resources
            .iter()
            .any(|e| e.ty == crate::pe::ResourceKey::Id(5));
        let needs_relay = matches!(state.ce_version, Some((6, _, _)));
        let can_display = has_dialogs
            && (!needs_relay
                || state
                    .vfs
                    .resolve_mounted_file(r"\Windows\udp2tcp.exe")
                    .is_some());
        let mut status = if view.is_some() && can_display {
            Some(status::Channel::new(&link, ui)?)
        } else {
            None
        };
        // Legacy CE 2 replication uses the already-open transport before
        // initializing Winsock for its UI. Scope this to the private agent.
        if matches!(state.ce_version, Some((2, _, _))) {
            state.vfs.bluetooth.startups = 1;
        }
        // Only this isolated agent sees the dock's default policy. Preserve
        // an explicit ROM/device policy, including a disabled one.
        let path = r"HKLM\Software\Microsoft\Windows CE Services";
        if status.is_some()
            && needs_relay
            && state.registry.value(path, "AllowRemoteSync").is_none()
        {
            state.registry.set_volatile_value(
                path,
                "AllowRemoteSync",
                pocket_kernel::registry::RegistryValue::Dword(1),
            );
        }
        let notification = ras_connection(state)?;
        let record = state
            .heap
            .alloc(notification.len() as u32)
            .context("No memory for RAS connection")?;
        agent.write_guest_memory(record, &notification)?;
        let (tx, rx) = std::sync::mpsc::channel();
        let mut server = None;
        let mut listening = false;
        let mut signal = Some(ready);
        let mut failure = None;
        let result = agent.run_with_hook(&mut |s: &mut KernelState| {
            if stop.load(Ordering::Acquire) {
                return FrameAction::Stop;
            }
            let step = (|| -> Result<()> {
                if let Some(req) = s.take_process_launch() {
                    let exe = req.guest_path.rsplit('\\').next().unwrap_or_default();
                    let accepted = if exe.eq_ignore_ascii_case("rapisrv.exe") && server.is_none() {
                        let context = s
                            .child_handle_context(req.process_handle)
                            .context("Missing RAPI process context")?;
                        context.table.allow_start();
                        let device = self.clone();
                        let net = link.clone();
                        let cancel = stop.clone();
                        let tx = tx.clone();
                        let args = req.command_line;
                        server =
                            Some(thread::Builder::new().name("CE RAPI".into()).spawn(
                                move || device.serve(net, cancel, tx, Some((context, args))),
                            )?);
                        true
                    } else if exe.eq_ignore_ascii_case("udp2tcp.exe")
                        && relay.is_none()
                        && status.is_some()
                    {
                        let context = s
                            .child_handle_context(req.process_handle)
                            .context("Missing relay context")?;
                        context.table.allow_start();
                        match self.start_relay(link.clone(), context, &req.command_line) {
                            Ok(worker) => {
                                relay = Some(worker);
                                true
                            }
                            Err(e) => {
                                log::warn!("ActiveSync relay unavailable: {e}");
                                false
                            }
                        }
                    } else if exe.eq_ignore_ascii_case("rnaapp.exe") && server.is_some() {
                        let hwnd = *s
                            .window_procs
                            .keys()
                            .next()
                            .context("Missing replication window")?;
                        s.posted_messages
                            .push_back((hwnd, RAS_CONNECTION, 1, record));
                        true
                    } else {
                        false
                    };
                    if let Some(key) = req.call_key {
                        s.process_launch_results.insert(
                            key,
                            if accepted {
                                Ok(req.process_handle)
                            } else {
                                Err(2)
                            },
                        );
                    }
                }
                control.poll()?;
                if let Some(channel) = &mut status {
                    match channel.poll(s) {
                        Ok(true) => stop.store(true, Ordering::Release),
                        Ok(false) => {}
                        Err(e) => {
                            log::warn!("ActiveSync status unavailable: {e}");
                            status = None;
                        }
                    }
                }
                if let Some(publish) = &mut view {
                    publish(s)?;
                }
                listening |= rx.try_recv().is_ok();
                if control.slots.is_some() && listening {
                    if let Some(tx) = signal.take() {
                        let _ = tx.send(control.slots);
                    }
                }
                if server.as_ref().is_some_and(|w| w.is_finished()) {
                    bail!("RAPI server exited");
                }
                Ok(())
            })();
            if let Err(e) = step {
                failure = Some(e);
                return FrameAction::Stop;
            }
            FrameAction::Continue
        });
        stop.store(true, Ordering::Release);
        if let Some(worker) = server {
            worker
                .join()
                .map_err(|_| anyhow::anyhow!("RAPI server panicked"))??;
        }
        if let Some(error) = failure {
            return Err(error);
        }
        result
    }
}
