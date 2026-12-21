use anyhow::Result;
#[derive(Clone)]
pub struct Target {
    pub name: String,
    pub handle: usize,
    pub monitor: bool,
}
pub fn targets() -> Vec<Target> {
    vec![Target {
        name: "MediaProjection".into(),
        handle: 1,
        monitor: true,
    }]
}
pub struct Source;
impl Source {
    pub fn start(_: Target) -> Result<Self> {
        Ok(Self)
    }
    pub fn next(&mut self, _: bool, rgb: &mut Vec<u8>) -> Result<Option<(u32, u32)>> {
        if let Some((mut frame, w, h)) = crate::android::take_frame() {
            std::mem::swap(rgb, &mut frame);
            return Ok(Some((w, h)));
        }
        Ok(None)
    }
}
impl Drop for Source {
    fn drop(&mut self) {
        crate::android::take_frame();
    }
}
