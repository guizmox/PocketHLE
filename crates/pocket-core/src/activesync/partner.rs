//! CE connection manager. The original replication agent initiates the
//! control connection. No TCP, DNS, USB or host RAS provider is involved.
use super::*;
use pocket_kernel::local_stream::Server;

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

impl Device {
    pub(super) fn run_agent(
        self,
        link: Link,
        stop: Arc<AtomicBool>,
        ready: std::sync::mpsc::Sender<Option<[u32; 2]>>,
    ) -> Result<()> {
        let mut control = Control::new(&link)?;
        let mut agent = self.load(AGENT, link.clone())?;
        agent.set_startup_command_line("/auto")?;
        let state = &mut agent
            .process_mut()
            .context("Missing replication agent")?
            .state;
        state.process_launch_enabled = true;
        // A private point-to-point connection has no physical phonebook entry.
        // WM_NETCONNECT carries the connectoid at byte 16 and the link handle at 4.
        let record = state
            .heap
            .alloc(60)
            .context("No memory for RAS connection")?;
        let mut notification = [0u8; 60];
        notification[..4].copy_from_slice(&60u32.to_le_bytes());
        notification[4..8].copy_from_slice(&1u32.to_le_bytes());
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
