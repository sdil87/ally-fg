use super::{Frame, Owner};
use crate::window_target::{Bounds, Target};
use windows::{
    core::{Error, Interface, Result},
    Graphics::{
        Capture::*,
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::E_INVALIDARG,
        Graphics::{Direct3D11::*, Dxgi::IDXGIDevice},
        System::WinRT::{Direct3D11::*, *},
    },
};

pub struct Apartment;
impl Apartment {
    pub fn init() -> Result<Self> {
        unsafe {
            RoInitialize(RO_INIT_MULTITHREADED)?;
        }
        let guard = Self;
        if !GraphicsCaptureSession::IsSupported()? {
            return Err(Error::new(
                E_INVALIDARG,
                "Windows Graphics Capture is unavailable",
            ));
        }
        Ok(guard)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            RoUninitialize();
        }
    }
}

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;

pub struct Window {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    device: IDirect3DDevice,
    size: SizeInt32,
    last: i64,
    pub discarded: u64,
    pub invalid_geometry: bool,
}
impl Window {
    pub fn open(device: &ID3D11Device, target: &Target) -> Result<Self> {
        let device: IDirect3DDevice = unsafe {
            CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast()?
        };
        let size = target.item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, FORMAT, 2, size)?;
        let session = pool.CreateCaptureSession(&target.item)?;
        let source = Self {
            pool,
            session,
            device,
            size,
            last: 0,
            discarded: 0,
            invalid_geometry: false,
        };
        source.session.SetIsCursorCaptureEnabled(false)?;
        source.session.StartCapture()?;
        Ok(source)
    }

    // Poll at most two buffers on the renderer thread. No D3D immediate
    // context or references to application state escape into a callback.
    pub fn next_frame(
        &mut self,
        target: &Target,
        client: Bounds,
        frequency: f64,
    ) -> Result<Option<Frame>> {
        let mut latest = None;
        for _ in 0..2 {
            match self.pool.TryGetNextFrame() {
                Ok(frame) => {
                    if let Some(old) = latest.replace(frame) {
                        old.Close()?;
                        self.discarded += 1;
                    }
                }
                // windows-rs 0.58 represents a successful null interface as Error::empty().
                Err(e) if e.code().is_ok() => break,
                Err(e) => return Err(e),
            }
        }
        let Some(frame) = latest else { return Ok(None) };
        let size = frame.ContentSize()?;
        if size.Width <= 0 || size.Height <= 0 || size != self.size {
            self.invalid_geometry = true;
            frame.Close()?;
            self.discarded += 1;
            if size.Width > 0 && size.Height > 0 {
                self.pool.Recreate(&self.device, FORMAT, 2, size)?;
                self.size = size;
            }
            return Ok(None);
        }
        let ts = frame.SystemRelativeTime()?.Duration;
        if ts <= self.last {
            frame.Close()?;
            self.discarded += 1;
            return Ok(None);
        }
        self.last = ts;
        self.invalid_geometry = true;
        let Some((left, top)) =
            client.offset((size.Width as u32, size.Height as u32), target.edges())
        else {
            frame.Close()?;
            self.discarded += 1;
            return Ok(None);
        };
        self.invalid_geometry = false;
        let texture: ID3D11Texture2D = unsafe {
            frame
                .Surface()?
                .cast::<IDirect3DDxgiInterfaceAccess>()?
                .GetInterface()?
        };
        let region = D3D11_BOX {
            left,
            top,
            front: 0,
            right: left + client.width,
            bottom: top + client.height,
            back: 1,
        };
        Ok(Some(Frame {
            texture,
            width: client.width,
            height: client.height,
            qpc: (ts as f64 * frequency / 10_000_000.0).round() as i64,
            owner: Owner::Window(frame, region),
        }))
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
