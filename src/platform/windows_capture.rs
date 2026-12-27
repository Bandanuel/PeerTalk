//! WinRT objects are owned only by the short-lived capture process.
use anyhow::{Context, Result, ensure};
use std::{
    io::{BufRead, Read, Write},
    os::windows::process::CommandExt,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};
use windows::{
    Graphics::{
        Capture::*,
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Foundation::*,
        Graphics::{Direct3D::*, Direct3D11::*, Dxgi::IDXGIDevice, Gdi::HMONITOR},
        System::WinRT::{Direct3D11::*, Graphics::Capture::IGraphicsCaptureItemInterop, *},
    },
    core::{Interface, factory},
};
use windows_sys::Win32::{
    Foundation as sys, Graphics::Gdi as gdi, UI::WindowsAndMessaging as user,
};
#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Target {
    pub name: String,
    pub handle: usize,
    pub monitor: bool,
}
pub fn targets() -> Vec<Target> {
    unsafe extern "system" fn screen(
        h: gdi::HMONITOR,
        _: gdi::HDC,
        b: *mut sys::RECT,
        p: isize,
    ) -> i32 {
        let list = unsafe { &mut *(p as *mut Vec<Target>) };
        let r = unsafe { &*b };
        list.push(Target {
            name: tf!(
                "monitor",
                list.len() + 1,
                r.right - r.left,
                r.bottom - r.top
            ),
            handle: h as usize,
            monitor: true,
        });
        1
    }
    unsafe extern "system" fn window(h: sys::HWND, p: isize) -> i32 {
        unsafe {
            let list = &mut *(p as *mut Vec<Target>);
            if user::IsWindowVisible(h) != 0 && user::IsIconic(h) == 0 && list.len() < 128 {
                let mut name = [0; 180];
                let n = user::GetWindowTextW(h, name.as_mut_ptr(), 180);
                if n > 0 {
                    list.push(Target {
                        name: String::from_utf16_lossy(&name[..n as usize]),
                        handle: h as usize,
                        monitor: false,
                    });
                }
            }
        }
        1
    }
    let mut v = vec![];
    let p = &mut v as *mut Vec<Target> as isize;
    unsafe {
        gdi::EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(screen), p);
        user::EnumWindows(Some(window), p);
    }
    v
}
// WinRT Close is required on all return paths, including frame-size, mapping
// and capture failures. Drop the frame before reconfiguring the pool.
struct CaptureGuard {
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    device: IDirect3DDevice,
    context: ID3D11DeviceContext,
}
impl Drop for CaptureGuard {
    fn drop(&mut self) {
        let _ = self.session.Close();
        for _ in 0..2 {
            let Ok(frame) = self.pool.TryGetNextFrame() else {
                break;
            };
            let _ = frame.Close();
        }
        let _ = self.pool.Close();
        let _ = self.device.Close();
        unsafe {
            self.context.ClearState();
            self.context.Flush();
        }
    }
}

// Anonymous pipes are inherited by this child only. No network or profile is opened here.
pub static PID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub struct Source {
    process: std::sync::Arc<std::sync::Mutex<Child>>,
    watchdog: Option<tokio::task::JoinHandle<()>>,
    progress: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    input: Option<ChildStdin>,
    output: ChildStdout,
}
impl Drop for Source {
    fn drop(&mut self) {
        if let Some(task) = self.watchdog.take() {
            task.abort();
        }
        self.input.take();
        let mut process = self.process.lock().unwrap();
        for _ in 0..40 {
            if let Ok(Some(_)) = process.try_wait() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if process.try_wait().ok().flatten().is_none() {
            let _ = process.kill();
        }
        let _ = process.wait();
        let _ = PID.compare_exchange(
            process.id(),
            0,
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}
impl Source {
    pub fn start(target: Target) -> Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg("--wgc-pipe")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .spawn()?;
        let mut source = Self {
            input: child.stdin.take(),
            output: child
                .stdout
                .take()
                .context(crate::i18n::t("no_capture_output"))?,
            process: std::sync::Arc::new(std::sync::Mutex::new(child)),
            watchdog: None,
            progress: Default::default(),
        };
        PID.store(
            source.process.lock().unwrap().id(),
            std::sync::atomic::Ordering::Relaxed,
        );
        let input = source
            .input
            .as_mut()
            .context(crate::i18n::t("no_capture_channel"))?;
        serde_json::to_writer(&mut *input, &target)?;
        input.write_all(b"\n")?;
        Ok(source)
    }
    // A synchronous pipe read cannot check the preview generation while blocked.
    // Kill only our own child via its open handle, even if a PID is reused.
    pub fn watch(&mut self, c: &crate::net::Shared, token: usize, rt: &tokio::runtime::Handle) {
        use std::sync::atomic::Ordering::Relaxed;
        let (child, progress, c) = (self.process.clone(), self.progress.clone(), c.clone());
        self.watchdog = Some(rt.spawn(async move {
            let mut previous = progress.load(Relaxed);
            loop {
                let stop = c.sound.capture_stop.notified();
                if c.sound.preview.load(Relaxed) != token {
                    break;
                }
                tokio::select! {
                    _=stop=>break,
                    _=tokio::time::sleep(std::time::Duration::from_secs(6))=>{
                        let current=progress.load(Relaxed);
                        if current==previous {break;}
                        previous=current;
                    }
                }
            }
            if let Ok(mut process) = child.lock() {
                let _ = process.kill();
            }
        }));
    }
    pub fn next(&mut self, small: bool, rgb: &mut Vec<u8>) -> Result<Option<(u32, u32)>> {
        self.input
            .as_mut()
            .context(crate::i18n::t("closed"))?
            .write_all(&[(!small) as u8])?;
        let mut head = [0; 4];
        self.output.read_exact(&mut head)?;
        self.progress
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let w = u16::from_le_bytes([head[0], head[1]]) as u32;
        let h = u16::from_le_bytes([head[2], head[3]]) as u32;
        if w == 0 && h == 0 {
            return Ok(None);
        }
        ensure!(
            (1..=1280).contains(&w) && (1..=720).contains(&h),
            crate::i18n::t("frame_size")
        );
        rgb.resize((w * h * 3) as usize, 0);
        self.output.read_exact(rgb)?;
        Ok(Some((w, h)))
    }
}
fn write(out: &mut impl Write, w: usize, h: usize, rgb: &[u8]) -> Result<()> {
    out.write_all(&(w as u16).to_le_bytes())?;
    out.write_all(&(h as u16).to_le_bytes())?;
    out.write_all(rgb)?;
    out.flush()?;
    Ok(())
}
fn peer_parent() -> Result<()> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::{Diagnostics::ToolHelp::*, Threading::*},
    };
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        ensure!(
            snap != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE,
            "Snapshot"
        );
        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = std::mem::size_of_val(&entry) as _;
        let mut ok = Process32FirstW(snap, &mut entry);
        while ok != 0 && entry.th32ProcessID != std::process::id() {
            ok = Process32NextW(snap, &mut entry)
        }
        CloseHandle(snap);
        ensure!(ok != 0, "Parent");
        let parent = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            entry.th32ParentProcessID,
        );
        ensure!(!parent.is_null(), "Parent");
        let mut buffer = vec![0u16; 32768];
        let mut n = buffer.len() as u32;
        let found = QueryFullProcessImageNameW(parent, 0, buffer.as_mut_ptr(), &mut n);
        CloseHandle(parent);
        use std::os::windows::ffi::OsStringExt;
        ensure!(
            found != 0
                && std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..n as usize]))
                    .canonicalize()?
                    == std::env::current_exe()?.canonicalize()?,
            "Invalid parent"
        );
    }
    Ok(())
}
pub fn child() -> Result<()> {
    peer_parent()?;
    let mut input = std::io::stdin().lock();
    let mut line = String::new();
    (&mut input).take(8192).read_line(&mut line)?;
    let t: Target = serde_json::from_str(&line)?;
    ensure!(targets().contains(&t), "Target changed");
    unsafe {
        RoInitialize(RO_INIT_MULTITHREADED)?;
    }
    let result = capture(t, input);
    unsafe {
        RoUninitialize();
    }
    result
}
fn capture(t: Target, mut input: impl Read) -> Result<()> {
    let mut out = std::io::stdout().lock();
    ensure!(
        GraphicsCaptureSession::IsSupported()?,
        crate::i18n::t("wgc_unavailable")
    );
    let interop: IGraphicsCaptureItemInterop =
        factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    let item: GraphicsCaptureItem = unsafe {
        if t.monitor {
            interop.CreateForMonitor(HMONITOR(t.handle as _))?
        } else {
            interop.CreateForWindow(HWND(t.handle as _))?
        }
    };
    let mut dev = None;
    let mut ctx = None;
    unsafe {
        let create = |ty, dev: &mut Option<ID3D11Device>, ctx: &mut Option<ID3D11DeviceContext>| {
            D3D11CreateDevice(
                None,
                ty,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(dev),
                None,
                Some(ctx),
            )
        };
        create(D3D_DRIVER_TYPE_HARDWARE, &mut dev, &mut ctx)
            .or_else(|_| create(D3D_DRIVER_TYPE_WARP, &mut dev, &mut ctx))?;
    }
    let dev = dev.context("D3D")?;
    let ctx = ctx.context("D3D context")?;
    let dx: IDXGIDevice = dev.cast()?;
    let surface: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dx)? }.cast()?;
    let mut size = item.Size()?;
    let valid = |w: i32, h: i32| w > 0 && h > 0 && (w as i64 * h as i64) <= 17_000_000;
    ensure!(valid(size.Width, size.Height), crate::i18n::t("size"));
    let fmt = DirectXPixelFormat::B8G8R8A8UIntNormalized;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&surface, fmt, 2, size)?;
    let session = pool.CreateCaptureSession(&item)?;
    let guard = CaptureGuard {
        session,
        pool,
        device: surface,
        context: ctx,
    };
    guard.session.StartCapture()?;
    let pool = &guard.pool;
    let surface = &guard.device;
    let ctx = &guard.context;
    let mut stage: Option<ID3D11Texture2D> = None;
    let mut rgb = Vec::new();
    let mut cmd = [0u8; 1];
    while input.read_exact(&mut cmd).is_ok() {
        if !t.monitor && unsafe { user::IsWindow(t.handle as _) } == 0 {
            return Ok(());
        }

        if let Ok(f) = pool.TryGetNextFrame() {
            let cur = f.ContentSize()?;
            if cur.Width != size.Width || cur.Height != size.Height {
                f.Close()?;
                ensure!(valid(cur.Width, cur.Height), crate::i18n::t("size"));
                pool.Recreate(surface, fmt, 2, cur)?;
                size = cur;
                stage = None;
                write(&mut out, 0, 0, &[])?;
                continue;
            }
            let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
            let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
            let mut d = D3D11_TEXTURE2D_DESC::default();
            unsafe { texture.GetDesc(&mut d) };
            ensure!(
                d.Width == size.Width as u32 && d.Height == size.Height as u32,
                crate::i18n::t("surface_size")
            );
            if stage.is_none() {
                d.Usage = D3D11_USAGE_STAGING;
                d.BindFlags = 0;
                d.MiscFlags = 0;
                d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                unsafe { dev.CreateTexture2D(&d, None, Some(&mut stage))? }
            }
            let copy = stage.as_ref().context(crate::i18n::t("frame"))?;
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                ctx.CopyResource(copy, &texture);
                ctx.Map(copy, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            }
            let hh = if cmd[0] == 0 { 480 } else { 720 };
            let factor = 1f32
                .min(hh as f32 / d.Height as f32)
                .min((hh as f32 * 16. / 9.) / d.Width as f32);
            let w = (d.Width as f32 * factor).clamp(1., 1280.) as usize;
            let h = (d.Height as f32 * factor).clamp(1., 720.) as usize;
            rgb.resize(w * h * 3, 0);
            for y in 0..h {
                let line = unsafe {
                    std::slice::from_raw_parts(
                        (map.pData as *const u8)
                            .add(y * d.Height as usize / h * map.RowPitch as usize),
                        d.Width as usize * 4,
                    )
                };
                for x in 0..w {
                    let p = x * d.Width as usize / w * 4;
                    let i = (y * w + x) * 3;
                    rgb[i..i + 3].copy_from_slice(&[line[p + 2], line[p + 1], line[p]]);
                }
            }
            unsafe { ctx.Unmap(copy, 0) };
            drop(texture);
            drop(access);
            f.Close()?;
            write(&mut out, w, h, &rgb)?;
        } else {
            write(&mut out, 0, 0, &[])?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unresponsive_capture_pipe_is_released() -> Result<()> {
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::{Duration, Instant};
    const FLAG: &str = "PT_QA_IDLE_PIPE";
    if std::env::var_os(FLAG).is_some() {
        std::thread::sleep(Duration::from_secs(15));
        return Ok(());
    }
    let dir = std::env::temp_dir().join(format!("pt-watch-{}", crate::vault::uid()));
    let c = crate::net::Core::new(crate::db::Db::load(&dir)?, |_| {});
    for cancel in [true, false] {
        let mut child = Command::new(std::env::current_exe()?)
            .arg("unresponsive_capture_pipe_is_released")
            .env(FLAG, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .spawn()?;
        let mut source = Source {
            input: child.stdin.take(),
            output: child.stdout.take().unwrap(),
            process: std::sync::Arc::new(std::sync::Mutex::new(child)),
            progress: Default::default(),
            watchdog: None,
        };
        let started = Instant::now();
        source.watch(
            &c,
            c.sound.preview.load(Relaxed),
            &tokio::runtime::Handle::current(),
        );
        // Drain even the test runner's banner and exercise the blocked read until EOF.
        let read = tokio::task::spawn_blocking(move || {
            std::io::copy(&mut source.output, &mut std::io::sink())
        });
        if cancel {
            tokio::time::sleep(Duration::from_millis(200)).await;
            c.sound.stop_share();
        }
        tokio::time::timeout(Duration::from_secs(if cancel { 3 } else { 10 }), read).await???;
        println!(
            "capture cancel={cancel} drain_ms={}",
            started.elapsed().as_millis()
        );
    }
    drop(c);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}
