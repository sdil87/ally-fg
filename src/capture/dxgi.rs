use super::Frame;
use windows::core::{Interface, Result};
use windows::Win32::Graphics::{Direct3D11::*, Dxgi::*};

pub struct Desktop {
    output: IDXGIOutputDuplication,
    pub size: (u32, u32),
}

impl Desktop {
    pub fn open(device: &ID3D11Device) -> Result<Self> {
        unsafe {
            let adapter = device.cast::<IDXGIDevice>()?.GetAdapter()?;
            let output = adapter.EnumOutputs(0)?.cast::<IDXGIOutput1>()?;
            let r = output.GetDesc()?.DesktopCoordinates;
            Ok(Self {
                output: output.DuplicateOutput(device)?,
                size: ((r.right - r.left) as u32, (r.bottom - r.top) as u32),
            })
        }
    }

    pub fn next_frame(&self) -> Result<Option<Frame>> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            if let Err(err) = self.output.AcquireNextFrame(0, &mut info, &mut resource) {
                return if err.code() == DXGI_ERROR_WAIT_TIMEOUT {
                    Ok(None)
                } else {
                    Err(err)
                };
            }
            // Pointer-only updates have no new image. Release every successful acquisition.
            if let Some(r) = resource.filter(|_| info.AccumulatedFrames > 0) {
                if let Ok(texture) = r.cast::<ID3D11Texture2D>() {
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    texture.GetDesc(&mut desc);
                    return Ok(Some(Frame {
                        texture,
                        width: desc.Width,
                        height: desc.Height,
                        qpc: info.LastPresentTime,
                        owner: super::Owner::Desktop(self.output.clone()),
                    }));
                }
            }
            self.output.ReleaseFrame()?;
            Ok(None)
        }
    }
}
