//! Portal chooser owns source selection. PipeWire remote is scoped to the session.
use anyhow::{Result, ensure};
use std::{
    io::{ErrorKind, Read, Write},
    os::fd::AsRawFd,
    process::{Child, Command, Stdio},
};
#[derive(Clone)]
pub struct Target {
    pub name: String,
    pub handle: usize,
    pub monitor: bool,
}
pub fn targets() -> Vec<Target> {
    vec![Target {
        name: crate::i18n::t("screen_or_window_system_picker").into(),
        handle: 1,
        monitor: true,
    }]
}
pub struct Source {
    child: Child,
    pending: bool,
    buf: Vec<u8>,
}
impl Drop for Source {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Source {
    pub fn start(_: Target) -> Result<Self> {
        let child = Command::new("/usr/bin/python3")
            .args(["-I", "-u", "-c", include_str!("portal.py")])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let source = Self {
            child,
            pending: false,
            buf: Vec::new(),
        };
        unsafe extern "C" {
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        let fd = source.child.stdout.as_ref().unwrap().as_raw_fd();
        // O_NONBLOCK on the read end only. Stop must also work while the chooser is open.
        ensure!(unsafe { fcntl(fd, 4, 2048i32) } == 0, "pipe");
        Ok(source)
    }
    pub fn next(&mut self, small: bool, rgb: &mut Vec<u8>) -> Result<Option<(u32, u32)>> {
        ensure!(
            self.child.try_wait()?.is_none(),
            crate::i18n::t("sharing_ended")
        );
        if !self.pending {
            self.child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(&[small as u8])?;
            self.pending = true;
        }
        let mut block = [0; 32768];
        loop {
            match self.child.stdout.as_mut().unwrap().read(&mut block) {
                Ok(0) => anyhow::bail!(crate::i18n::t("portal_closed")),
                Ok(n) => self.buf.extend_from_slice(&block[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(None),
                Err(e) => return Err(e.into()),
            }
            if self.buf.len() >= 4 {
                let w = u16::from_le_bytes(self.buf[..2].try_into()?) as u32;
                let h = u16::from_le_bytes(self.buf[2..4].try_into()?) as u32;
                ensure!(w <= 1280 && h <= 720, crate::i18n::t("portal_frame_size"));
                let size = 4 + (w * h * 3) as usize;
                ensure!(
                    self.buf.len() <= size,
                    crate::i18n::t("unexpected_portal_data")
                );
                if self.buf.len() == size {
                    self.pending = false;
                    if w * h == 0 {
                        self.buf.clear();
                        return Ok(None);
                    }
                    rgb.clear();
                    rgb.extend_from_slice(&self.buf[4..]);
                    self.buf.clear();
                    return Ok(Some((w, h)));
                }
            }
        }
    }
}
