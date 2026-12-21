//! Explicitly selected Windows Graphics Capture target. No desktop fallback.
use crate::net::Shared;
use anyhow::{Context, Result, ensure};
use std::{
    sync::atomic::Ordering::Relaxed,
    time::{Duration, Instant},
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
#[derive(Clone)]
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
            name: format!(
                "Монитор {} · {} × {}",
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
pub const MAX: usize = 384 * 1024;
pub fn decode(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32)> {
    use image::ImageDecoder;
    ensure!(bytes.len() <= MAX, "Размер показа");
    let d = image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Jpeg)
        .into_decoder()?;
    let (w, h) = d.dimensions();
    ensure!(
        w <= 1280 && h <= 720 && w > 0 && h > 0,
        "Размер изображения"
    );
    Ok((
        image::DynamicImage::from_decoder(d)?.into_rgb8().into_raw(),
        w,
        h,
    ))
}
fn encode(rgb: &[u8], w: u32, h: u32, quality: u8) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut data, quality).encode(
        rgb,
        w,
        h,
        image::ExtendedColorType::Rgb8,
    )?;
    ensure!(data.len() <= MAX, "Большой кадр");
    Ok(data)
}
pub fn preview(c: Shared, t: Target, profile: i32) -> Result<()> {
    ensure!(
        c.sound.destinations().is_some() && c.sound.share_owner().is_none(),
        "Нужен активный звонок без другой демонстрации."
    );
    ensure!(
        targets()
            .iter()
            .any(|v| v.handle == t.handle && v.monitor == t.monitor && v.name == t.name),
        "Обновите список источников"
    );
    c.sound.stop_share();
    let token = c.sound.preview.load(Relaxed);
    let rt = tokio::runtime::Handle::current();
    std::thread::Builder::new().name("screen".into()).spawn(move||{
    let result=unsafe{RoInitialize(RO_INIT_MULTITHREADED)};
    if result.is_err(){c.notice("Захват Windows недоступен");return}
    let res=capture(&c,t,profile,token,rt);
    unsafe{RoUninitialize()}
    if c.sound.preview.load(Relaxed)==token{
        c.sound.stop_share();
        if res.is_err(){c.notice("Показ остановлен. Проверьте окно, видеодрайвер и доступ к захвату Windows.");}
        c.changed()
    }
 })?;
    Ok(())
}
fn capture(
    c: &Shared,
    t: Target,
    profile: i32,
    token: usize,
    rt: tokio::runtime::Handle,
) -> Result<()> {
    ensure!(GraphicsCaptureSession::IsSupported()?, "Нет WGC");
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
    ensure!(valid(size.Width, size.Height), "Размер");
    let fmt = DirectXPixelFormat::B8G8R8A8UIntNormalized;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&surface, fmt, 2, size)?;
    let session = pool.CreateCaptureSession(&item)?;
    session.StartCapture()?;
    let mut stage: Option<ID3D11Texture2D> = None;
    let mut rgb = Vec::new();
    let mut previous = None;
    let mut send_last = false;
    let mut slow = 0u8;
    let mut last = Instant::now();
    let mut active = Instant::now();
    let mut retry: Option<Instant> = None;
    let mut jpeg = Vec::new();
    let mut viewers = Vec::new();
    while c.sound.preview.load(Relaxed) == token {
        let start = Instant::now();
        let sharing = c.sound.sharing.load(Relaxed);
        let fps = if !sharing {
            5
        } else if slow > 4 {
            8
        } else if active.elapsed().as_secs() > 2 {
            5
        } else {
            match profile {
                0 => 12,
                2 => 30,
                _ => 15,
            }
        };
        std::thread::sleep(Duration::from_millis(1000 / fps));
        if c.sound.preview.load(Relaxed) != token {
            break;
        }
        if !t.monitor && unsafe { user::IsWindow(t.handle as _) } == 0 {
            break;
        }
        let Some((nonce, peers)) = c.sound.destinations() else {
            break;
        };
        let mut fresh = false;
        if let Ok(f) = pool.TryGetNextFrame() {
            last = Instant::now();
            let cur = f.ContentSize()?;
            if cur.Width != size.Width || cur.Height != size.Height {
                f.Close()?;
                ensure!(valid(cur.Width, cur.Height), "Размер");
                pool.Recreate(&surface, fmt, 2, cur)?;
                size = cur;
                stage = None;
                continue;
            }
            let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
            let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
            let mut d = D3D11_TEXTURE2D_DESC::default();
            unsafe { texture.GetDesc(&mut d) };
            ensure!(
                d.Width == size.Width as u32 && d.Height == size.Height as u32,
                "Размер поверхности"
            );
            if stage.is_none() {
                d.Usage = D3D11_USAGE_STAGING;
                d.BindFlags = 0;
                d.MiscFlags = 0;
                d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                unsafe { dev.CreateTexture2D(&d, None, Some(&mut stage))? }
            }
            let copy = stage.as_ref().context("Кадр")?;
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                ctx.CopyResource(copy, &texture);
                ctx.Map(copy, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            }
            let hh = if profile == 0 || slow > 3 { 480 } else { 720 };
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
            f.Close()?;
            let hash = (blake3::hash(&rgb), w, h);
            if previous != Some(hash) {
                active = Instant::now();
                previous = Some(hash);
                fresh = true;
                if c.sound.preview.load(Relaxed) != token {
                    break;
                }
                *c.sound.latest.lock().unwrap() = Some((rgb.clone(), w as u32, h as u32));
            }
        }
        ensure!(last.elapsed().as_secs() < 45, "Источник не отвечает");
        if sharing
            && (fresh
                || !send_last
                || viewers != peers
                || retry.is_some_and(|d| d <= Instant::now()))
            && !rgb.is_empty()
        {
            if let Some((_, w, h)) = previous {
                if fresh || !send_last {
                    jpeg = encode(&rgb, w as u32, h as u32, if slow > 2 { 45 } else { 70 })
                        .or_else(|_| encode(&rgb, w as u32, h as u32, 32))?;
                }
                let jobs = peers
                    .iter()
                    .filter_map(|id| c.sound.media_connection(c, id, nonce))
                    .map(|conn| {
                        let data = &jpeg;
                        async move {
                            tokio::time::timeout(Duration::from_millis(280), async {
                                let mut stream = conn.open_uni().await?;
                                stream.set_priority(-5)?;
                                stream.write_all(&nonce).await?;
                                stream.write_all(b"PTSC").await?;
                                stream.write_all(data).await?;
                                stream.finish()?;
                                let _ = stream.stopped().await?;
                                Ok::<_, anyhow::Error>(())
                            })
                            .await
                        }
                    });
                if !c.sound.sharing.load(Relaxed) || c.sound.preview.load(Relaxed) != token {
                    break;
                }
                let result = rt.block_on(futures_util::future::join_all(jobs));
                send_last =
                    result.len() == peers.len() && result.iter().all(|v| matches!(v, Ok(Ok(()))));
                if viewers != peers {
                    retry = Some(Instant::now() + Duration::from_millis(600));
                } else if retry.is_some_and(|d| d <= Instant::now()) {
                    retry = None;
                }
                viewers = peers;
                slow = if !send_last || start.elapsed().as_millis() > 1900 / fps as u128 {
                    (slow + 1).min(8)
                } else {
                    slow.saturating_sub(1)
                };
            }
        }
    }
    session.Close()?;
    pool.Close()?;
    Ok(())
}
