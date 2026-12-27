//! Decodes the pictures of another PC's screen and draws them into a window.

use std::mem::ManuallyDrop;

use anyhow::{Context, bail, ensure};
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::Interface;

use crate::capture::ensure_com;
use crate::encoder::{MediaFoundation, to_rect};
use crate::layout::{Rect, letterbox};

/// The graphics card that decodes and draws.
pub(crate) fn device() -> anyhow::Result<ID3D11Device> {
    ensure_com()?;
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .context("cannot create a Direct3D device")?;
        let device = device.context("Direct3D returned no device")?;
        // The decoder uses it from threads of its own.
        _ = device
            .cast::<ID3D11Multithread>()?
            .SetMultithreadProtected(true);
        Ok(device)
    }
}

/// One picture on the graphics card.
pub(crate) struct Decoded {
    pub seq: u32,
    /// Of the part that shows something. The texture may be a little larger.
    pub size: (u32, u32),
    texture: ID3D11Texture2D,
    /// Which one of the textures in it.
    index: u32,
    /// Keeps the decoder from drawing over it.
    _sample: Option<IMFSample>,
}

/// Microsoft's H.264 decoder, on the graphics card if that can do it.
pub(crate) struct Decoder {
    transform: IMFTransform,
    device: ID3D11Device,
    size: (u32, u32),
    /// Where pictures go that the decoder leaves in main memory.
    upload: Option<ID3D11Texture2D>,
    _manager: Option<IMFDXGIDeviceManager>,
    _media: MediaFoundation,
}

impl Decoder {
    pub fn new(device: &ID3D11Device, size: (u32, u32), fps: u32) -> anyhow::Result<Decoder> {
        Self::with(device, size, fps, true)
    }

    fn with(
        device: &ID3D11Device,
        size: (u32, u32),
        fps: u32,
        on_card: bool,
    ) -> anyhow::Result<Decoder> {
        ensure_com()?;
        let media = MediaFoundation::start()?;
        unsafe {
            let transform: IMFTransform =
                CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)
                    .context("Windows has no H.264 decoder")?;
            // Without it, pictures would come several late.
            transform
                .GetAttributes()?
                .SetUINT32(&MF_LOW_LATENCY, 1)
                .context("low latency mode rejected")?;
            let manager = if on_card {
                on_the_card(&transform, device)
                    .inspect_err(|e| eprintln!("decoding without the graphics card: {e:#}"))
                    .ok()
            } else {
                None
            };
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            let pair = |(high, low): (u32, u32)| u64::from(high) << 32 | u64::from(low);
            input.SetUINT64(&MF_MT_FRAME_SIZE, pair(size))?;
            input.SetUINT64(&MF_MT_FRAME_RATE, pair((fps.max(1), 1)))?;
            transform
                .SetInputType(0, &input, 0)
                .context("the decoder does not take these pictures")?;
            let decoder = Decoder {
                transform,
                device: device.clone(),
                size,
                upload: None,
                _manager: manager,
                _media: media,
            };
            decoder.choose_output()?;
            Ok(decoder)
        }
    }

    fn choose_output(&self) -> anyhow::Result<()> {
        for index in 0.. {
            let output = unsafe { self.transform.GetOutputAvailableType(0, index) }
                .context("the decoder makes no NV12")?;
            if unsafe { output.GetGUID(&MF_MT_SUBTYPE)? } == MFVideoFormat_NV12 {
                unsafe { self.transform.SetOutputType(0, &output, 0)? };
                break;
            }
        }
        Ok(())
    }

    /// Returns the newest picture that is ready, which may be an earlier one or none.
    pub fn decode(&mut self, seq: u32, data: &[u8]) -> anyhow::Result<Option<Decoded>> {
        let sample = unsafe {
            let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut to = std::ptr::null_mut();
            buffer.Lock(&mut to, None, None)?;
            // SAFETY: the buffer was made with this length.
            to.copy_from_nonoverlapping(data.as_ptr(), data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(data.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            // It comes out with the picture.
            sample.SetSampleTime(i64::from(seq))?;
            sample
        };
        let mut newest = None;
        // It takes nothing more while pictures wait to be fetched.
        loop {
            match unsafe { self.transform.ProcessInput(0, &sample, 0) } {
                Ok(()) => break,
                Err(e) if e.code() == MF_E_NOTACCEPTING => {
                    let fetched = self.fetch()?;
                    ensure!(fetched.is_some(), "the decoder is stuck");
                    newest = fetched;
                }
                Err(e) => return Err(e).context("a picture could not be decoded"),
            }
        }
        while let Some(picture) = self.fetch()? {
            newest = Some(picture);
        }
        Ok(newest)
    }

    fn fetch(&mut self) -> anyhow::Result<Option<Decoded>> {
        // Once for each change of the format.
        for _ in 0..4 {
            let info = unsafe { self.transform.GetOutputStreamInfo(0)? };
            let brings_its_own = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            let ours = if brings_its_own {
                None
            } else {
                let sample = unsafe { MFCreateSample()? };
                unsafe { sample.AddBuffer(&MFCreateMemoryBuffer(info.cbSize)?)? };
                Some(sample)
            };
            let mut out = [MFT_OUTPUT_DATA_BUFFER {
                pSample: ManuallyDrop::new(ours),
                ..Default::default()
            }];
            let result = unsafe { self.transform.ProcessOutput(0, &mut out, &mut 0) };
            let [out] = out;
            let sample = ManuallyDrop::into_inner(out.pSample);
            drop(ManuallyDrop::into_inner(out.pEvents));
            match result {
                Ok(()) => {
                    let sample = sample.context("the decoder returned nothing")?;
                    return self.picture(sample).map(Some);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.choose_output()?,
                Err(e) => return Err(e).context("a picture could not be decoded"),
            }
        }
        bail!("the decoder keeps changing its format")
    }

    fn picture(&mut self, sample: IMFSample) -> anyhow::Result<Decoded> {
        let seq = unsafe { sample.GetSampleTime()? } as u32;
        let buffer = unsafe { sample.GetBufferByIndex(0)? };
        if let Ok(on_card) = buffer.cast::<IMFDXGIBuffer>() {
            let mut texture: Option<ID3D11Texture2D> = None;
            unsafe { on_card.GetResource(&ID3D11Texture2D::IID, (&raw mut texture).cast())? };
            return Ok(Decoded {
                seq,
                size: self.size,
                texture: texture.context("no texture in the picture")?,
                index: unsafe { on_card.GetSubresourceIndex()? },
                _sample: Some(sample),
            });
        }
        let format = unsafe { self.transform.GetOutputCurrentType(0)? };
        let whole = unsafe { format.GetUINT64(&MF_MT_FRAME_SIZE)? };
        let whole = ((whole >> 32) as u32, whole as u32);
        let texture = match &self.upload {
            Some(texture) if size_of_texture(texture) == whole => texture.clone(),
            _ => create_nv12(&self.device, whole)?,
        };
        self.upload = Some(texture.clone());
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut data, mut length) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let row = whole.0;
            let is_whole = length >= row * whole.1 / 2 * 3;
            if is_whole {
                let context = self.device.GetImmediateContext()?;
                context.UpdateSubresource(&texture, 0, None, data.cast(), row, 0);
            }
            buffer.Unlock()?;
            ensure!(is_whole, "the picture is not whole");
        }
        Ok(Decoded {
            seq,
            size: self.size,
            texture,
            index: 0,
            _sample: None,
        })
    }
}

fn on_the_card(
    transform: &IMFTransform,
    device: &ID3D11Device,
) -> anyhow::Result<IMFDXGIDeviceManager> {
    unsafe {
        let (mut token, mut manager) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager: IMFDXGIDeviceManager = manager.context("no device manager")?;
        manager.ResetDevice(device, token)?;
        transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
        Ok(manager)
    }
}

fn size_of_texture(texture: &ID3D11Texture2D) -> (u32, u32) {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };
    (desc.Width, desc.Height)
}

fn create_nv12(
    device: &ID3D11Device,
    (width, height): (u32, u32),
) -> anyhow::Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
        .context("cannot create an NV12 texture")?;
    texture.context("Direct3D returned no texture")
}

/// What a window shows.
pub(crate) struct Canvas {
    device: ID3D11Device,
    video: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    chain: IDXGISwapChain1,
    size: (u32, u32),
}

impl Canvas {
    pub fn new(device: &ID3D11Device, window: HWND, size: (u32, u32)) -> anyhow::Result<Canvas> {
        unsafe {
            let adapter = device.cast::<IDXGIDevice>()?.GetAdapter()?;
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: size.0.max(1),
                Height: size.1.max(1),
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_NONE,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                ..Default::default()
            };
            let chain = factory
                .CreateSwapChainForHwnd(device, window, &desc, None, None)
                .context("the window cannot show pictures")?;
            // The window handles its keys itself.
            _ = factory.MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER);
            Ok(Canvas {
                device: device.clone(),
                video: device.cast()?,
                context: device.GetImmediateContext()?.cast()?,
                chain,
                size: (desc.Width, desc.Height),
            })
        }
    }

    pub fn resize(&mut self, size: (u32, u32)) -> anyhow::Result<()> {
        let size = (size.0.max(1), size.1.max(1));
        if size != self.size {
            let same = DXGI_FORMAT_UNKNOWN;
            unsafe {
                self.chain
                    .ResizeBuffers(0, size.0, size.1, same, DXGI_SWAP_CHAIN_FLAG(0))?;
            }
            self.size = size;
        }
        Ok(())
    }

    /// Fits the picture into the window. What is left stays black.
    pub fn draw(&self, picture: &Decoded) -> anyhow::Result<()> {
        unsafe {
            let target: ID3D11Texture2D = self.chain.GetBuffer(0)?;
            draw(&self.device, &self.video, &self.context, picture, &target)?;
            // The next one is not to wait for this one.
            self.chain.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }
}

/// Where a picture of that size is in a window.
pub(crate) fn place_in(window: (u32, u32), picture: (u32, u32)) -> Rect {
    // As large as the window except for what rounding takes, so nothing has to be scaled.
    if picture.0 == window.0 & !1 && picture.1 == window.1 & !1 {
        return Rect {
            x: 0,
            y: 0,
            w: picture.0,
            h: picture.1,
        };
    }
    letterbox(picture, window)
}

fn draw(
    device: &ID3D11Device,
    video: &ID3D11VideoDevice,
    context: &ID3D11VideoContext1,
    picture: &Decoded,
    target: &ID3D11Texture2D,
) -> anyhow::Result<()> {
    let window = size_of_texture(target);
    let place = place_in(window, picture.size);
    let whole = size_of_texture(&picture.texture);
    _ = device;
    unsafe {
        let rate = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        let processors =
            video.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: whole.0,
                InputHeight: whole.1,
                OutputFrameRate: rate,
                OutputWidth: window.0,
                OutputHeight: window.1,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            })?;
        let processor = video.CreateVideoProcessor(&processors, 0)?;
        context.VideoProcessorSetStreamFrameFormat(
            &processor,
            0,
            D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        );
        context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
        let from = to_rect(Rect {
            x: 0,
            y: 0,
            w: picture.size.0,
            h: picture.size.1,
        });
        context.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&from));
        context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&to_rect(place)));
        context.VideoProcessorSetStreamColorSpace1(
            &processor,
            0,
            DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
        );
        context.VideoProcessorSetOutputColorSpace1(
            &processor,
            DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
        );
        let mut from = None;
        video
            .CreateVideoProcessorInputView(
                &picture.texture,
                &processors,
                &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: picture.index,
                        },
                    },
                    ..Default::default()
                },
                Some(&mut from),
            )
            .context("the picture cannot be drawn")?;
        let mut to = None;
        let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        video.CreateVideoProcessorOutputView(target, &processors, &desc, Some(&mut to))?;
        let to = to.context("no video processor output view")?;
        let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(from),
            ..Default::default()
        }];
        let drawn = context.VideoProcessorBlt(&processor, &to, 0, &streams);
        ManuallyDrop::drop(&mut streams[0].pInputSurface);
        drawn.context("drawing failed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoder::Encoder;

    const SIZE: (u32, u32) = (640, 362);

    /// A texture of one colour, in the order that Windows wants it.
    fn image(
        device: &ID3D11Device,
        (width, height): (u32, u32),
        colour: Option<[u8; 4]>,
        staging: bool,
    ) -> ID3D11Texture2D {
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
            Usage: if staging {
                D3D11_USAGE_STAGING
            } else {
                D3D11_USAGE_DEFAULT
            },
            BindFlags: if staging {
                0
            } else {
                (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32
            },
            CPUAccessFlags: if staging {
                D3D11_CPU_ACCESS_READ.0 as u32
            } else {
                0
            },
            ..Default::default()
        };
        let pixels = colour.map(|colour| colour.repeat((width * height) as usize));
        let data = pixels.as_ref().map(|pixels| D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        });
        let data = data.as_ref().map(|data| &raw const *data);
        let mut texture = None;
        unsafe { device.CreateTexture2D(&desc, data, Some(&mut texture)) }.unwrap();
        texture.unwrap()
    }

    fn pixel(device: &ID3D11Device, texture: &ID3D11Texture2D, (x, y): (u32, u32)) -> [u8; 4] {
        let copy = image(device, size_of_texture(texture), None, true);
        unsafe {
            let context = device.GetImmediateContext().unwrap();
            context.CopyResource(&copy, texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context
                .Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .unwrap();
            let at = (y * mapped.RowPitch + x * 4) as usize;
            // SAFETY: that pixel is within the texture.
            let pixel = *mapped.pData.cast::<u8>().add(at).cast::<[u8; 4]>();
            context.Unmap(&copy, 0);
            pixel
        }
    }

    #[test]
    #[ignore = "needs a graphics card"]
    fn what_was_encoded_is_drawn_in_its_colours() {
        let device = device().unwrap();
        for on_card in [true, false] {
            let mut encoder = Encoder::software(&device, SIZE, SIZE, 60, 8_000_000).unwrap();
            let mut decoder = Decoder::with(&device, SIZE, 60, on_card).unwrap();
            let mut last = None;
            let mut late = 0;
            // Blue, green, red.
            let colour = [40, 90, 200, 255];
            let picture = image(&device, SIZE, Some(colour), false);
            for seq in 0..12 {
                for frame in encoder.encode(&picture, false).unwrap() {
                    let decoded = decoder.decode(seq, &frame.data).unwrap();
                    late = late.max(seq - decoded.as_ref().map_or(0, |d: &Decoded| d.seq));
                    last = decoded.or(last);
                }
            }
            let last = last.expect("a picture");
            assert_eq!((last.seq, late), (11, 0), "on the card: {on_card}");
            // Twice as wide as the picture, so there is black at both sides.
            let window = image(&device, (SIZE.0 * 2, SIZE.1), Some([9; 4]), false);
            let video = device.cast().unwrap();
            let context = unsafe { device.GetImmediateContext() }.unwrap();
            draw(&device, &video, &context.cast().unwrap(), &last, &window).unwrap();
            let middle = pixel(&device, &window, (SIZE.0, SIZE.1 / 2));
            for (is, was) in middle.iter().zip(colour).take(3) {
                assert!(is.abs_diff(was) <= 6, "{middle:?}, on the card: {on_card}");
            }
            assert_eq!(pixel(&device, &window, (10, 10))[..3], [0; 3]);
        }
    }

    #[test]
    fn a_picture_that_fits_is_not_scaled() {
        let whole = |w, h| Rect { x: 0, y: 0, w, h };
        assert_eq!(place_in((1281, 721), (1280, 720)), whole(1280, 720));
        assert_eq!(place_in((640, 720), (1280, 720)).h, 360);
    }
}
