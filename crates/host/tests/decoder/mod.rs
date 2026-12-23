//! An independent decoder for the tests: Microsoft's H.264 MFT.

use std::mem::ManuallyDrop;

use castnoah_host::encoder::EncodedFrame;
use castnoah_host::layout::Rect;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};

pub struct Picture {
    pub w: u32,
    pub h: u32,
    stride: usize,
    /// NV12: luma rows, then from `chroma` on interleaved Cb and Cr at half size.
    data: Vec<u8>,
    chroma: usize,
    /// What the stream says about its colors.
    pub color_info: String,
}

impl Picture {
    pub fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let (x, y) = (x as usize, y as usize);
        let c = self.chroma + y / 2 * self.stride + x / 2 * 2;
        [
            self.data[y * self.stride + x],
            self.data[c],
            self.data[c + 1],
        ]
    }

    pub fn average(&self, area: Rect) -> [f64; 3] {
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
pub fn decode(frames: &[EncodedFrame], size: (u32, u32)) -> Picture {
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
