//! Explicitly selected screen capture target. No desktop fallback.
use crate::net::Shared;
use anyhow::{Result, ensure};
use std::{
    sync::atomic::Ordering::Relaxed,
    time::{Duration, Instant},
};
#[cfg(windows)]
#[path = "platform/windows_capture.rs"]
mod backend;
#[cfg(target_os = "linux")]
#[path = "platform/linux_capture.rs"]
mod backend;
#[cfg(target_os = "android")]
#[path = "platform/android_capture.rs"]
mod backend;
#[cfg(all(windows, feature = "ui-audit"))]
pub use backend::PID;
#[cfg(windows)]
pub use backend::child;
pub use backend::{Target, targets};
pub const MAX: usize = 384 * 1024;
pub fn decode(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32)> {
    use image::ImageDecoder;
    ensure!(bytes.len() <= MAX, crate::i18n::t("stream_size"));
    let d = image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Jpeg)
        .into_decoder()?;
    let (w, h) = d.dimensions();
    ensure!(
        w <= 1280 && h <= 720 && w > 0 && h > 0,
        crate::i18n::t("image_size")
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
    ensure!(data.len() <= MAX, crate::i18n::t("large_frame"));
    Ok(data)
}
pub static WORKERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
struct Active;
impl Drop for Active {
    fn drop(&mut self) {
        WORKERS.fetch_sub(1, Relaxed);
    }
}
pub fn preview(c: Shared, t: Target, profile: i32) -> Result<()> {
    ensure!(
        c.sound.destinations().is_some() && c.sound.share_owner().is_none(),
        crate::i18n::t("an_active_call_with_no_other")
    );
    ensure!(
        targets()
            .iter()
            .any(|v| v.handle == t.handle && v.monitor == t.monitor && v.name == t.name),
        crate::i18n::t("refresh_source_list")
    );
    c.sound.stop_share();
    let token = c.sound.preview.load(Relaxed);
    let rt = tokio::runtime::Handle::current();
    std::thread::Builder::new()
        .name("screen".into())
        .spawn(move || {
            WORKERS.fetch_add(1, Relaxed);
            let _active = Active;
            let res = capture(&c, t, profile, token, rt);
            if c.sound.preview.load(Relaxed) == token {
                c.sound.stop_share();
                if res.is_err() {
                    c.notice(crate::i18n::t("sharing_stopped_check_the_window_video"));
                }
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
    let mut source = backend::Source::start(t)?;
    #[cfg(windows)]
    source.watch(c, token, &rt);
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
        let Some((nonce, peers)) = c.sound.destinations() else {
            break;
        };
        let mut fresh = false;
        if let Some((w, h)) = source.next(profile == 0 || slow > 3, &mut rgb)? {
            last = Instant::now();
            let hash = (blake3::hash(&rgb), w, h);
            if previous != Some(hash) {
                active = Instant::now();
                previous = Some(hash);
                fresh = true;
                jpeg.clear();
                let mut latest = c.sound.latest.lock().unwrap();
                if c.sound.preview.load(Relaxed) != token {
                    break;
                }
                if let Some(frame) = latest.as_mut() {
                    frame.0.clone_from(&rgb);
                    frame.1 = w;
                    frame.2 = h;
                } else {
                    *latest = Some((rgb.clone(), w, h));
                }
            }
        }
        ensure!(
            last.elapsed().as_secs() < 45,
            crate::i18n::t("source_unresponsive")
        );
        if sharing
            && (fresh
                || !send_last
                || viewers != peers
                || retry.is_some_and(|d| d <= Instant::now()))
            && !rgb.is_empty()
            && let Some((_, w, h)) = previous
        {
            if jpeg.is_empty() {
                jpeg = encode(&rgb, w, h, if slow > 2 { 45 } else { 70 })
                    .or_else(|_| encode(&rgb, w, h, 32))?;
            }
            let jobs = peers
                .iter()
                .filter(|id| c.sound.supports(id, 4))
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
                            ensure!(stream.stopped().await?.is_none(), "SCREEN_STREAM_STOPPED");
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
    Ok(())
}
