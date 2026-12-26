//! Windows camera. The caller has already explicitly started or accepted a video call.
use crate::net::{Event, Shared};
#[cfg(windows)]
use anyhow::Context;
use anyhow::{Result, ensure};
use image::{ImageDecoder, ImageReader};
use iroh::endpoint::Connection;
use std::{io::Cursor, time::Duration};
#[cfg(windows)]
use windows::{
    Graphics::Imaging::BitmapSize,
    Media::{
        Capture::{Frames::*, *},
        MediaProperties::MediaEncodingSubtypes,
    },
    Storage::Streams::{Buffer, DataReader},
    Win32::System::WinRT::*,
};
pub const W: u32 = 320;
pub const H: u32 = 180;
const MAX: usize = 64 * 1024;
#[cfg(any(windows, test))]
pub fn jpg(rgb: &[u8]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 65).encode(
        rgb,
        W,
        H,
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(bytes)
}
pub fn read_jpg(bytes: &[u8]) -> Result<Vec<u8>> {
    ensure!(bytes.len() <= MAX, crate::i18n::t("frame_limit"));
    let d =
        ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Jpeg).into_decoder()?;
    ensure!(
        d.dimensions() == (W, H),
        crate::i18n::t("invalid_frame_size_2")
    );
    Ok(image::DynamicImage::from_decoder(d)?.into_rgb8().into_raw())
}
#[cfg(not(windows))]
pub fn camera(c: Shared, _: String, _: [u8; 8], _: Connection, _: tokio::runtime::Handle) {
    c.sound
        .camera
        .store(false, std::sync::atomic::Ordering::Relaxed);
    c.notice(crate::i18n::t(
        "camera_transmission_unavailable_on_this_platform",
    ))
}
#[cfg(windows)]
pub fn camera(
    c: Shared,
    id: String,
    nonce: [u8; 8],
    conn: Connection,
    handle: tokio::runtime::Handle,
) {
    let _ = std::thread::Builder::new()
        .name("video".into())
        .spawn(move || {
            if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                c.notice(crate::i18n::t("camera_unavailable"));
                return;
            }
            let result = (|| -> Result<()> {
                let m = MediaCapture::new()?;
                let settings = MediaCaptureInitializationSettings::new()?;
                settings.SetStreamingCaptureMode(StreamingCaptureMode::Video)?;
                settings.SetMemoryPreference(MediaCaptureMemoryPreference::Cpu)?;
                settings.SetSharingMode(MediaCaptureSharingMode::SharedReadOnly)?;
                m.InitializeWithSettingsAsync(&settings)?.join()?;
                let source = m
                    .FrameSources()?
                    .into_iter()
                    .filter_map(|pair| pair.Value().ok())
                    .find(|x| {
                        x.Info().and_then(|i| i.SourceKind()).ok()
                            == Some(MediaFrameSourceKind::Color)
                    })
                    .context(crate::i18n::t("no_camera"))?;
                let reader = m
                    .CreateFrameReaderWithSubtypeAndSizeAsync(
                        &source,
                        &MediaEncodingSubtypes::Bgra8()?,
                        BitmapSize {
                            Width: W,
                            Height: H,
                        },
                    )?
                    .join()?;
                ensure!(
                    reader.StartAsync()?.join()? == MediaFrameReaderStartStatus::Success,
                    crate::i18n::t("camera_error")
                );
                let buf = Buffer::Create(W * H * 4)?;
                let mut data = vec![0; (W * H * 4) as usize];
                while c.sound.video_allowed(&id, &nonce)
                    && c.sound.camera.load(std::sync::atomic::Ordering::Relaxed)
                    && conn.close_reason().is_none()
                {
                    std::thread::sleep(Duration::from_millis(100));
                    let Ok(frame) = reader.TryAcquireLatestFrame() else {
                        continue;
                    };
                    let bitmap = frame.VideoMediaFrame()?.SoftwareBitmap()?;
                    bitmap.CopyToBuffer(&buf)?;
                    DataReader::FromBuffer(&buf)?.ReadBytes(&mut data)?;
                    bitmap.Close()?;
                    frame.Close()?;
                    let mut rgb = Vec::with_capacity((W * H * 3) as usize);
                    for pixel in data.as_chunks::<4>().0 {
                        rgb.extend([pixel[2], pixel[1], pixel[0]]);
                    }
                    let jpeg = jpg(&rgb)?;
                    if jpeg.len() > MAX
                        || !c.sound.camera.load(std::sync::atomic::Ordering::Relaxed)
                        || !c.sound.video_allowed(&id, &nonce)
                    {
                        continue;
                    }
                    handle.block_on(async {
                        tokio::time::timeout(Duration::from_secs(2), async {
                            let mut stream = conn.open_uni().await?;
                            stream.set_priority(-5)?;
                            stream.write_all(&nonce).await?;
                            stream.write_all(&jpeg).await?;
                            stream.finish()?;
                            let _ = stream.stopped().await;
                            Ok::<_, anyhow::Error>(())
                        })
                        .await?
                    })?;
                }
                reader.StopAsync()?.join()?;
                reader.Close()?;
                m.Close()?;
                Ok(())
            })();
            unsafe { RoUninitialize() }
            if result.is_err() && c.sound.video_allowed(&id, &nonce) {
                c.notice(crate::i18n::t("no_video_check_camera_and_windows"))
            }
        });
}
pub async fn incoming(c: &Shared, id: &str, conn: &Connection) -> Result<()> {
    let mut last = std::time::Instant::now() - Duration::from_secs(1);
    loop {
        let mut stream = conn.accept_uni().await?;
        let mut nonce = [0; 8];
        // One reset or overdue frame must not tear down the audio and chat transport.
        if !matches!(
            tokio::time::timeout(Duration::from_secs(4), stream.read_exact(&mut nonce)).await,
            Ok(Ok(_))
        ) {
            continue;
        }
        if &nonce == crate::sound::CONTROL {
            if let Ok(Ok(b)) =
                tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(1000)).await
                && matches!(b.first(), Some(20..=22))
            {
                c.sound.packet(c, id, conn, &b);
            }
            continue;
        }
        let sharing = c.sound.incoming_screen(id, &nonce);
        let camera = c.sound.video_allowed(id, &nonce);
        if !(sharing || camera)
            || last.elapsed() < Duration::from_millis(if sharing { 20 } else { 65 })
        {
            continue;
        }
        let Ok(Ok(data)) = tokio::time::timeout(
            Duration::from_secs(3),
            stream.read_to_end(crate::screen::MAX + 4),
        )
        .await
        else {
            continue;
        };
        last = std::time::Instant::now();
        if let Some(data) = data.strip_prefix(b"PTSC") {
            if sharing
                && let Ok(pixels) = crate::screen::decode(data)
                && c.sound.incoming_screen(id, &nonce)
            {
                *c.sound.latest.lock().unwrap() = Some(pixels);
            }
            continue;
        }
        if !camera {
            continue;
        }
        if let Ok(rgb) = read_jpg(&data) {
            (c.emit)(Event::Video(rgb))
        }
    }
}
