//! Captures one display with Windows.Graphics.Capture, cursor included.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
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
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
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
/// How long new images may fail to arrive in one piece. The next one often makes up for it.
const TOLERANCE: Duration = Duration::from_secs(1);

pub struct Capture {
    shared: Arc<Shared>,
    display: Display,
}

/// What the frame handler, which runs on a system thread, shares with `Capture`.
struct Shared {
    device: ID3D11Device,
    item: GraphicsCaptureItem,
    state: Mutex<State>,
    /// The first failure since the last good image.
    failure: Mutex<Option<(Instant, windows::core::Error)>>,
    /// `None` once the capture has stopped. Its handler holds this while it works.
    stream: Mutex<Option<Stream>>,
    /// `None` once the capture has stopped.
    on_frame: Mutex<Option<Box<dyn Fn() + Send>>>,
}

struct State {
    size: (u32, u32),
    /// The newest image, in a texture of our own: the pool reuses its textures.
    image: Option<ID3D11Texture2D>,
    captured_at: Option<Instant>,
    /// `image` was handed out, so it must not be written to any more.
    handed_out: bool,
}

impl Capture {
    /// Starts capturing the primary display. `on_frame` runs on a system thread
    /// after each new image; it must be quick, and must not drop the `Capture`.
    pub fn primary(on_frame: impl Fn() + Send + 'static) -> anyhow::Result<Capture> {
        Self::monitor(Display::primary().0, on_frame)
    }

    /// Like `primary`, but for the display with the `HMONITOR` `monitor`.
    pub fn monitor(
        monitor: isize,
        on_frame: impl Fn() + Send + 'static,
    ) -> anyhow::Result<Capture> {
        let display = Display(monitor);
        let (device, item) = open(display)?;
        let size = item.Size()?;
        Self::start(display, device, item, size, Box::new(on_frame))
            .context("cannot start capturing the display")
    }

    /// Captures `item`, on `display`, beginning with a frame pool of `pool_size`.
    fn start(
        display: Display,
        device: ID3D11Device,
        item: GraphicsCaptureItem,
        pool_size: SizeInt32,
        on_frame: Box<dyn Fn() + Send>,
    ) -> anyhow::Result<Capture> {
        let shared = Arc::new(Shared {
            device,
            item,
            state: Mutex::new(State {
                size: dimensions(pool_size),
                image: None,
                captured_at: None,
                handed_out: false,
            }),
            failure: Mutex::default(),
            stream: Mutex::new(None),
            on_frame: Mutex::new(Some(on_frame)),
        });
        // Held while starting, so that the first frame does not find it missing.
        let mut stream = lock(&shared.stream);
        *stream = Some(Stream::start(&shared, pool_size)?);
        drop(stream);
        Ok(Capture { shared, display })
    }

    /// The device that owns the captured images, on the display's adapter.
    pub fn device(&self) -> &ID3D11Device {
        &self.shared.device
    }

    /// The `HMONITOR` of the display.
    pub fn monitor_handle(&self) -> isize {
        self.display.0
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

    /// Whether the pointer is in the picture, as it is at first. Before Windows 10 2004 it always is.
    pub fn show_pointer(&self, on: bool) {
        if let Some(stream) = &*lock(&self.shared.stream) {
            _ = stream.session.SetIsCursorCaptureEnabled(on);
        }
    }

    /// When the newest image arrived, or `None` before the first one.
    pub fn captured_at(&self) -> Option<Instant> {
        lock(&self.shared.state).captured_at
    }

    /// Fails if no more images will come, although nothing else would show it: the display
    /// is gone, or the graphics adapter was reset.
    pub fn check(&self) -> anyhow::Result<()> {
        unsafe { self.shared.device.GetDeviceRemovedReason() }
            .context("the graphics adapter was reset or removed")?;
        ensure!(self.display.is_connected(), "the display is gone");
        match &*lock(&self.shared.failure) {
            Some((since, e)) if since.elapsed() >= TOLERANCE => bail!("capturing fails: {e}"),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
impl Capture {
    /// As if no image had arrived in one piece for long, until the next one does.
    pub(crate) fn fail(&self) {
        let error = windows::Win32::Foundation::E_FAIL.into();
        let long_ago = Instant::now() - 2 * TOLERANCE;
        *lock(&self.shared.failure) = Some((long_ago, error));
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let stream = lock(&self.shared.stream).take();
        drop(stream);
        // Waits for a handler that is still running, so `on_frame` never runs after this.
        lock(&self.shared.on_frame).take();
    }
}

/// A running capture with a frame pool of one size. A pool takes only one session, so
/// both are replaced together.
struct Stream {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    frame_arrived: i64,
}

impl Stream {
    fn start(shared: &Arc<Shared>, size: SizeInt32) -> windows::core::Result<Stream> {
        let device = winrt_device(&shared.device)?;
        let pool =
            Direct3D11CaptureFramePool::CreateFreeThreaded(&device, FORMAT, POOL_BUFFERS, size)?;
        let session = pool.CreateCaptureSession(&shared.item)?;
        let handler = {
            let shared = shared.clone();
            TypedEventHandler::new(
                move |pool: windows::core::Ref<Direct3D11CaptureFramePool>, _| {
                    let result = shared.frame_arrived(pool.ok()?, size);
                    let mut failure = lock(&shared.failure);
                    match &result {
                        Ok(()) => *failure = None,
                        Err(e) => _ = failure.get_or_insert_with(|| (Instant::now(), e.clone())),
                    }
                    result
                },
            )
        };
        let frame_arrived = pool.FrameArrived(&handler)?;
        // From here on, dropping `stream` cleans up after a failure.
        let stream = Stream {
            pool,
            session,
            frame_arrived,
        };
        // Older versions of Windows always draw the yellow border; that is harmless.
        _ = stream.session.SetIsBorderRequired(false);
        // The default of 16 ms makes a 144 Hz display fall to 48 images per second,
        // because it is rounded up to whole refreshes. Versions without this setting
        // have no limit.
        _ = stream.session.SetMinUpdateInterval(MIN_INTERVAL);
        stream.session.StartCapture()?;
        Ok(stream)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // Errors mean that it has already stopped.
        _ = self.pool.RemoveFrameArrived(self.frame_arrived);
        _ = self.session.Close();
        _ = self.pool.Close();
    }
}

impl Shared {
    /// Handles a frame from `pool`, which was made for `pool_size`.
    fn frame_arrived(
        self: &Arc<Self>,
        pool: &Direct3D11CaptureFramePool,
        pool_size: SizeInt32,
    ) -> windows::core::Result<()> {
        let mut stream = lock(&self.stream);
        if stream.as_ref().is_none_or(|s| s.pool != *pool) {
            return Ok(());
        }
        let frame = match pool.TryGetNextFrame() {
            // There is none, which is not a failure.
            Err(e) if e.code().is_ok() => return Ok(()),
            frame => frame?,
        };
        let content = frame.ContentSize()?;
        let texture = texture_of(&frame)?;
        let stored = lock(&self.state).store(&self.device, &texture, dimensions(content));
        frame.Close()?;
        let mut old = None;
        if content != pool_size {
            // Recreating only the pool would lose the frames in it, and a still screen
            // makes no more. A new stream always starts with a frame.
            old = stream.replace(Stream::start(self, content)?);
        }
        drop(stream);
        drop(old);
        // Only now, so that a failed copy does not keep the new stream from starting.
        if stored? && let Some(on_frame) = &*lock(&self.on_frame) {
            on_frame();
        }
        Ok(())
    }
}

impl State {
    /// Copies the frame of `size` in `source` and makes it the newest image. Returns
    /// false for a frame that was cut off because the display has outgrown the pool.
    fn store(
        &mut self,
        device: &ID3D11Device,
        source: &ID3D11Texture2D,
        size: (u32, u32),
    ) -> windows::core::Result<bool> {
        let source_size = texture_size(source);
        self.size = size;
        if size.0 > source_size.0 || size.1 > source_size.1 {
            return Ok(false);
        }
        let image = match &self.image {
            Some(image) if !self.handed_out && texture_size(image) == size => image.clone(),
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
            context.CopySubresourceRegion(&image, 0, 0, 0, 0, source, 0, Some(&content));
        }
        self.image = Some(image);
        self.captured_at = Some(Instant::now());
        self.handed_out = false;
        Ok(true)
    }
}

/// A display's `HMONITOR`, which itself cannot be sent to other threads.
#[derive(Clone, Copy)]
struct Display(isize);

impl Display {
    fn primary() -> Display {
        // The primary display always contains the origin.
        let monitor = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
        Display(monitor.0 as isize)
    }

    fn monitor(self) -> HMONITOR {
        HMONITOR(self.0 as _)
    }

    fn is_connected(self) -> bool {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetMonitorInfoW(self.monitor(), &mut info) }.as_bool()
    }
}

/// What captures `display`, and a device on the adapter that drives it.
fn open(display: Display) -> anyhow::Result<(ID3D11Device, GraphicsCaptureItem)> {
    ensure_com()?;
    ensure!(
        GraphicsCaptureSession::IsSupported()?,
        "screen capture is not supported on this version of Windows"
    );
    let monitor = display.monitor();
    let adapter = adapter_of(monitor)?;
    let item: GraphicsCaptureItem = unsafe {
        factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?
            .CreateForMonitor(monitor)
            .context("cannot capture the display")?
    };
    // Last, because it takes the longest and the others can fail for a while.
    Ok((create_device(&adapter)?, item))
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

fn texture_size(texture: &ID3D11Texture2D) -> (u32, u32) {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };
    (desc.Width, desc.Height)
}

fn texture_of(frame: &Direct3D11CaptureFrame) -> windows::core::Result<ID3D11Texture2D> {
    unsafe {
        frame
            .Surface()?
            .cast::<IDirect3DDxgiInterfaceAccess>()?
            .GetInterface()
    }
}

pub(crate) fn adapter_of(monitor: HMONITOR) -> anyhow::Result<IDXGIAdapter1> {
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
    anyhow::bail!("no graphics adapter drives the display")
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
    use windows::Win32::Foundation::{E_FAIL, HWND};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;

    const SMALL: (u32, u32) = (640, 480);
    const LARGE: (u32, u32) = (1920, 1080);

    fn primary_device() -> ID3D11Device {
        open(Display::primary()).unwrap().0
    }

    /// State with a newest image of `size` that `latest` has not handed out.
    fn with_unclaimed_image(device: &ID3D11Device, size: (u32, u32)) -> State {
        State {
            size,
            image: Some(create_image(device, size).unwrap()),
            captured_at: None,
            handed_out: false,
        }
    }

    fn image_size(state: &State) -> (u32, u32) {
        texture_size(state.image.as_ref().unwrap())
    }

    #[test]
    #[ignore = "needs a graphics adapter"]
    fn unclaimed_image_is_replaced_when_the_display_grows() {
        let device = primary_device();
        let mut state = with_unclaimed_image(&device, SMALL);
        // The pool still has the old size, so the first frame is cut off.
        let cut_off = create_image(&device, SMALL).unwrap();
        assert!(!state.store(&device, &cut_off, LARGE).unwrap());
        assert_eq!(state.size, LARGE);
        let whole = create_image(&device, LARGE).unwrap();
        assert!(state.store(&device, &whole, LARGE).unwrap());
        assert_eq!((state.size, image_size(&state)), (LARGE, LARGE));
    }

    #[test]
    #[ignore = "needs a graphics adapter"]
    fn unclaimed_image_is_replaced_when_the_display_shrinks() {
        let device = primary_device();
        let mut state = with_unclaimed_image(&device, LARGE);
        // A smaller display is whole even in a pool of the old size.
        let old_pool = create_image(&device, LARGE).unwrap();
        assert!(state.store(&device, &old_pool, SMALL).unwrap());
        assert_eq!((state.size, image_size(&state)), (SMALL, SMALL));
    }

    /// A window that never changes by itself, unlike the display.
    struct StillWindow(HWND);

    impl StillWindow {
        fn new() -> StillWindow {
            let window = unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    w!("CastNoah test"),
                    WS_POPUP | WS_VISIBLE,
                    100,
                    100,
                    300,
                    200,
                    None,
                    None,
                    None,
                    None,
                )
            };
            StillWindow(window.unwrap())
        }

        fn item(&self) -> GraphicsCaptureItem {
            unsafe {
                factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                    .unwrap()
                    .CreateForWindow(self.0)
                    .unwrap()
            }
        }

        fn resize(&self, w: i32, h: i32) {
            let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
            unsafe { SetWindowPos(self.0, None, 0, 0, w, h, flags).unwrap() };
        }
    }

    impl Drop for StillWindow {
        fn drop(&mut self) {
            _ = unsafe { DestroyWindow(self.0) };
        }
    }

    /// Waits until images stop coming and returns how many came.
    fn settle(images: &mpsc::Receiver<()>) -> usize {
        settle_within(images, Duration::from_secs(10))
    }

    fn settle_within(images: &mpsc::Receiver<()>, limit: Duration) -> usize {
        let start = Instant::now();
        let mut count = 0;
        while images.recv_timeout(Duration::from_millis(500)).is_ok() {
            count += 1;
            assert!(
                start.elapsed() < limit,
                "images still come after {limit:?}, {count} so far: something keeps drawing"
            );
        }
        count
    }

    #[test]
    #[should_panic(expected = "images still come after 1s")]
    fn settle_gives_up_when_images_keep_coming() {
        let (tx, rx) = mpsc::channel();
        // Ends by itself, so that a `settle` without a limit fails too.
        std::thread::spawn(move || {
            for _ in 0..30 {
                _ = tx.send(());
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        settle_within(&rx, Duration::from_secs(1));
    }

    /// Starts with pools that do not fit, as after a change of resolution.
    fn ends_with_a_whole_image(device: ID3D11Device, item: GraphicsCaptureItem) {
        let size = dimensions(item.Size().unwrap());
        for (w, h) in [(100, 100), (4096, 4096)] {
            let wrong = SizeInt32 {
                Width: w,
                Height: h,
            };
            let (tx, rx) = mpsc::channel();
            let on_frame = Box::new(move || _ = tx.send(()));
            let capture = Capture::start(
                Display::primary(),
                device.clone(),
                item.clone(),
                wrong,
                on_frame,
            )
            .unwrap();
            rx.recv_timeout(Duration::from_secs(3))
                .unwrap_or_else(|_| panic!("no whole image from a {w}x{h} pool"));
            assert_eq!(capture.size(), size);
            assert_eq!(texture_size(&capture.latest().unwrap()), size);
        }
    }

    #[test]
    #[ignore = "needs a desktop session"]
    fn display_that_does_not_fit_the_pool_ends_with_a_whole_image() {
        let (device, item) = open(Display::primary()).unwrap();
        ends_with_a_whole_image(device, item);
    }

    /// Nothing changes here after the first frame, so waiting for a change would fail.
    #[test]
    #[ignore = "needs a desktop session"]
    fn still_screen_that_does_not_fit_the_pool_ends_with_a_whole_image() {
        let window = StillWindow::new();
        ends_with_a_whole_image(primary_device(), window.item());
    }

    #[test]
    fn tells_whether_a_display_is_connected() {
        assert!(Display::primary().is_connected());
        assert!(!Display(0x1234_5678).is_connected());
    }

    #[test]
    #[ignore = "needs a desktop session"]
    fn reports_failures_that_do_not_pass() {
        let capture = Capture::primary(|| ()).unwrap();
        capture.check().unwrap();
        // So that no good image comes between.
        drop(lock(&capture.shared.stream).take());
        let failed_for = |time: Duration| {
            let error = windows::core::Error::from_hresult(E_FAIL);
            *lock(&capture.shared.failure) = Some((Instant::now() - time, error));
            capture.check()
        };
        assert!(failed_for(Duration::ZERO).is_ok());
        assert!(failed_for(TOLERANCE).is_err());
    }

    #[test]
    #[ignore = "needs a desktop session"]
    fn follows_a_screen_that_is_resized_while_capturing() {
        let window = StillWindow::new();
        let (tx, rx) = mpsc::channel();
        let on_frame = Box::new(move || _ = tx.send(()));
        let item = window.item();
        let size = item.Size().unwrap();
        let capture =
            Capture::start(Display::primary(), primary_device(), item, size, on_frame).unwrap();
        // The images in between are not taken, as when the sender is slower.
        settle(&rx);
        for (w, h) in [(700, 500), (200, 150)] {
            let before = capture.size();
            window.resize(w, h);
            assert!(settle(&rx) > 0, "no image after resizing to {w}x{h}");
            let expected = dimensions(window.item().Size().unwrap());
            assert_ne!(capture.size(), before);
            assert_eq!(capture.size(), expected);
            assert_eq!(image_size(&lock(&capture.shared.state)), expected);
        }
        // The replaced streams let go of what their handlers shared.
        let shared = Arc::downgrade(&capture.shared);
        drop(capture);
        assert_eq!(shared.strong_count(), 0);
    }
}
