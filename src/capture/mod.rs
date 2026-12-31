mod dxgi;
pub mod wgc;

use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::IDXGIOutputDuplication;

pub use dxgi::Desktop;

pub struct Frame {
    texture: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
    pub qpc: i64,
    owner: Owner,
}

enum Owner {
    Desktop(IDXGIOutputDuplication),
    Window(
        windows::Graphics::Capture::Direct3D11CaptureFrame,
        D3D11_BOX,
    ),
}

impl Frame {
    pub fn copy_to(&self, ctx: &ID3D11DeviceContext, target: &ID3D11Texture2D) {
        unsafe {
            match &self.owner {
                Owner::Desktop(_) => ctx.CopyResource(target, &self.texture),
                Owner::Window(_, region) => {
                    ctx.CopySubresourceRegion(target, 0, 0, 0, 0, &self.texture, 0, Some(region))
                }
            }
        }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        let _ = match &self.owner {
            Owner::Desktop(d) => unsafe { d.ReleaseFrame() },
            Owner::Window(f, _) => f.Close(),
        };
    }
}
