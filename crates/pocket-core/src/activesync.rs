//! Local ActSync file channel. The image's ARM RAPI server executes all file operations.
use crate::{ce_image::WindowsCeImage, Emulator};
use anyhow::{bail, ensure, Context, Result};
use pocket_kernel::{
    local_stream::{Link, Network, Stream, WOULD_BLOCK},
    FrameAction, KernelState,
};
use std::{
    net::{Ipv4Addr, SocketAddrV4},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

const HOST: Ipv4Addr = Ipv4Addr::new(192, 168, 55, 100);
const DEVICE: Ipv4Addr = Ipv4Addr::new(192, 168, 55, 101);
const SERVER: &str = r"\Windows\rapisrv.exe";
const CHUNK: usize = 16384;
const TIMEOUT: Duration = Duration::from_secs(5);

// A process may also own dialogs. Never deliver a protocol message to
// an unrelated window or choose between duplicate service windows.
fn service_window(state: &KernelState, class: &str) -> Option<u32> {
    let mut windows = state.window_procs.iter().filter_map(|(&hwnd, &proc)| {
        (hwnd != 0
            && proc != 0
            && state
                .window_classes
                .get(&hwnd)
                .is_some_and(|name| name.eq_ignore_ascii_case(class)))
        .then_some(hwnd)
    });
    let hwnd = windows.next()?;
    windows.next().is_none().then_some(hwnd)
}

/// Created and dropped on the service thread. No guest pointers leave it.
pub type ProcessView = Box<dyn FnMut(&mut KernelState) -> Result<()> + Send>;

#[derive(Clone)]
pub struct Device {
    image: Option<Arc<WindowsCeImage>>,
    views: Option<Arc<dyn Fn() -> ProcessView + Send + Sync>>,
    dock_link: pocket_kernel::local_stream::DockLink,
    screen: [u32; 2],
    mounts: pocket_kernel::vfs::VfsNamespace,
    shared: pocket_kernel::vfs::VfsShared,
    registry: Arc<pocket_kernel::registry::Registry>,
    contacts: Option<std::path::PathBuf>,
    restored: bool,
    library: Option<(std::path::PathBuf, String)>,
    ram: Option<pocket_kernel::memory_division::MemoryDivision>,
}

impl Device {
    pub fn capture(state: &KernelState, image: Option<Arc<WindowsCeImage>>) -> Self {
        Self {
            image,
            views: None,
            dock_link: state.dock_link.get_or_init(Default::default).clone(),
            screen: [state.framebuffer.width, state.framebuffer.height],
            mounts: state.vfs.namespace_snapshot(),
            shared: state.vfs.shared_context(),
            registry: Arc::new(state.registry.process_view()),
            contacts: state.cedb.path.clone(),
            restored: false,
            library: None,
            ram: state.memory_division.clone(),
        }
    }

    /// A restored database may be older than the local library. Reconnect
    /// the transport, but leave the first merge to an explicit command.
    pub fn after_restore(mut self, restored: bool) -> Self {
        self.restored = restored;
        self
    }

    pub fn with_library(mut self, root: &std::path::Path, id: &str) -> Self {
        self.library = Some((root.join("sync"), id.into()));
        self
    }

    pub fn with_views(mut self, factory: impl Fn() -> ProcessView + Send + Sync + 'static) -> Self {
        self.views = Some(Arc::new(factory));
        self
    }

    fn load(&self, exe: &str, link: Link) -> Result<Emulator> {
        let mut emu = Emulator::with_unicorn_cpu()?;
        emu.dispatcher.register_local_resolver();

        if let Some(image) = self.image.clone() {
            emu.set_windows_ce_image(image)?;
        } else {
            emu.set_gizmondo_platform_identity();
        }
        let mut vfs = pocket_kernel::vfs::Vfs::default();
        vfs.inherit_namespace(&self.mounts);
        let path = vfs
            .resolve_mounted_file(exe)
            .with_context(|| format!("Missing {exe}"))?;
        emu.set_screen_size(self.screen[0], self.screen[1]);
        emu.load_pe(path)?;
        emu.set_module_path(exe);
        emu.set_default_dir("\\Windows\\");
        emu.max_slices = 0;
        emu.set_synthetic_message_budget(0);
        ensure!(
            emu.set_memory_division(self.ram.clone()),
            "Insufficient CE memory"
        );
        let state = &mut emu.process_mut().context("Missing service process")?.state;
        state.registry = self.registry.process_view();
        state.cedb.path = self.contacts.clone();
        state.vfs.inherit_namespace(&self.mounts);
        state.vfs.attach_shared_context(self.shared.clone());
        state.local_streams = Some(Network::new(link, DEVICE, HOST));
        Ok(emu)
    }
    fn serve(
        self,
        link: Link,
        stop: Arc<AtomicBool>,
        ready: std::sync::mpsc::Sender<Option<[u32; 2]>>,
        child: Option<(pocket_kernel::ProcessHandleContext, String)>,
    ) -> Result<()> {
        let ce6 = self
            .image
            .as_ref()
            .is_some_and(|i| pocket_kernel::ce_runtime::ce6_or_later(i.version));
        let mut emu = self.load(SERVER, link)?;
        if let Some((context, args)) = child {
            emu.process_mut()
                .context("Missing server process")?
                .state
                .attach_handle_context(context)?;
            emu.set_startup_command_line(&args)?;
        }
        let state = &mut emu.process_mut().context("Missing server process")?.state;
        // CE6 asks its hidden server window to validate the remote endpoint.
        // Supply the WM_COPYDATA peer descriptor normally sent by repllog.
        let mut peer = None;
        if ce6 {
            let addr = state.heap.alloc(30).context("No memory for peer address")?;
            let mut data = words(&[501, 18, addr + 12]);
            data.extend("ppp_peer\0".encode_utf16().flat_map(u16::to_le_bytes));
            emu.write_guest_memory(addr, &data)?;
            peer = Some(addr);
        }
        let mut view = self.views.as_ref().map(|f| f());
        let mut signal = Some(ready);
        emu.run_with_hook(&mut |s: &mut KernelState| {
            if stop.load(Ordering::Acquire) {
                return FrameAction::Stop;
            }
            if let Some(publish) = &mut view {
                if let Err(e) = publish(s) {
                    log::warn!("RAPI window unavailable: {e}");
                    view = None;
                }
            }
            if !ce6
                || s.local_streams
                    .as_ref()
                    .is_some_and(|net| !net.addrinfo.is_empty())
            {
                if let Some(tx) = signal.take() {
                    let _ = tx.send(None);
                }
            }
            if let Some(addr) = peer {
                if let Some(hwnd) = service_window(s, "RapiSrv") {
                    s.posted_messages.push_back((hwnd, 74, 0, addr));
                    peer = None;
                }
            }
            FrameAction::Continue
        })
    }

    /// Blocking calls belong on a transfer worker, never the emulation or UI thread.
    pub fn connect(self) -> Result<Client> {
        let dock_link = self.dock_link.clone();
        let link = Link::default();
        let stop = Arc::new(AtomicBool::new(false));
        let ui = Arc::new(partner::Ui::default());
        let events = ui.clone();
        let (network, cancel) = (link.clone(), stop.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = thread::Builder::new()
            .name("CE RAPI".into())
            .spawn(move || {
                let mut vfs = pocket_kernel::vfs::Vfs::default();
                vfs.inherit_namespace(&self.mounts);
                if vfs.resolve_mounted_file(partner::AGENT).is_some() {
                    self.run_agent(network, cancel, tx, events)
                } else {
                    self.serve(network, cancel, tx, None)
                }
            })?;
        let mut service = Service {
            stop,
            worker: Some(worker),
        };
        let Ok(slots) = rx.recv_timeout(TIMEOUT) else {
            service.finish()?;
            bail!("Server not ready");
        };
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Ok(stream) = link.connect(
                SocketAddrV4::new(HOST, 50000),
                SocketAddrV4::new(DEVICE, 990),
            ) {
                let mut client = Client {
                    stream,
                    service,
                    usable: true,
                    slots,
                    bound: None,
                    ui,
                };
                client.attributes(SERVER)?;
                dock_link.attach(&client.service.stop);
                return Ok(client);
            }
            if service.worker.as_ref().is_some_and(|w| w.is_finished()) {
                service.finish()?;
                bail!("RAPI server exited during startup");
            }
            wait(deadline)?;
        }
    }
}

struct Service {
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<Result<()>>>,
}
impl Service {
    fn finish(&mut self) -> Result<()> {
        self.stop.store(true, Ordering::Release);
        if let Some(w) = self.worker.take() {
            w.join()
                .map_err(|_| anyhow::anyhow!("RAPI worker panicked"))??;
        }
        Ok(())
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            log::warn!("ActSync service stopped with an error: {error:#}");
        }
    }
}

pub struct Client {
    ui: Arc<partner::Ui>,
    stream: Stream,
    service: Service,
    usable: bool,
    bound: Option<u32>,
    slots: Option<[u32; 2]>,
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}
fn word(bytes: &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(
        bytes.get(..4).context("Short RAPI reply")?.try_into()?,
    ))
}
fn path_request(args: &[u32], path: &str) -> Result<Vec<u8>> {
    ensure!(
        path.starts_with('\\')
            && path
                .split('\\')
                .skip(1)
                .all(|s| !matches!(s, "" | "." | ".."))
            && !path.contains(['/', ':', '\0', '*', '?'])
            && path.encode_utf16().count() < 260,
        "Invalid CE path"
    );
    let mut request = words(args);
    request.extend(words(&[1, path.encode_utf16().count() as u32 + 1]));
    request.extend(path.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    Ok(request)
}
fn wait(deadline: Instant) -> Result<()> {
    ensure!(Instant::now() < deadline, "RAPI timeout");
    thread::sleep(Duration::from_millis(1));
    Ok(())
}
fn transfer(size: usize, mut op: impl FnMut(usize) -> Result<usize, u32>) -> Result<()> {
    let deadline = Instant::now() + TIMEOUT;
    let mut offset = 0;
    while offset < size {
        match op(offset) {
            Ok(0) => bail!("RAPI disconnected"),
            Ok(n) => offset += n,
            Err(WOULD_BLOCK) => wait(deadline)?,
            Err(e) => bail!("Device link error {e}"),
        }
    }
    Ok(())
}
impl Client {
    pub fn connected(&self) -> bool {
        self.usable
            && self
                .service
                .worker
                .as_ref()
                .is_some_and(|w| !w.is_finished())
    }
    fn call(&mut self, mut request: Vec<u8>, failure: u32) -> Result<(u32, Vec<u8>)> {
        ensure!(self.connected(), "Device disconnected");
        // A truncated frame must never be treated as the next reply.
        self.usable = false;
        request.splice(..0, (request.len() as u32).to_le_bytes());
        transfer(request.len(), |i| self.stream.write(&request[i..]))?;
        let mut header = [0; 4];
        transfer(4, |i| self.stream.read(&mut header[i..], false))?;
        let len = u32::from_le_bytes(header) as usize;
        ensure!(
            (8..=CHUNK + 16).contains(&len),
            "Invalid RAPI frame size {len}"
        );
        let mut data = vec![0; len];
        transfer(len, |i| self.stream.read(&mut data[i..], false))?;
        let error = word(&data[4..])?;
        ensure!(word(&data)? == 0, "RAPI error {error:#x}");
        let result = word(&data[8..])?;
        self.usable = true;
        ensure!(result != failure, "WinCE error {error}");
        Ok((result, data))
    }
    pub fn attributes(&mut self, path: &str) -> Result<u32> {
        Ok(self.call(path_request(&[3], path)?, u32::MAX)?.0)
    }
    fn file<T>(
        &mut self,
        path: &str,
        write: bool,
        op: impl FnOnce(&mut Self, u32) -> Result<T>,
    ) -> Result<T> {
        let (access, creation) = if write {
            (0x40000000, 1)
        } else {
            (0x80000000, 3)
        };
        let (h, _) = self.call(
            path_request(&[5, access, 0, creation, 128, 0], path)?,
            u32::MAX,
        )?;
        let result = op(self, h);
        let close = self.call(words(&[8, h]), 0);
        let value = result?;
        close?;
        Ok(value)
    }
    pub fn read(&mut self, path: &str, limit: usize) -> Result<Vec<u8>> {
        self.file(path, false, |client, h| {
            let mut out = Vec::new();
            loop {
                let (_, data) = client.call(words(&[6, h, 1, CHUNK as u32, 0, 0]), 0)?;
                let n = word(&data[12..])? as usize;
                ensure!(n <= CHUNK && data.len() == 16 + n, "Invalid read length");
                if n == 0 {
                    return Ok(out);
                }
                ensure!(n <= limit - out.len(), "File exceeds transfer limit");
                out.try_reserve(n)?;
                out.extend_from_slice(&data[16..]);
            }
        })
    }
    /// CREATE_NEW protects existing guest files, including ROM resources.
    pub fn create(&mut self, path: &str, bytes: &[u8]) -> Result<()> {
        self.file(path, true, |client, h| {
            for chunk in bytes.chunks(CHUNK) {
                let mut request = words(&[7, h, 1, chunk.len() as u32]);
                request.extend_from_slice(chunk);
                request.extend(0u32.to_le_bytes());
                let (_, data) = client.call(request, 0)?;
                ensure!(
                    word(&data[12..])? as usize == chunk.len(),
                    "Incomplete CE write"
                );
            }
            Ok(())
        })
    }
}

mod dock;
mod partner;
mod store;
pub use dock::{Attachment, Command, Counts, Dock, Status};
