//! Decodes H.264 straight onto the window.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver};

use android_activity::AndroidAppWaker;
use anyhow::{Context, bail, ensure};
use ndk::media::media_codec::{AsyncNotifyCallback, MediaCodec, MediaCodecDirection};
use ndk::media::media_format::MediaFormat;
use ndk::native_window::NativeWindow;

const MIME: &str = "video/avc";
/// The decoder hands back only a timestamp with each picture, so that carries the
/// sequence number, spaced like video at 60 fps.
const TIMESTAMP_STEP: u64 = 16_667;

// Values of `android.media.MediaFormat`.
const COLOR_STANDARD_BT709: i32 = 1;
const COLOR_RANGE_LIMITED: i32 = 2;
const COLOR_TRANSFER_SDR_VIDEO: i32 = 3;

/// Has let go of the window once it is dropped.
pub struct Decoder {
    codec: MediaCodec,
    events: Receiver<Event>,
    /// Input buffers of the codec that are free to fill.
    free: VecDeque<usize>,
}

/// One encoded picture.
pub struct Frame {
    pub seq: u32,
    pub data: Vec<u8>,
}

/// What the codec reports from its own thread.
enum Event {
    InputFree(usize),
    Decoded { buffer: usize, seq: u32 },
    Failed(String),
}

/// What happened to frames, by sequence number.
#[derive(Default)]
pub struct Progress {
    /// Handed to the codec.
    pub queued: Vec<u32>,
    /// Sent to the screen.
    pub rendered: Option<u32>,
}

impl Decoder {
    /// `waker` is called whenever `advance` has something to do.
    pub fn new(
        window: &NativeWindow,
        (width, height): (u32, u32),
        fps: u32,
        waker: AndroidAppWaker,
    ) -> anyhow::Result<Decoder> {
        let mut format = MediaFormat::new();
        format.set_str("mime", MIME);
        format.set_i32("width", width.try_into()?);
        format.set_i32("height", height.try_into()?);
        format.set_i32("frame-rate", fps.try_into()?);
        format.set_i32("low-latency", 1);
        // The stream does not say what its colors are.
        format.set_i32("color-standard", COLOR_STANDARD_BT709);
        format.set_i32("color-range", COLOR_RANGE_LIMITED);
        format.set_i32("color-transfer", COLOR_TRANSFER_SDR_VIDEO);

        let mut codec = MediaCodec::from_decoder_type(MIME).context("no H.264 decoder")?;
        let (sender, events) = mpsc::channel();
        let notify = move |event| {
            // Fails only while the decoder is being dropped.
            _ = sender.send(event);
            waker.wake();
        };
        codec.set_async_notify_callback(Some(AsyncNotifyCallback {
            on_input_available: Some(Box::new({
                let notify = notify.clone();
                move |buffer| notify(Event::InputFree(buffer))
            })),
            on_output_available: Some(Box::new({
                let notify = notify.clone();
                move |buffer, info| {
                    let time = info.presentation_time_us() as u64;
                    let seq = (time / TIMESTAMP_STEP) as u32;
                    notify(Event::Decoded { buffer, seq });
                }
            })),
            on_format_changed: None,
            on_error: Some(Box::new(move |error, _, detail| {
                notify(Event::Failed(format!("{error}: {detail:?}")));
            })),
        }))?;
        codec
            .configure(&format, Some(window), MediaCodecDirection::Decoder)
            .context("cannot configure the decoder")?;
        codec.start().context("cannot start the decoder")?;
        Ok(Decoder {
            codec,
            events,
            free: VecDeque::new(),
        })
    }

    /// Shows what has been decoded, and takes from `frames` what the codec has room for.
    /// Never waits.
    pub fn advance(&mut self, frames: &mut VecDeque<Frame>) -> anyhow::Result<Progress> {
        let mut progress = Progress::default();
        let mut newest = None;
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::InputFree(buffer) => self.free.push_back(buffer),
                Event::Decoded { buffer, seq } => {
                    // Only the newest picture is worth showing.
                    if let Some((older, _)) = newest.replace((buffer, seq)) {
                        self.codec.release_output_buffer_by_index(older, false)?;
                    }
                }
                Event::Failed(error) => bail!("the decoder failed: {error}"),
            }
        }
        if let Some((buffer, seq)) = newest {
            self.codec.release_output_buffer_by_index(buffer, true)?;
            progress.rendered = Some(seq);
        }
        while !self.free.is_empty()
            && let Some(frame) = frames.pop_front()
            && let Some(buffer) = self.free.pop_front()
        {
            self.fill(buffer, &frame)?;
            progress.queued.push(frame.seq);
        }
        Ok(progress)
    }

    fn fill(&self, buffer: usize, Frame { seq, data }: &Frame) -> anyhow::Result<()> {
        let room = self.codec.input_buffer(buffer).context("no input buffer")?;
        ensure!(
            data.len() <= room.len(),
            "a frame of {} bytes does not fit into {}",
            data.len(),
            room.len()
        );
        room[..data.len()].write_copy_of_slice(data);
        let time = u64::from(*seq) * TIMESTAMP_STEP;
        self.codec
            .queue_input_buffer_by_index(buffer, 0, data.len(), time, 0)?;
        Ok(())
    }
}
