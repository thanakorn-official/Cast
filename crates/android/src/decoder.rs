//! Decodes H.264 straight onto the window.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver};

use android_activity::AndroidAppWaker;
use anyhow::{Context, bail, ensure};
use castnoah_proto::viewer::{Frame, Viewer};
use ndk::media::media_codec::{AsyncNotifyCallback, MediaCodec, MediaCodecDirection};
use ndk::media::media_format::MediaFormat;
use ndk::native_window::NativeWindow;

use crate::now_us;

const MIME: &str = "video/avc";
/// The decoder hands back only a timestamp with each picture, so that carries the
/// sequence number, spaced like video at 60 fps.
const TIMESTAMP_STEP: u64 = 16_667;

// Values of `android.media.MediaFormat`.
const COLOR_STANDARD_BT709: i32 = 1;
const COLOR_RANGE_LIMITED: i32 = 2;
const COLOR_TRANSFER_SDR_VIDEO: i32 = 3;

/// Enough for a keyframe on a small screen.
const MIN_INPUT_SIZE: u32 = 1 << 20;

/// Has let go of the window once it is dropped.
pub struct Decoder {
    codec: MediaCodec,
    events: Receiver<Event>,
    /// Input buffers of the codec that are free to fill.
    free: VecDeque<usize>,
}

/// What the codec reports from its own thread.
enum Event {
    InputFree(usize),
    Decoded { buffer: usize, seq: u32 },
    Failed(String),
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
        // As much as the picture has without compression. Some decoders choose less by
        // themselves than a sharp keyframe takes.
        let input_size = (width * height * 3 / 2).max(MIN_INPUT_SIZE);
        format.set_i32("max-input-size", input_size.try_into()?);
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
            on_error: Some(Box::new(move |error, action, detail| {
                let error = format!("{error}: {detail:?}");
                if action.is_transient() {
                    eprintln!("the decoder goes on after {error}");
                } else {
                    notify(Event::Failed(error));
                }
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

    /// Shows what has been decoded, and takes from the viewer's frames what the codec has
    /// room for. Never waits. After an error, make a new decoder.
    pub fn advance(&mut self, viewer: &mut Viewer) -> anyhow::Result<()> {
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
            viewer.rendered(seq, now_us());
        }
        while let (Some(&buffer), Some(frame)) = (self.free.front(), viewer.frames.front()) {
            self.fill(buffer, frame)?;
            let seq = frame.seq;
            // Only now, so that a frame that could not be queued is not lost.
            self.free.pop_front();
            viewer.frames.pop_front();
            viewer.queued(seq);
        }
        Ok(())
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
