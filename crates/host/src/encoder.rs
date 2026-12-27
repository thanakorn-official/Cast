//! Scales captured images onto the encoded frame and encodes them as H.264.

use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface, PWSTR};

use crate::annexb::ensure_parameter_sets;
use crate::capture::ensure_com;
use crate::layout::{Rect, letterbox};

/// The name Windows registers its own encoder under.
const SOFTWARE_NAME: &str = "H264 Encoder MFT";
const KEYFRAME_SECONDS: u32 = 10;
/// The coarsest quantization of a requested keyframe. Without a limit the constant bit rate
/// makes it as blurred as the frames before it if the screen is full of small text. With
/// this one such a frame has about 700 KB.
const KEYFRAME_MAX_QP: u32 = 24;
/// What H.264 allows at most, so no limit.
const ANY_QP: u32 = 51;
/// Far longer than any frame takes. An encoder this slow has stopped working.
const STALL: Duration = Duration::from_secs(1);
/// How often to look for news from the encoder while a frame is in it.
const POLL: Duration = Duration::from_micros(250);

pub struct EncodedFrame {
    pub keyframe: bool,
    /// One access unit in Annex B format. A keyframe includes SPS and PPS.
    pub data: Vec<u8>,
}

pub struct Encoder {
    device: ID3D11Device,
    scaler: Scaler,
    mft: Mft,
    config: Config,
    frames_in: i64,
}

#[derive(Clone, Copy)]
struct Config {
    size: (u32, u32),
    fps: u32,
    bitrate: u32,
}

impl Encoder {
    /// An encoder for `src` sized images on `device`, with the hardware of the same
    /// adapter if possible. `out` must be even. An image of another size than `src`
    /// also works; the encoder adapts to it.
    pub fn new(
        device: &ID3D11Device,
        src: (u32, u32),
        out: (u32, u32),
        fps: u32,
        bitrate: u32,
    ) -> anyhow::Result<Encoder> {
        Self::with_mft(device, src, out, fps, bitrate, |config| {
            Mft::hardware(device, config).or_else(|e| {
                report_fallback(&e);
                Mft::software(config)
            })
        })
    }

    /// Like `new`, but always uses Windows' software encoder.
    pub fn software(
        device: &ID3D11Device,
        src: (u32, u32),
        out: (u32, u32),
        fps: u32,
        bitrate: u32,
    ) -> anyhow::Result<Encoder> {
        Self::with_mft(device, src, out, fps, bitrate, Mft::software)
    }

    fn with_mft(
        device: &ID3D11Device,
        src: (u32, u32),
        out: (u32, u32),
        fps: u32,
        bitrate: u32,
        create_mft: impl FnOnce(Config) -> anyhow::Result<Mft>,
    ) -> anyhow::Result<Encoder> {
        ensure!(
            out.0 > 0 && out.1 > 0 && out.0.is_multiple_of(2) && out.1.is_multiple_of(2),
            "the encoded size must be even, not {}x{}",
            out.0,
            out.1
        );
        ensure!(fps > 0 && bitrate > 0, "fps and bitrate must not be zero");
        ensure_com()?;
        let config = Config {
            size: out,
            fps,
            bitrate,
        };
        Ok(Encoder {
            device: device.clone(),
            scaler: Scaler::new(device, src, out)?,
            mft: create_mft(config)?,
            config,
            frames_in: 0,
        })
    }

    /// Encodes `tex`, a BGRA texture on this encoder's device, and returns it encoded.
    /// With `force_key` it becomes a keyframe, and a sharp one if the encoder can do that.
    /// After an error, make a new encoder.
    pub fn encode(
        &mut self,
        tex: &ID3D11Texture2D,
        force_key: bool,
    ) -> anyhow::Result<Vec<EncodedFrame>> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { tex.GetDesc(&mut desc) };
        let src = (desc.Width, desc.Height);
        if src != self.scaler.src {
            self.scaler = Scaler::new(&self.device, src, self.config.size)?;
        }
        self.scaler.scale(tex)?;

        let index = self.frames_in;
        self.frames_in += 1;
        let result = self.mft.encode(&self.scaler.target, index, force_key);
        match result {
            // Some drivers only find out here that they cannot encode.
            Err(e) if index == 0 && self.mft.is_hardware() => {
                report_fallback(&e);
                self.mft = Mft::software(self.config)?;
                self.mft.encode(&self.scaler.target, index, force_key)
            }
            result => result,
        }
    }

    /// Makes everything from now on fail.
    #[cfg(test)]
    pub(crate) fn shut_down(&self) {
        let mft: IMFShutdown = self.mft.transform.cast().unwrap();
        unsafe { mft.Shutdown().unwrap() };
    }

    /// Whether a requested keyframe makes a still image better. Windows' software encoder
    /// ignores the limit, and its keyframes are worse than the frames before them.
    pub fn has_sharp_keyframes(&self) -> bool {
        self.mft.is_hardware()
    }

    /// The encoder in use, as it calls itself.
    pub fn name(&self) -> &str {
        &self.mft.name
    }
}

fn report_fallback(e: &anyhow::Error) {
    eprintln!("hardware encoder not usable, using {SOFTWARE_NAME}: {e:#}");
}

// ---- Scaling and color conversion ----

/// Draws an image of one size onto `target`: BGRA to NV12 in BT.709 limited range,
/// letterboxed on black.
struct Scaler {
    src: (u32, u32),
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    processors: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    /// One is enough: a frame leaves the encoder before the next one is drawn.
    target: ID3D11Texture2D,
    target_view: ID3D11VideoProcessorOutputView,
}

impl Scaler {
    fn new(device: &ID3D11Device, src: (u32, u32), out: (u32, u32)) -> anyhow::Result<Scaler> {
        let area = letterbox(src, out);
        ensure!(area.w > 0, "cannot encode an image of {}x{}", src.0, src.1);
        let target = create_nv12(device, out)?;
        unsafe {
            let context: ID3D11VideoContext1 = device.GetImmediateContext()?.cast()?;
            let device: ID3D11VideoDevice = device.cast()?;
            // The rates only matter for deinterlacing, but may not be zero.
            let rate = DXGI_RATIONAL {
                Numerator: 60,
                Denominator: 1,
            };
            let processors =
                device.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                    InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                    InputFrameRate: rate,
                    InputWidth: src.0,
                    InputHeight: src.1,
                    OutputFrameRate: rate,
                    OutputWidth: out.0,
                    OutputHeight: out.1,
                    Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                })?;
            let processor = device.CreateVideoProcessor(&processors, 0)?;

            let mut view = None;
            let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            device.CreateVideoProcessorOutputView(&target, &processors, &desc, Some(&mut view))?;

            context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            // Drivers may "improve" video by default, which changes colors.
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let source_rect = to_rect(Rect {
                x: 0,
                y: 0,
                w: src.0,
                h: src.1,
            });
            context.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&source_rect));
            context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&to_rect(area)));
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    RGBA: D3D11_VIDEO_COLOR_RGBA {
                        A: 1.0,
                        ..Default::default()
                    },
                },
            };
            context.VideoProcessorSetOutputBackgroundColor(&processor, false, &black);
            context.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            context.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
            Ok(Scaler {
                src,
                device,
                context,
                processors,
                processor,
                target,
                target_view: view.context("no video processor output view")?,
            })
        }
    }

    fn scale(&self, tex: &ID3D11Texture2D) -> anyhow::Result<()> {
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let mut view = None;
        unsafe {
            self.device
                .CreateVideoProcessorInputView(tex, &self.processors, &desc, Some(&mut view))
                .context("the image cannot be read by the video processor")?;
            let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(view),
                ..Default::default()
            }];
            let result =
                self.context
                    .VideoProcessorBlt(&self.processor, &self.target_view, 0, &streams);
            ManuallyDrop::drop(&mut streams[0].pInputSurface);
            result.context("scaling failed")
        }
    }
}

pub(crate) fn to_rect(r: Rect) -> RECT {
    RECT {
        left: r.x as i32,
        top: r.y as i32,
        right: (r.x + r.w) as i32,
        bottom: (r.y + r.h) as i32,
    }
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
        BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_VIDEO_ENCODER).0 as u32,
        ..Default::default()
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
        .context("cannot create an NV12 texture")?;
    texture.context("Direct3D returned no texture")
}

// ---- Media Foundation ----

/// Keeps Media Foundation running. Calls are counted, so each owner has its own.
pub(crate) struct MediaFoundation;

impl MediaFoundation {
    pub fn start() -> anyhow::Result<MediaFoundation> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }
            .context("cannot start Media Foundation")?;
        Ok(MediaFoundation)
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        _ = unsafe { MFShutdown() };
    }
}

/// One H.264 encoder, a Media Foundation transform.
struct Mft {
    name: String,
    transform: IMFTransform,
    codec: ICodecAPI,
    /// Only hardware encoders have this: they say when they want input or have output.
    events: Option<Events>,
    frame_duration: i64,
    /// Last, because it must outlive the others.
    _platform: MediaFoundation,
}

// SAFETY: Media Foundation objects are free-threaded: they may be called from any
// thread, without marshaling. `Mft` does not share them, and every use needs
// `&mut self` or ownership, so there is only one call at a time.
unsafe impl Send for Mft {}

impl Mft {
    /// The first encoder of `device`'s adapter that accepts `config`.
    fn hardware(device: &ID3D11Device, config: Config) -> anyhow::Result<Mft> {
        // Held until each candidate has its own.
        let _platform = MediaFoundation::start()?;
        let mut manager = None;
        let mut token = 0;
        unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager)? };
        let manager = manager.context("no DXGI device manager")?;
        unsafe { manager.ResetDevice(device, token)? };

        let mut failure = None;
        for activate in hardware_encoders(device)? {
            let name = friendly_name(&activate);
            let mft = unsafe { activate.ActivateObject::<IMFTransform>() }
                .map_err(anyhow::Error::from)
                .and_then(|transform| Mft::new(name.clone(), transform, Some(&manager), config));
            match mft {
                Ok(mft) => return Ok(mft),
                Err(e) => failure = Some(e.context(name)),
            }
        }
        Err(failure.unwrap_or_else(|| anyhow::anyhow!("this adapter has no H.264 encoder")))
    }

    fn software(config: Config) -> anyhow::Result<Mft> {
        let _platform = MediaFoundation::start()?;
        let transform =
            unsafe { CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER) }
                .context("cannot create the software encoder")?;
        Mft::new(SOFTWARE_NAME.into(), transform, None, config).context(SOFTWARE_NAME)
    }

    fn new(
        name: String,
        transform: IMFTransform,
        manager: Option<&IMFDXGIDeviceManager>,
        config: Config,
    ) -> anyhow::Result<Mft> {
        let _platform = MediaFoundation::start()?;
        // From here on, dropping `mft` shuts the transform down after a failure.
        let mut mft = Mft {
            name,
            codec: transform.cast().context("no ICodecAPI")?,
            transform,
            events: None,
            frame_duration: 10_000_000 / i64::from(config.fps),
            _platform,
        };
        unsafe {
            if let Some(manager) = manager {
                let attributes = mft.transform.GetAttributes()?;
                attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
                mft.events = Some(Events {
                    source: mft
                        .transform
                        .cast()
                        .context("not an asynchronous encoder")?,
                    inputs_wanted: 0,
                });
                mft.transform
                    .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                    .context("does not accept Direct3D 11 textures")?;
            }
            mft.set_properties(config)?;
            // Encoders need the output type first.
            let output = output_type(config)?;
            mft.transform
                .SetOutputType(0, &output, 0)
                .context("output type rejected")?;
            let input = video_type(config, &MFVideoFormat_NV12)?;
            mft.transform
                .SetInputType(0, &input, 0)
                .context("input type rejected")?;
            mft.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        Ok(mft)
    }

    fn set_properties(&self, config: Config) -> anyhow::Result<()> {
        let set = |key: GUID, value: VARIANT| unsafe { self.codec.SetValue(&key, &value) };
        set(CODECAPI_AVLowLatencyMode, true.into()).context("low latency mode rejected")?;
        set(CODECAPI_AVEncMPVDefaultBPictureCount, 0u32.into())
            .context("turning off B-frames rejected")?;
        // The stream is still usable without these.
        for (what, key, value) in [
            (
                "constant bit rate",
                CODECAPI_AVEncCommonRateControlMode,
                eAVEncCommonRateControlMode_CBR.0 as u32,
            ),
            ("bit rate", CODECAPI_AVEncCommonMeanBitRate, config.bitrate),
            (
                "keyframe interval",
                CODECAPI_AVEncMPVGOPSize,
                config.fps * KEYFRAME_SECONDS,
            ),
            // Some decoders hold back a picture for every frame that may be referred to.
            ("one reference frame", CODECAPI_AVEncVideoMaxNumRefFrame, 1),
        ] {
            if let Err(e) = set(key, value.into()) {
                eprintln!("{}: {what} rejected: {e}", self.name);
            }
        }
        Ok(())
    }

    fn is_hardware(&self) -> bool {
        self.events.is_some()
    }

    /// Encodes the NV12 `texture` as frame number `index`. With low latency and without
    /// B-frames, every frame comes out before the next one goes in.
    fn encode(
        &mut self,
        texture: &ID3D11Texture2D,
        index: i64,
        force_key: bool,
    ) -> anyhow::Result<Vec<EncodedFrame>> {
        let deadline = Instant::now() + STALL;
        let mut frames = Vec::new();
        while self.events.as_ref().is_some_and(|e| e.inputs_wanted == 0) {
            self.handle_event(deadline, &mut frames)?;
        }
        if force_key {
            unsafe {
                self.codec
                    .SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &1u32.into())
                    .context("keyframe request rejected")?;
            }
            self.limit_qp(KEYFRAME_MAX_QP);
        }
        let sample = self.sample(texture, index)?;
        unsafe { self.transform.ProcessInput(0, &sample, 0) }.context("image rejected")?;
        match &mut self.events {
            Some(events) => {
                events.inputs_wanted -= 1;
                while frames.is_empty() {
                    self.handle_event(deadline, &mut frames)?;
                }
            }
            None => {
                while let Some(frame) = self.output()? {
                    frames.push(frame);
                }
                ensure!(!frames.is_empty(), "the encoder kept the image");
            }
        }
        if force_key {
            self.limit_qp(ANY_QP);
        }
        Ok(frames)
    }

    /// Applies from the next image on. Encoders that ignore this still make a picture.
    fn limit_qp(&self, max: u32) {
        _ = unsafe { self.codec.SetValue(&CODECAPI_AVEncVideoMaxQP, &max.into()) };
    }

    /// Waits for the next event of a hardware encoder and acts on it.
    fn handle_event(
        &mut self,
        deadline: Instant,
        frames: &mut Vec<EncodedFrame>,
    ) -> anyhow::Result<()> {
        let events = self.events.as_mut().context("not a hardware encoder")?;
        let event = events.next(deadline)?;
        if event == METransformNeedInput {
            events.inputs_wanted += 1;
        } else if event == METransformHaveOutput {
            frames.extend(self.output()?);
        }
        Ok(())
    }

    fn sample(&self, texture: &ID3D11Texture2D, index: i64) -> anyhow::Result<IMFSample> {
        unsafe {
            let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, 0, false)?;
            let length = buffer.cast::<IMF2DBuffer>()?.GetContiguousLength()?;
            buffer.SetCurrentLength(length)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(index * self.frame_duration)?;
            sample.SetSampleDuration(self.frame_duration)?;
            Ok(sample)
        }
    }

    /// Takes one encoded frame, or `None` if the encoder has none ready.
    fn output(&mut self) -> anyhow::Result<Option<EncodedFrame>> {
        unsafe {
            let info = self.transform.GetOutputStreamInfo(0)?;
            let own_sample = if info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0 {
                let sample = MFCreateSample()?;
                sample.AddBuffer(&MFCreateMemoryBuffer(info.cbSize)?)?;
                Some(sample)
            } else {
                None
            };
            let mut out = [MFT_OUTPUT_DATA_BUFFER {
                pSample: ManuallyDrop::new(own_sample),
                ..Default::default()
            }];
            let result = self.transform.ProcessOutput(0, &mut out, &mut 0);
            let [out] = out;
            let sample = ManuallyDrop::into_inner(out.pSample);
            drop(ManuallyDrop::into_inner(out.pEvents));
            match result {
                Ok(()) => self
                    .read(&sample.context("the encoder returned nothing")?)
                    .map(Some),
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(None),
                Err(e) => Err(e).context("encoding failed"),
            }
        }
    }

    fn read(&self, sample: &IMFSample) -> anyhow::Result<EncodedFrame> {
        unsafe {
            let keyframe = sample
                .GetUINT32(&MFSampleExtension_CleanPoint)
                .is_ok_and(|v| v != 0);
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut start, mut len) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut start, None, Some(&mut len))?;
            let data = std::slice::from_raw_parts(start, len as usize).to_vec();
            buffer.Unlock()?;
            let data = if keyframe {
                ensure_parameter_sets(data, &self.parameter_sets())
            } else {
                data
            };
            Ok(EncodedFrame { keyframe, data })
        }
    }

    /// SPS and PPS, or nothing if the encoder only has them in the stream.
    fn parameter_sets(&self) -> Vec<u8> {
        unsafe {
            let Ok(format) = self.transform.GetOutputCurrentType(0) else {
                return Vec::new();
            };
            let size = format.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).unwrap_or(0);
            let mut header = vec![0; size as usize];
            match format.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut header, None) {
                Ok(()) => header,
                Err(_) => Vec::new(),
            }
        }
    }
}

impl Drop for Mft {
    fn drop(&mut self) {
        unsafe {
            _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
            // Asynchronous encoders keep threads until told to stop.
            if let Ok(mft) = self.transform.cast::<IMFShutdown>() {
                _ = mft.Shutdown();
            }
        }
    }
}

struct Events {
    source: IMFMediaEventGenerator,
    /// How many inputs the encoder asked for and has not received.
    inputs_wanted: u32,
}

impl Events {
    fn next(&self, deadline: Instant) -> anyhow::Result<MF_EVENT_TYPE> {
        loop {
            // Waiting inside `GetEvent` would have no time limit.
            match unsafe { self.source.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(event) => unsafe {
                    event.GetStatus()?.ok().context("encoder error")?;
                    return Ok(MF_EVENT_TYPE(event.GetType()? as i32));
                },
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if Instant::now() >= deadline {
                        bail!("the encoder has stopped responding");
                    }
                    std::thread::sleep(POLL);
                }
                Err(e) => return Err(e).context("encoder events ended"),
            }
        }
    }
}

/// Hardware encoders on the adapter of `device`, best first.
fn hardware_encoders(device: &ID3D11Device) -> anyhow::Result<Vec<IMFActivate>> {
    unsafe {
        let adapter = device.cast::<IDXGIDevice>()?.GetAdapter()?;
        let luid = adapter.GetDesc()?.AdapterLuid;
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 1)?;
        let attributes = attributes.context("no attributes")?;
        let mut blob = luid.LowPart.to_ne_bytes().to_vec();
        blob.extend(luid.HighPart.to_ne_bytes());
        attributes.SetBlob(&MFT_ENUM_ADAPTER_LUID, &blob)?;

        let format = |subtype| MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };
        let (mut list, mut count) = (std::ptr::null_mut(), 0);
        MFTEnum2(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&format(MFVideoFormat_NV12)),
            Some(&format(MFVideoFormat_H264)),
            &attributes,
            &mut list,
            &mut count,
        )?;
        // The caller owns the references in the array and the array itself.
        let encoders = (0..count as usize)
            .filter_map(|i| list.add(i).read())
            .collect();
        CoTaskMemFree(Some(list.cast()));
        Ok(encoders)
    }
}

fn friendly_name(activate: &IMFActivate) -> String {
    unsafe {
        let (mut name, mut len) = (PWSTR::null(), 0);
        if activate
            .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut name, &mut len)
            .is_err()
        {
            return "unnamed hardware encoder".into();
        }
        let text = String::from_utf16_lossy(name.as_wide());
        CoTaskMemFree(Some(name.0.cast()));
        text
    }
}

fn output_type(config: Config) -> anyhow::Result<IMFMediaType> {
    let format = video_type(config, &MFVideoFormat_H264)?;
    unsafe {
        format.SetUINT32(&MF_MT_AVG_BITRATE, config.bitrate)?;
        format.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)?;
    }
    Ok(format)
}

/// What the input and output types have in common.
fn video_type(config: Config, subtype: &GUID) -> anyhow::Result<IMFMediaType> {
    let pair = |a: u32, b: u32| u64::from(a) << 32 | u64::from(b);
    unsafe {
        let format = MFCreateMediaType()?;
        format.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        format.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        format.SetUINT64(&MF_MT_FRAME_SIZE, pair(config.size.0, config.size.1))?;
        format.SetUINT64(&MF_MT_FRAME_RATE, pair(config.fps, 1))?;
        format.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        format.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        // These match what `Scaler` produces.
        format.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        format.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        format.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        format.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        Ok(format)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Capture;

    #[test]
    #[ignore = "needs a desktop session"]
    fn falls_back_when_hardware_fails_on_the_first_frame() {
        let (tx, rx) = std::sync::mpsc::channel();
        let capture = Capture::primary(move || _ = tx.send(())).unwrap();
        rx.recv_timeout(Duration::from_secs(3)).expect("no frame");
        let image = capture.latest().unwrap();
        let broken = || {
            let encoder =
                Encoder::new(capture.device(), capture.size(), (1280, 720), 60, 8_000_000).unwrap();
            assert_ne!(encoder.name(), SOFTWARE_NAME);
            encoder.shut_down();
            encoder
        };

        let mut encoder = broken();
        let frames = encoder.encode(&image, false).unwrap();
        assert_eq!(encoder.name(), SOFTWARE_NAME);
        assert!(frames[0].keyframe);

        // Later on the device already has part of a stream, so it is an error.
        let mut encoder = broken();
        encoder.frames_in = 1;
        assert!(encoder.encode(&image, false).is_err());
    }

    #[test]
    #[ignore = "needs a desktop session"]
    fn gives_up_on_an_encoder_that_stalls() {
        let (tx, rx) = std::sync::mpsc::channel();
        let capture = Capture::primary(move || _ = tx.send(())).unwrap();
        rx.recv_timeout(Duration::from_secs(3)).expect("no frame");
        let mut encoder =
            Encoder::new(capture.device(), capture.size(), (1280, 720), 60, 8_000_000).unwrap();
        encoder.encode(&capture.latest().unwrap(), false).unwrap();
        // A flushed encoder asks for no input until its stream starts again.
        unsafe {
            let transform = &encoder.mft.transform;
            transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)
                .unwrap();
        }
        let events = encoder.mft.events.as_mut().unwrap();
        while events.next(Instant::now()).is_ok() {}
        events.inputs_wanted = 0;
        let start = Instant::now();
        let result = encoder.encode(&capture.latest().unwrap(), false);
        let error = result.err().expect("no input was wanted").to_string();
        assert!(error.contains("stopped responding"), "{error}");
        assert!((STALL..STALL * 2).contains(&start.elapsed()));
    }
}
