//! Decides when the latest captured image gets encoded and sent.
//!
//! Frames are only ever dropped here, before encoding, so the H.264 stream
//! never loses a frame that others depend on.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub struct FrameGate {
    interval: Duration,
    next_seq: u32,
    /// Sent and not yet acknowledged, oldest first, and when.
    in_flight: VecDeque<(u32, Instant)>,
    /// An offered image has not been sent yet.
    pending: bool,
    /// Earliest time for the next new image; `None` until the first one.
    fresh_due: Option<Instant>,
    /// Earliest time for the next repeat. Kept apart from `fresh_due` so that
    /// a repeat never pushes back a new image.
    repeat_due: Option<Instant>,
    repeats_left: u32,
    /// When the image has been still for long enough to be sent as a keyframe; `None` once
    /// it has been.
    refresh_due: Option<Instant>,
    /// What `wants_keyframe` answers.
    keyframe: bool,
}

impl FrameGate {
    /// Frames that may be sent but not yet acknowledged.
    pub const MAX_IN_FLIGHT: usize = 3;
    /// How often a still image is sent again, to push it out of the decoder.
    pub const IDLE_REPEATS: u32 = 3;
    /// Frame intervals without a new image before it is repeated.
    const IDLE_INTERVALS: u32 = 3;
    /// How long an image stays before it is sent again as a keyframe. At a constant bit
    /// rate the frames right after a big change are blurred, and repeats hardly help.
    const STILL: Duration = Duration::from_millis(250);

    pub fn new(fps: u32) -> Self {
        Self {
            interval: Duration::from_secs(1) / fps,
            next_seq: 0,
            in_flight: VecDeque::with_capacity(Self::MAX_IN_FLIGHT),
            pending: false,
            fresh_due: None,
            repeat_due: None,
            repeats_left: 0,
            refresh_due: None,
            keyframe: false,
        }
    }

    /// The device starts over: it gets the latest image at once, and what was in flight no
    /// longer counts. The numbering goes on, so that a late acknowledgement of an old
    /// frame cannot be mistaken for one of a new frame.
    ///
    /// From now on there are at most `fps` in a second.
    pub fn restart(&mut self, fps: u32) {
        *self = Self {
            next_seq: self.next_seq,
            pending: true,
            ..Self::new(fps)
        };
    }

    /// The screen produced a new image.
    pub fn offer(&mut self) {
        self.pending = true;
    }

    /// `Some(seq)` means: encode the latest image now and send it as `seq`.
    pub fn poll(&mut self, now: Instant) -> Option<u32> {
        if now < self.next_deadline_from(now)? {
            return None;
        }
        let refresh = !self.pending && self.refresh_due.is_some_and(|due| now >= due);
        self.keyframe = refresh;
        if self.pending || refresh {
            if self.pending {
                self.pending = false;
                self.fresh_due = Some(self.following(self.fresh_due, now));
                self.refresh_due = Some(now + Self::STILL);
            } else {
                self.refresh_due = None;
            }
            self.repeat_due = Some(now + self.interval * Self::IDLE_INTERVALS);
            self.repeats_left = Self::IDLE_REPEATS;
        } else {
            self.repeat_due = Some(self.following(self.repeat_due, now));
            self.repeats_left -= 1;
        }
        let seq = self.next_seq;
        self.next_seq = seq.wrapping_add(1);
        self.in_flight.push_back((seq, now));
        Some(seq)
    }

    /// Whether the frame of the last `poll` that sent one must be a keyframe.
    pub fn wants_keyframe(&self) -> bool {
        self.keyframe
    }

    /// When the oldest frame was sent that the device has not acknowledged.
    pub fn waits_since(&self) -> Option<Instant> {
        self.in_flight.front().map(|(_, at)| *at)
    }

    /// The device received `seq`, and with it everything sent before.
    pub fn ack(&mut self, seq: u32) {
        if let Some(i) = self.in_flight.iter().position(|(s, _)| *s == seq) {
            self.in_flight.drain(..=i);
        }
    }

    /// When `poll` will next succeed, or `None` if only `offer` or `ack` can change that.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.next_deadline_from(Instant::now())
    }

    /// `next_deadline`, with `now` standing in for the first frame's due time.
    fn next_deadline_from(&self, now: Instant) -> Option<Instant> {
        if self.pending {
            (self.in_flight.len() < Self::MAX_IN_FLIGHT).then(|| self.fresh_due.unwrap_or(now))
        } else {
            let repeat = self.repeat_due.filter(|_| self.repeats_left > 0);
            let next = repeat.into_iter().chain(self.refresh_due).min();
            // These never take the last slot: a new image may arrive any moment.
            next.filter(|_| self.in_flight.len() < Self::MAX_IN_FLIGHT - 1)
        }
    }

    /// The slot after `due`. Slots sit on a fixed grid so that late wake-ups do
    /// not lower the frame rate; after falling a whole slot behind, start over
    /// from `now` instead of bursting to catch up.
    fn following(&self, due: Option<Instant>, now: Instant) -> Instant {
        match due {
            Some(due) if now <= due + self.interval => due + self.interval,
            _ => now + self.interval,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: Duration = Duration::from_nanos(1_000_000_000 / 60);

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// A gate with `MAX_IN_FLIGHT` unacknowledged frames, and the time of the last one.
    fn full_gate(t0: Instant) -> (FrameGate, Instant) {
        let mut gate = FrameGate::new(60);
        let mut now = t0;
        for seq in 0..3 {
            now = t0 + ms(20) * seq;
            gate.offer();
            assert_eq!(gate.poll(now), Some(seq));
        }
        (gate, now)
    }

    /// Follows `next_deadline`, acking everything, until the gate has nothing left.
    /// Returns when each frame was sent, and whether as a keyframe.
    fn drain(gate: &mut FrameGate) -> Vec<(Instant, bool)> {
        let mut sent = Vec::new();
        while let Some(t) = gate.next_deadline() {
            let seq = gate.poll(t).expect("poll at the deadline must send");
            gate.ack(seq);
            sent.push((t, gate.wants_keyframe()));
            assert!(sent.len() <= 10, "gate never goes quiet");
        }
        sent
    }

    #[test]
    fn caps_144hz_input_at_60() {
        let mut gate = FrameGate::new(60);
        let t0 = Instant::now();
        let mut sent = 0;
        for i in 0..144 {
            gate.offer();
            let now = t0 + Duration::from_secs(1) * i / 144;
            if let Some(seq) = gate.poll(now) {
                gate.ack(seq);
                sent += 1;
            }
        }
        assert!((59..=61).contains(&sent), "sent {sent}");
    }

    #[test]
    fn holds_60_fps_when_woken_late() {
        let mut gate = FrameGate::new(60);
        let t0 = Instant::now();
        gate.offer();
        assert!(gate.poll(t0).is_some());
        for i in 1..60 {
            gate.offer();
            // Every wake-up is 5 ms late; that must not add up.
            let now = t0 + STEP * i + ms(5);
            let seq = gate.poll(now).expect("on schedule");
            gate.ack(seq);
            assert_eq!(gate.poll(now), None);
            gate.offer();
            assert_eq!(gate.next_deadline(), Some(t0 + STEP * (i + 1)));
        }
    }

    #[test]
    fn does_not_burst_after_a_long_gap() {
        let mut gate = FrameGate::new(60);
        let t0 = Instant::now();
        gate.offer();
        assert_eq!(gate.poll(t0), Some(0));
        let late = t0 + ms(500);
        gate.offer();
        assert_eq!(gate.poll(late), Some(1));
        gate.offer();
        assert_eq!(gate.poll(late + ms(1)), None);
        assert_eq!(gate.next_deadline(), Some(late + STEP));
    }

    #[test]
    fn first_frame_has_a_deadline_that_polls() {
        let mut gate = FrameGate::new(60);
        assert_eq!(gate.next_deadline(), None);
        assert_eq!(gate.poll(Instant::now()), None);
        gate.offer();
        let t = gate.next_deadline().expect("something to send");
        assert_eq!(gate.poll(t), Some(0));
    }

    #[test]
    fn stops_when_acks_stop() {
        let (mut gate, last) = full_gate(Instant::now());
        gate.offer();
        assert_eq!(gate.poll(last + ms(1000)), None);
        assert_eq!(gate.next_deadline(), None);
    }

    #[test]
    fn last_frame_survives_backpressure() {
        let (mut gate, last) = full_gate(Instant::now());
        gate.offer();
        assert_eq!(gate.poll(last + ms(20)), None);
        gate.ack(0);
        let t = gate.next_deadline().expect("the pending frame");
        assert_eq!(gate.poll(t), Some(3));
    }

    #[test]
    fn ack_covers_older_frames() {
        let (mut gate, last) = full_gate(Instant::now());
        gate.ack(2);
        for seq in 3..6 {
            gate.offer();
            assert_eq!(gate.poll(last + ms(20) * seq), Some(seq));
        }
        gate.offer();
        assert_eq!(gate.poll(last + ms(1000)), None);
    }

    #[test]
    fn ignores_unknown_and_repeated_acks() {
        let (mut gate, last) = full_gate(Instant::now());
        gate.ack(99);
        gate.offer();
        assert_eq!(gate.poll(last + ms(20)), None);
        gate.ack(0);
        assert_eq!(gate.poll(last + ms(40)), Some(3));
        gate.ack(0);
        gate.offer();
        assert_eq!(gate.poll(last + ms(60)), None);
    }

    #[test]
    fn restart_forgets_frames_in_flight_but_keeps_counting() {
        let (mut gate, last) = full_gate(Instant::now());
        gate.restart(60);
        // At once, although the slot after `last` has not come yet.
        let now = last + ms(1);
        assert_eq!(gate.poll(now), Some(3));
        for seq in 4..6 {
            gate.offer();
            assert_eq!(gate.poll(now + ms(20) * seq), Some(seq));
        }
        // Late, from before the restart: these are not the frames that wait now.
        for old in 0..3 {
            gate.ack(old);
        }
        gate.offer();
        assert_eq!(gate.poll(now + ms(1000)), None);
        gate.ack(3);
        assert_eq!(gate.poll(now + ms(1000)), Some(6));
    }

    #[test]
    fn seq_wraps() {
        let mut gate = FrameGate::new(60);
        gate.next_seq = u32::MAX - 1;
        let t0 = Instant::now();
        for (i, seq) in [u32::MAX - 1, u32::MAX, 0].into_iter().enumerate() {
            gate.offer();
            assert_eq!(gate.poll(t0 + ms(20) * i as u32), Some(seq));
        }
        // Acking past the wrap releases all three.
        gate.ack(0);
        for i in 3..6 {
            gate.offer();
            assert!(gate.poll(t0 + ms(20) * i).is_some());
        }
    }

    /// What follows a new image sent at `t`, if every frame is acknowledged at once.
    fn still_after(t: Instant) -> Vec<(Instant, bool)> {
        let refresh = t + FrameGate::STILL;
        let repeats = |t| [3, 4, 5].map(|i| (t + STEP * i, false));
        [&repeats(t)[..], &[(refresh, true)], &repeats(refresh)].concat()
    }

    #[test]
    fn repeats_and_refreshes_a_still_image_then_stops() {
        let mut gate = FrameGate::new(60);
        let t0 = Instant::now();
        gate.offer();
        assert_eq!(gate.poll(t0), Some(0));
        assert!(!gate.wants_keyframe());
        gate.ack(0);
        assert_eq!(gate.poll(t0 + STEP * 2), None);
        assert_eq!(drain(&mut gate), still_after(t0));
        assert_eq!(gate.next_deadline(), None);
        assert_eq!(gate.poll(t0 + ms(60_000)), None);
    }

    #[test]
    fn a_new_image_starts_the_still_period_again() {
        // During the repeats, before the refresh, and between it and its repeats.
        for after in [STEP * 4, ms(200), FrameGate::STILL + ms(1)] {
            let mut gate = FrameGate::new(60);
            let t0 = Instant::now();
            gate.offer();
            let fresh = t0 + after;
            while let Some(t) = gate.next_deadline().filter(|t| *t < fresh) {
                let seq = gate.poll(t.max(t0)).unwrap();
                gate.ack(seq);
            }
            gate.offer();
            assert!(gate.poll(fresh).is_some(), "delayed after {after:?}");
            assert!(!gate.wants_keyframe());
            gate.ack(gate.next_seq - 1);
            assert_eq!(drain(&mut gate), still_after(fresh), "{after:?}");
        }
    }

    #[test]
    fn a_moving_image_is_never_refreshed() {
        let mut gate = FrameGate::new(60);
        let t0 = Instant::now();
        // Slower than the refresh takes to come, but only just.
        for i in 0..20 {
            let shown = t0 + (FrameGate::STILL - ms(1)) * i;
            gate.offer();
            let mut now = shown;
            while now < shown + FrameGate::STILL - ms(1) {
                if let Some(seq) = gate.poll(now) {
                    assert!(!gate.wants_keyframe());
                    gate.ack(seq);
                }
                now += ms(1);
            }
        }
    }

    /// Like a repeat, a refresh must not take the slot of a new image.
    #[test]
    fn a_refresh_waits_for_the_device_and_replaces_missed_repeats() {
        let mut gate = FrameGate::new(60);
        let t0 = Instant::now();
        gate.offer();
        assert_eq!(gate.poll(t0), Some(0));
        assert_eq!(gate.poll(t0 + STEP * 3), Some(1));
        assert_eq!(gate.next_deadline(), None);
        assert_eq!(gate.poll(t0 + ms(400)), None);
        gate.ack(1);
        assert_eq!(gate.poll(t0 + ms(400)), Some(2));
        assert!(gate.wants_keyframe());
        gate.ack(2);
        let after = drain(&mut gate);
        assert_eq!(
            after,
            [3, 4, 5].map(|i| (t0 + ms(400) + STEP * i, false)),
            "one refresh, and all its repeats"
        );
    }

    #[test]
    fn a_repeat_does_not_delay_a_fresh_frame() {
        let mut gate = FrameGate::new(60);
        let t0 = Instant::now();
        gate.offer();
        assert_eq!(gate.poll(t0), Some(0));
        gate.ack(0);
        assert_eq!(gate.poll(t0 + STEP * 3), Some(1));
        gate.offer();
        assert_eq!(gate.poll(t0 + STEP * 3 + ms(1)), Some(2));
    }

    #[test]
    fn repeats_leave_a_slot_for_a_fresh_frame() {
        let mut gate = FrameGate::new(60);
        let t0 = Instant::now();
        gate.offer();
        assert_eq!(gate.poll(t0), Some(0));
        assert_eq!(gate.poll(t0 + STEP * 3), Some(1));
        // Two unacked: the third slot is kept for the screen.
        assert_eq!(gate.next_deadline(), None);
        assert_eq!(gate.poll(t0 + ms(1000)), None);
        gate.offer();
        assert_eq!(gate.poll(t0 + ms(1000)), Some(2));
    }

    #[test]
    fn repeats_resume_after_an_ack() {
        let mut gate = FrameGate::new(60);
        let t0 = Instant::now();
        gate.offer();
        assert_eq!(gate.poll(t0), Some(0));
        assert_eq!(gate.poll(t0 + STEP * 3), Some(1));
        gate.ack(1);
        let rest = drain(&mut gate);
        assert_eq!(rest[..], still_after(t0)[1..]);
    }
}
