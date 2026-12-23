//! Captures and encodes the real primary display, so these need a desktop session:
//! `cargo test -p castnoah-host --test capture_encode -- --ignored --nocapture`

use std::mem::ManuallyDrop;
use std::sync::{Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use castnoah_host::capture::Capture;
use castnoah_host::encoder::{EncodedFrame, Encoder};
use castnoah_host::gate::FrameGate;
use castnoah_host::layout::{Rect, letterbox};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::w;

const FPS: u32 = 60;
const BITRATE: u32 = 8_000_000;
const LANDSCAPE: (u32, u32) = (1600, 720);
const PORTRAIT: (u32, u32) = (720, 1600);

type NewEncoder = fn(&ID3D11Device, (u32, u32), (u32, u32), u32, u32) -> anyhow::Result<Encoder>;

/// One test at a time, so that they do not disturb the timing.
fn exclusive() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// A capture that already has its first image.
fn started_capture() -> Capture {
    let (tx, rx) = mpsc::channel();
    let capture = Capture::primary(move || _ = tx.send(())).unwrap();
    rx.recv_timeout(Duration::from_secs(3))
        .expect("no frame captured");
    capture
}

fn nal_types(au: &[u8]) -> Vec<u8> {
    au.windows(4)
        .filter(|w| w[..3] == [0, 0, 1])
        .map(|w| w[3] & 0x1F)
        .collect()
}

#[test]
#[ignore = "needs a desktop session"]
fn encodes_primary_display() {
    let _guard = exclusive();
    let capture = started_capture();
    let mut encoder =
        Encoder::new(capture.device(), capture.size(), LANDSCAPE, FPS, BITRATE).unwrap();

    let mut frames: Vec<EncodedFrame> = Vec::new();
    let mut key_after_force = None;
    let mut times = Vec::new();
    for i in 0..60 {
        let image = capture.latest().unwrap();
        let start = Instant::now();
        let out = encoder.encode(&image, i == 30).unwrap();
        times.push(start.elapsed());
        if i >= 30 && key_after_force.is_none() && out.iter().any(|f| f.keyframe) {
            key_after_force = Some(i);
        }
        frames.extend(out);
    }

    let average = times.iter().sum::<Duration>() / times.len() as u32;
    println!(
        "encoder: {}, average {average:?} per frame, first {:?}, slowest later {:?}",
        encoder.name(),
        times[0],
        times[1..].iter().max().unwrap(),
    );
    println!("first frame NAL types {:?}", nal_types(&frames[0].data));
    assert!(frames[0].keyframe);
    let first = nal_types(&frames[0].data);
    assert!([7, 8, 5].iter().all(|t| first.contains(t)));
    assert!(frames.len() >= 58, "only {} frames", frames.len());
    for frame in &frames {
        let types = nal_types(&frame.data);
        assert_eq!(frame.keyframe, types.contains(&5));
        assert_eq!(frame.keyframe, types.contains(&7));
        // An access unit delimiter is only allowed at the start.
        assert!(!types[1..].contains(&9), "{types:?}");
    }
    assert!(
        key_after_force.is_some_and(|i| i <= 32),
        "{key_after_force:?}"
    );
    assert_eq!(frames.iter().filter(|f| f.keyframe).count(), 2);
    assert!(average < Duration::from_millis(16));
}

/// Encodes a picture of known colors and decodes it again.
#[test]
#[ignore = "needs a desktop session"]
fn colors_and_black_bars_survive() {
    let _guard = exclusive();
    let capture = started_capture();
    let size = (1920, 1080);
    let image = color_chart(capture.device(), size);
    for (label, new) in [
        ("default", Encoder::new as NewEncoder),
        ("software", Encoder::software as NewEncoder),
    ] {
        for out in [LANDSCAPE, PORTRAIT] {
            // A wrong `src`: the encoder must follow the texture it is given.
            let mut encoder = new(capture.device(), (1280, 1024), out, FPS, BITRATE).unwrap();
            let picture = decode(&encode_times(&mut encoder, &image, 10), out);
            println!(
                "{label} {out:?}: {}, {}",
                encoder.name(),
                picture.color_info
            );
            assert_eq!(encoder.name() == "H264 Encoder MFT", label == "software");
            let area = letterbox(size, out);
            assert_black_outside(&picture, area);
            // Every edge of the picture is where it should be.
            let (right, bottom) = (area.x + area.w - 3, area.y + area.h - 3);
            let (x, y) = (area.x + area.w * 7 / 16, area.y + area.h / 2);
            for (x, y) in [(area.x + 2, y), (right, y), (x, area.y + 2), (x, bottom)] {
                let luma = picture.at(x, y)[0];
                assert!(luma > 50, "({x}, {y}) is not picture: {luma}");
            }
            for (i, &rgb) in CHART.iter().enumerate() {
                let got = picture.average(chart_cell(area, i as u32));
                assert_close(got, bt709(rgb), 4.0, &format!("{rgb:?}"));
            }
        }
    }
}

/// The same capture feeds a new encoder after the device rotates, on another thread.
#[test]
#[ignore = "needs a desktop session"]
fn screen_looks_the_same_after_rotation() {
    let _guard = exclusive();
    let capture = started_capture();
    let worker = std::thread::spawn(move || {
        for out in [LANDSCAPE, PORTRAIT] {
            let image = capture.latest().unwrap();
            let expected = bt709(average_rgb(capture.device(), &image));
            let mut encoder =
                Encoder::new(capture.device(), capture.size(), out, FPS, BITRATE).unwrap();
            let picture = decode(&encode_times(&mut encoder, &image, 10), out);
            let area = letterbox(capture.size(), out);
            assert_black_outside(&picture, area);
            assert_close(picture.average(area), expected, 3.0, "screen average");
        }
    });
    worker.join().unwrap();
}

/// An image handed out by `latest` keeps its content while capturing goes on.
#[test]
#[ignore = "needs a desktop session"]
fn latest_image_is_not_overwritten() {
    let _guard = exclusive();
    let (tx, rx) = mpsc::channel();
    let capture = Capture::primary(move || _ = tx.send(())).unwrap();
    let wait = Duration::from_secs(3);
    rx.recv_timeout(wait).expect("no frame captured");
    let held = capture.latest().unwrap();
    // Mark the image; a later capture into the same texture would remove the mark.
    let mark = color_chart(capture.device(), capture.size());
    unsafe {
        let context = capture.device().GetImmediateContext().unwrap();
        context.CopyResource(&held, &mark);
    }
    let marked = average_rgb(capture.device(), &held);
    // The screen may be still, in which case there is nothing to overwrite it with.
    let later = (0..5)
        .filter(|_| rx.recv_timeout(wait / 10).is_ok())
        .count();
    println!("{later} later captures");
    assert_eq!(average_rgb(capture.device(), &held), marked);
}

/// Turns from one page of text to another and stops there, twice. What the device is left
/// with must be that page, and sharp.
#[test]
#[ignore = "needs a desktop session"]
fn a_still_page_becomes_sharp() {
    let _guard = exclusive();
    let capture = started_capture();
    // Not scaled, so that the picture can be compared with the page itself.
    let size = LANDSCAPE;
    let pages: Vec<_> = (0..4).map(|i| text_page(size, i)).collect();
    for (label, new) in [
        ("default", Encoder::new as NewEncoder),
        ("software", Encoder::software as NewEncoder),
    ] {
        let mut encoder = new(capture.device(), size, size, FPS, BITRATE).unwrap();
        let mut gate = FrameGate::new(FPS);
        let mut frames = Vec::new();
        let mut now = Instant::now();
        for (before, after) in [(&pages[0], &pages[1]), (&pages[2], &pages[3])] {
            let mut send = |gate: &mut FrameGate, now: Instant, page: &[u8]| {
                let seq = gate.poll(now).expect("nothing to send");
                gate.ack(seq);
                let image = texture(capture.device(), page, size);
                let keyframe = gate.wants_keyframe() && encoder.has_sharp_keyframes();
                frames.extend(encoder.encode(&image, keyframe).unwrap());
                assert_eq!(frames.len() as u32, seq + 1);
            };
            for i in 0..60 {
                gate.offer();
                now += Duration::from_millis(17);
                send(&mut gate, now, if i < 59 { before } else { after });
            }
            while let Some(due) = gate.next_deadline() {
                now = due;
                send(&mut gate, now, after);
            }
            let picture = decode(&frames, size);
            let quality = psnr(&picture, after);
            let earlier = psnr(&decode(&frames[..frames.len() - 4], size), after);
            let bytes: Vec<_> = frames.iter().rev().take(8).map(|f| f.data.len()).collect();
            println!("{label}: {earlier:.1} dB, then {quality:.1} dB, last sizes {bytes:?}");
            assert!(quality > earlier - 0.5, "{label}: it got worse");
            assert!(quality > 35.0 || label == "software", "{label}: blurred");
            assert!(psnr(&picture, before) < 20.0, "the pages look the same");
        }
    }
}

fn encode_times(encoder: &mut Encoder, image: &ID3D11Texture2D, n: usize) -> Vec<EncodedFrame> {
    let frames: Vec<_> = (0..n)
        .flat_map(|_| encoder.encode(image, false).unwrap())
        .collect();
    assert_eq!(frames.len(), n);
    frames
}

// ---- Known picture ----

const CHART: [[f64; 3]; 8] = [
    [255.0, 0.0, 0.0],
    [0.0, 255.0, 0.0],
    [0.0, 0.0, 255.0],
    [255.0, 255.0, 255.0],
    [255.0, 255.0, 0.0],
    [0.0, 255.0, 255.0],
    [128.0, 128.0, 128.0],
    [200.0, 100.0, 50.0],
];

/// BGRA pixels of a page full of small text. Every `number` gives another text.
fn text_page((w, h): (u32, u32), number: u32) -> Vec<u8> {
    let mut random = number + 1;
    let mut letter = || {
        random = random.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let n = (random >> 16) % 32;
        // Spaces and line ends make words and lines.
        char::from(b"abcdefghijklmnopqrstuvwxyz     .,"[n as usize])
    };
    let line_height = 16;
    unsafe {
        let context = CreateCompatibleDC(None);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                // Negative: from top to bottom.
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = std::ptr::null_mut();
        let bitmap =
            CreateDIBSection(Some(context), &info, DIB_RGB_COLORS, &mut pixels, None, 0).unwrap();
        let old_bitmap = SelectObject(context, bitmap.into());
        let font = CreateFontW(
            line_height - 2,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        );
        let old_font = SelectObject(context, font.into());
        assert!(PatBlt(context, 0, 0, w as i32, h as i32, WHITENESS).as_bool());
        for y in (0..h as i32).step_by(line_height as usize) {
            let line: Vec<u16> = (0..w / 4).map(|_| letter() as u16).collect();
            assert!(TextOutW(context, 0, y, &line).as_bool());
        }
        assert!(GdiFlush().as_bool());
        let page = std::slice::from_raw_parts(pixels.cast::<u8>(), (w * h * 4) as usize).to_vec();
        SelectObject(context, old_font);
        SelectObject(context, old_bitmap);
        assert!(DeleteObject(font.into()).as_bool());
        assert!(DeleteObject(bitmap.into()).as_bool());
        assert!(DeleteDC(context).as_bool());
        page
    }
}

/// How close the brightness of `picture` is to that of `page`, in decibels.
fn psnr(picture: &Picture, page: &[u8]) -> f64 {
    let mut squares = 0.0;
    for (i, bgra) in page.as_chunks::<4>().0.iter().enumerate() {
        let (x, y) = (i as u32 % picture.w, i as u32 / picture.w);
        let [b, g, r, _] = bgra.map(f64::from);
        let difference = f64::from(picture.at(x, y)[0]) - bt709([r, g, b])[0];
        squares += difference * difference;
    }
    let mean = squares / f64::from(picture.w * picture.h);
    10.0 * (255.0 * 255.0 / mean).log10()
}

/// Eight equal columns, one for each color.
fn color_chart(device: &ID3D11Device, (w, h): (u32, u32)) -> ID3D11Texture2D {
    let row: Vec<u8> = (0..w)
        .flat_map(|x| {
            let [r, g, b] = CHART[(x * 8 / w) as usize].map(|v| v as u8);
            [b, g, r, 255]
        })
        .collect();
    texture(device, &row.repeat(h as usize), (w, h))
}

/// An image with these BGRA pixels.
fn texture(device: &ID3D11Device, pixels: &[u8], (w, h): (u32, u32)) -> ID3D11Texture2D {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: w * 4,
        SysMemSlicePitch: 0,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, Some(&data), Some(&mut texture)) }.unwrap();
    texture.unwrap()
}

/// The middle of column `i`, away from its blurred edges.
fn chart_cell(area: Rect, i: u32) -> Rect {
    let w = area.w / 8;
    Rect {
        x: area.x + w * i + w / 4,
        y: area.y + area.h / 4,
        w: w / 2,
        h: area.h / 2,
    }
}

/// BT.709 limited range Y, Cb, Cr.
fn bt709([r, g, b]: [f64; 3]) -> [f64; 3] {
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    [
        16.0 + y * 219.0 / 255.0,
        128.0 + (b - y) / 1.8556 * 224.0 / 255.0,
        128.0 + (r - y) / 1.5748 * 224.0 / 255.0,
    ]
}

fn assert_close(got: [f64; 3], want: [f64; 3], tolerance: f64, what: &str) {
    let message = format!("{what}: YCbCr {got:.1?}, expected {want:.1?}");
    println!("  {message}");
    let close = |(g, w): (&f64, f64)| (g - w).abs() <= tolerance;
    assert!(got.iter().zip(want).all(close), "{message}");
}

/// Checks the bars up to where scaling may blur the edge of the picture. Chroma gets
/// more room: the encoder compresses the edge together with the picture next to it.
fn assert_black_outside(picture: &Picture, area: Rect) {
    let near = |v: u32, start: u32, len: u32| v + 4 >= start && v < start + len + 4;
    let mut checked = 0;
    for y in 0..picture.h {
        for x in 0..picture.w {
            if near(x, area.x, area.w) && near(y, area.y, area.h) {
                continue;
            }
            let got = picture.at(x, y);
            let off = |i: usize, black: u8| got[i].abs_diff(black);
            let black = off(0, 16) <= 3 && off(1, 128) <= 8 && off(2, 128) <= 8;
            assert!(black, "bar pixel ({x}, {y}) is {got:?}");
            checked += 1;
        }
    }
    assert!(checked > 0);
}

fn average_rgb(device: &ID3D11Device, texture: &ID3D11Texture2D) -> [f64; 3] {
    unsafe {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        let (w, h) = (desc.Width as usize, desc.Height as usize);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut staging = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut staging))
            .unwrap();
        let staging = staging.unwrap();
        let context = device.GetImmediateContext().unwrap();
        context.CopyResource(&staging, texture);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))
            .unwrap();
        let mut sum = [0u64; 3];
        for y in 0..h {
            let row = map.pData.cast::<u8>().add(y * map.RowPitch as usize);
            for bgra in std::slice::from_raw_parts(row, w * 4).as_chunks::<4>().0 {
                for c in 0..3 {
                    sum[c] += u64::from(bgra[2 - c]);
                }
            }
        }
        context.Unmap(&staging, 0);
        sum.map(|s| s as f64 / (w * h) as f64)
    }
}

// ---- Independent decoder: Microsoft's H.264 MFT ----

struct Picture {
    w: u32,
    h: u32,
    stride: usize,
    /// NV12: luma rows, then from `chroma` on interleaved Cb and Cr at half size.
    data: Vec<u8>,
    chroma: usize,
    /// What the stream says about its colors.
    color_info: String,
}

impl Picture {
    fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let (x, y) = (x as usize, y as usize);
        let c = self.chroma + y / 2 * self.stride + x / 2 * 2;
        [
            self.data[y * self.stride + x],
            self.data[c],
            self.data[c + 1],
        ]
    }

    fn average(&self, area: Rect) -> [f64; 3] {
        let mut sum = [0.0; 3];
        for y in area.y..area.y + area.h {
            for x in area.x..area.x + area.w {
                for (s, v) in sum.iter_mut().zip(self.at(x, y)) {
                    *s += f64::from(v);
                }
            }
        }
        sum.map(|s| s / f64::from(area.w * area.h))
    }
}

/// Decodes all frames and returns the last picture. Needs a live `Encoder`,
/// which keeps Media Foundation started.
fn decode(frames: &[EncodedFrame], size: (u32, u32)) -> Picture {
    unsafe {
        let decoder: IMFTransform =
            CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER).unwrap();
        let input = MFCreateMediaType().unwrap();
        input
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .unwrap();
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).unwrap();
        decoder.SetInputType(0, &input, 0).unwrap();
        let output = decoder.GetOutputAvailableType(0, 0).unwrap();
        decoder.SetOutputType(0, &output, 0).unwrap();

        let mut last = None;
        for (i, frame) in frames.iter().enumerate() {
            let len = frame.data.len();
            let buffer = MFCreateMemoryBuffer(len as u32).unwrap();
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None).unwrap();
            data.copy_from_nonoverlapping(frame.data.as_ptr(), len);
            buffer.Unlock().unwrap();
            buffer.SetCurrentLength(len as u32).unwrap();
            let sample = MFCreateSample().unwrap();
            sample.AddBuffer(&buffer).unwrap();
            sample.SetSampleTime(i as i64 * 166_667).unwrap();
            decoder.ProcessInput(0, &sample, 0).unwrap();
            last = newest_decoded(&decoder, size).or(last);
        }
        decoder
            .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)
            .unwrap();
        newest_decoded(&decoder, size)
            .or(last)
            .expect("nothing decoded")
    }
}

/// Takes every picture the decoder has ready and returns the last one.
fn newest_decoded(decoder: &IMFTransform, (w, h): (u32, u32)) -> Option<Picture> {
    let mut last = None;
    loop {
        unsafe {
            let size = decoder.GetOutputStreamInfo(0).unwrap().cbSize;
            let sample = MFCreateSample().unwrap();
            sample
                .AddBuffer(&MFCreateMemoryBuffer(size).unwrap())
                .unwrap();
            let mut out = [MFT_OUTPUT_DATA_BUFFER {
                pSample: ManuallyDrop::new(Some(sample.clone())),
                ..Default::default()
            }];
            let result = decoder.ProcessOutput(0, &mut out, &mut 0);
            let [out] = out;
            drop(ManuallyDrop::into_inner(out.pSample));
            drop(ManuallyDrop::into_inner(out.pEvents));
            match result {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return last,
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let format = decoder.GetOutputAvailableType(0, 0).unwrap();
                    decoder.SetOutputType(0, &format, 0).unwrap();
                    continue;
                }
                Err(e) => panic!("decoder: {e}"),
            }
            let format = decoder.GetOutputCurrentType(0).unwrap();
            assert_eq!(format.GetGUID(&MF_MT_SUBTYPE).unwrap(), MFVideoFormat_NV12);
            let coded = format.GetUINT64(&MF_MT_FRAME_SIZE).unwrap();
            let (stride, rows) = ((coded >> 32) as usize, coded as u32 as usize);
            assert!(stride >= w as usize && rows >= h as usize);
            let info = |key| format.GetUINT32(key).ok();
            let color_info = format!(
                "stream says matrix {:?}, range {:?}, primaries {:?}, transfer {:?}",
                info(&MF_MT_YUV_MATRIX),
                info(&MF_MT_VIDEO_NOMINAL_RANGE),
                info(&MF_MT_VIDEO_PRIMARIES),
                info(&MF_MT_TRANSFER_FUNCTION),
            );
            let buffer = sample.ConvertToContiguousBuffer().unwrap();
            let (mut data, mut len) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut data, None, Some(&mut len)).unwrap();
            let copy = std::slice::from_raw_parts(data, len as usize).to_vec();
            buffer.Unlock().unwrap();
            last = Some(Picture {
                w,
                h,
                stride,
                data: copy,
                chroma: stride * rows,
                color_info,
            });
        }
    }
}
