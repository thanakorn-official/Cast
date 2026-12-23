//! Captures the primary display with Windows.Graphics.Capture, cursor included.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use anyhow::{Context, ensure};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, POINT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1,
};
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{Interface, factory};

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
/// One being copied and one for the system to draw into.
const POOL_BUFFERS: i32 = 2;
/// 1 ms, in units of 100 ns: every refresh of the display.
const MIN_INTERVAL: TimeSpan = TimeSpan { duration: 10_000 };

pub struct Capture {
    device: ID3D11Device,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    frame_arrived: i64,
    shared: Arc<Shared>,
}

/// What the frame handler, which runs on a system thread, shares with `Capture`.
struct Shared {
    state: Mutex<State>,
    /// `None` once the capture has stopped.
    on_frame: Mutex<Option<Box<dyn Fn() + Send>>>,
}

struct State {
    size: (u32, u32),
    /// The newest image, in a texture of our own: the pool reuses its textures.
    image: Option<ID3D11Texture2D>,
    /// `image` was handed out, so it must not be written to any more.
    handed_out: bool,
}

impl Capture {
    /// Starts capturing the primary display. `on_frame` runs on a system thread
    /// after each new image; it must be quick, and must not drop the `Capture`.
    pub fn primary(on_frame: impl Fn() + Send + 'static) -> anyhow::Result<Capture> {
        Self::start(None, Box::new(on_frame))
    }

    /// `pool_size` is the first size of the frame pool, normally the display's own.
    fn start(
        pool_size: Option<SizeInt32>,
        on_frame: Box<dyn Fn() + Send>,
    ) -> anyhow::Result<Capture> {
        ensure_com()?;
        ensure!(
            GraphicsCaptureSession::IsSupported()?,
            "screen capture is not supported on this version of Windows"
        );
        // The primary display always contains the origin.
        let monitor = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
        let device = create_device(&adapter_of(monitor)?)?;
        let item: GraphicsCaptureItem = unsafe {
            factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?
                .CreateForMonitor(monitor)
                .context("cannot capture the primary display")?
        };
        let item_size = item.Size()?;
        let pool_size = pool_size.unwrap_or(item_size);

        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                size: dimensions(item_size),
                image: None,
                handed_out: false,
            }),
            on_frame: Mutex::new(Some(on_frame)),
        });
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_device(&device)?,
            FORMAT,
            POOL_BUFFERS,
            pool_size,
        )?;
        let session = pool.CreateCaptureSession(&item)?;
        let handler = {
            let shared = shared.clone();
            let device = device.clone();
            let pool_size = Mutex::new(pool_size);
            TypedEventHandler::new(
                move |pool: windows::core::Ref<Direct3D11CaptureFramePool>, _| {
                    let pool = pool.ok()?;
                    let mut pool_size = lock(&pool_size);
                    let frame = pool.TryGetNextFrame()?;
                    let content = frame.ContentSize()?;
                    let stored = shared.store(&device, &frame)?;
                    frame.Close()?;
                    if content != *pool_size {
                        pool.Recreate(&winrt_device(&device)?, FORMAT, POOL_BUFFERS, content)?;
                        *pool_size = content;
                    }
                    drop(pool_size);
                    if stored && let Some(on_frame) = &*lock(&shared.on_frame) {
                        on_frame();
                    }
                    Ok(())
                },
            )
        };
        let frame_arrived = pool.FrameArrived(&handler)?;
        // From here on, dropping `capture` cleans up after a failure.
        let capture = Capture {
            device,
            pool,
            session,
            frame_arrived,
            shared,
        };
        // Older versions of Windows always draw the yellow border; that is harmless.
        _ = capture.session.SetIsBorderRequired(false);
        // The default of 16 ms makes a 144 Hz display fall to 48 images per second,
        // because it is rounded up to whole refreshes. Versions without this setting
        // have no limit.
        _ = capture.session.SetMinUpdateInterval(MIN_INTERVAL);
        capture
            .session
            .StartCapture()
            .context("cannot start capturing the primary display")?;
        Ok(capture)
    }

    /// The device that owns the captured images, on the primary display's adapter.
    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// The display's current size in pixels.
    pub fn size(&self) -> (u32, u32) {
        lock(&self.shared.state).size
    }

    /// The newest image, as BGRA, or `None` before the first one. Its content never
    /// changes, however long it is kept.
    pub fn latest(&self) -> Option<ID3D11Texture2D> {
        let mut state = lock(&self.shared.state);
        state.handed_out = state.image.is_some();
        state.image.clone()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // Errors mean that it has already stopped.
        _ = self.pool.RemoveFrameArrived(self.frame_arrived);
        _ = self.session.Close();
        _ = self.pool.Close();
        // Waits for a handler that is still running, so `on_frame` never runs after this.
        lock(&self.shared.on_frame).take();
    }
}

impl Shared {
    /// Copies `frame` and makes it the newest image. Returns false for a frame that
    /// was cut off because the display has outgrown the pool; a whole one follows.
    fn store(
        &self,
        device: &ID3D11Device,
        frame: &Direct3D11CaptureFrame,
    ) -> windows::core::Result<bool> {
        let size = dimensions(frame.ContentSize()?);
        let source: ID3D11Texture2D = unsafe {
            frame
                .Surface()?
                .cast::<IDirect3DDxgiInterfaceAccess>()?
                .GetInterface()?
        };
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { source.GetDesc(&mut desc) };

        let mut state = lock(&self.state);
        let resized = state.size != size;
        state.size = size;
        if size.0 > desc.Width || size.1 > desc.Height {
            return Ok(false);
        }
        let image = match &state.image {
            Some(image) if !state.handed_out && !resized => image.clone(),
            _ => create_image(device, size)?,
        };
        let content = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: size.0,
            bottom: size.1,
            back: 1,
        };
        unsafe {
            let context = device.GetImmediateContext()?;
            context.CopySubresourceRegion(&image, 0, 0, 0, 0, &source, 0, Some(&content));
        }
        state.image = Some(image);
        state.handed_out = false;
        Ok(true)
    }
}

/// Keeps COM usable on every thread that has not initialized it itself. This lasts for
/// the life of the process, because the `windows` crate caches COM factories that long.
pub(crate) fn ensure_com() -> windows::core::Result<()> {
    static MTA: OnceLock<windows::core::Result<()>> = OnceLock::new();
    MTA.get_or_init(|| unsafe { CoIncrementMTAUsage() }.map(|_| ()))
        .clone()
}

/// A panic elsewhere cannot leave this module's data half changed.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn dimensions(size: SizeInt32) -> (u32, u32) {
    (size.Width.max(0) as u32, size.Height.max(0) as u32)
}

fn adapter_of(monitor: HMONITOR) -> anyhow::Result<IDXGIAdapter1> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let adapters = (0..).map_while(|i| unsafe { factory.EnumAdapters1(i) }.ok());
    for adapter in adapters {
        let outputs = (0..).map_while(|i| unsafe { adapter.EnumOutputs(i) }.ok());
        for output in outputs {
            if unsafe { output.GetDesc()? }.Monitor == monitor {
                return Ok(adapter);
            }
        }
    }
    anyhow::bail!("no graphics adapter drives the primary display")
}

fn create_device(adapter: &IDXGIAdapter1) -> anyhow::Result<ID3D11Device> {
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .context("cannot create a Direct3D device")?;
    }
    let device = device.context("Direct3D returned no device")?;
    // The frame handler, the encoder and its driver use the device from their own threads.
    unsafe {
        _ = device
            .cast::<ID3D11Multithread>()?
            .SetMultithreadProtected(true);
    }
    Ok(device)
}

/// The same device, as Windows.Graphics.Capture wants it.
fn winrt_device(device: &ID3D11Device) -> windows::core::Result<IDirect3DDevice> {
    unsafe { CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast() }
}

fn create_image(
    device: &ID3D11Device,
    (width, height): (u32, u32),
) -> windows::core::Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32,
        ..Default::default()
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    Ok(texture.expect("CreateTexture2D succeeded"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    /// A pool of the wrong size is what a display that changes its resolution leaves.
    #[test]
    #[ignore = "needs a desktop session"]
    fn follows_a_display_that_no_longer_matches_the_pool() {
        for (w, h) in [(640, 480), (4096, 4096)] {
            let (tx, rx) = mpsc::channel();
            let wrong = SizeInt32 {
                Width: w,
                Height: h,
            };
            let capture = Capture::start(Some(wrong), Box::new(move || _ = tx.send(()))).unwrap();
            rx.recv_timeout(Duration::from_secs(3)).expect("no frame");
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { capture.latest().unwrap().GetDesc(&mut desc) };
            assert_eq!((desc.Width, desc.Height), capture.size());
            assert_ne!(capture.size(), (w as u32, h as u32));
        }
    }
}
