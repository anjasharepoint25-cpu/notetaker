//! The parts of live recording that don't depend on the sound system, so they can
//! be tested on any computer. The Windows recorder (`recorder.rs`) feeds sound from
//! cpal into a [`Sink`] per track.
//!
//! What this guards against:
//! - a device that stops sending sound (Windows sends nothing from the computer's
//!   sound while nothing plays, or a headset was unplugged): the gap is filled with
//!   silence, so the tracks stay in step and the transcript times stay right;
//! - a device that comes back, or a new one, at another sample rate: its sound is
//!   converted to the rate the file started with;
//! - a full disk or a file that can't be written: reported once, not silently lost;
//! - a crash or power cut: the file's header is brought up to date every few
//!   seconds, so what was recorded can still be read;
//! - a microphone that only sends digital silence (blocked in Windows privacy
//!   settings, or muted): reported once, so it is noticed during the meeting.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A WAV file can hold at most 4 GiB of sound; stop a little before that.
pub const MAX_WAV_BYTES: u64 = 4_000_000_000;

/// No sound for this long counts as a gap, filled with silence.
pub const GAP: Duration = Duration::from_millis(600);

/// Interleaved samples from the device, averaged to one channel.
pub fn to_mono(data: &[f32], channels: usize) -> Vec<f32> {
    data.chunks(channels.max(1)).map(|frame| frame.iter().sum::<f32>() / frame.len() as f32).collect()
}

pub fn to_i16(x: f32) -> i16 {
    (x.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

/// Interleaved samples from the device, averaged to one channel, as 16-bit.
pub fn to_mono_i16(data: &[f32], channels: usize) -> Vec<i16> {
    to_mono(data, channels).into_iter().map(to_i16).collect()
}

/// Linear-interpolation rate converter that keeps its place between buffers.
/// Good enough for speech, which is all this app records.
#[derive(Debug, Clone)]
pub struct Resampler {
    from: u32,
    to: u32,
    /// position of the next output sample, in input samples, relative to `last`
    pos: f64,
    /// the last input sample of the previous buffer
    last: Option<f32>,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Resampler { from: from.max(1), to: to.max(1), pos: 0.0, last: None }
    }

    pub fn input_rate(&self) -> u32 {
        self.from
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if self.from == self.to {
            return input.to_vec();
        }
        if input.is_empty() {
            return vec![];
        }
        let step = self.from as f64 / self.to as f64;
        // sample i of `joined` is `last` (if any) followed by `input`
        let offset = usize::from(self.last.is_some());
        let at = |i: usize| -> f32 {
            if i < offset {
                self.last.unwrap_or(0.0)
            } else {
                input[i - offset]
            }
        };
        let len = input.len() + offset;
        let mut out = Vec::with_capacity((input.len() as f64 / step) as usize + 2);
        let mut pos = self.pos;
        while (pos.floor() as usize) + 1 < len {
            let i = pos.floor() as usize;
            let frac = (pos - i as f64) as f32;
            out.push(at(i) + (at(i + 1) - at(i)) * frac);
            pos += step;
        }
        // carry over: the next buffer starts after the last sample of this one
        self.pos = pos - (len - 1) as f64;
        self.last = input.last().copied();
        out
    }
}

/// How many silent samples to add so a track that stopped receiving sound catches
/// up with the clock. Only fills when nothing has arrived for [`GAP`]: a device whose
/// clock runs a little slow is left alone.
pub fn silence_to_pad(elapsed: Duration, since_last_sound: Duration, rate: u32, written: u64) -> u64 {
    if since_last_sound < GAP {
        return 0;
    }
    let expected = (elapsed.as_secs_f64() * rate as f64) as u64;
    expected.saturating_sub(written)
}

/// Pick the device to record from: the one the user chose if it is still there,
/// otherwise the default (`None`).
pub fn pick_device(names: &[String], wanted: Option<&str>) -> Option<usize> {
    let wanted = wanted.map(str::trim).filter(|w| !w.is_empty())?;
    names.iter().position(|n| n == wanted).or_else(|| names.iter().position(|n| n.eq_ignore_ascii_case(wanted)))
}

/// Notices a microphone that sends nothing but exact zeros (what Windows sends when
/// desktop apps are blocked from the microphone, or the device is muted in hardware).
#[derive(Debug, Default)]
pub struct SilenceWatch {
    silent_for: f64,
    warned: bool,
}

impl SilenceWatch {
    pub const AFTER_SECONDS: f64 = 6.0;

    /// Feed one buffer's peak and length; true once, when it has been silent too long.
    pub fn update(&mut self, peak: f32, seconds: f64) -> bool {
        if peak > 0.0 {
            self.silent_for = 0.0;
            return false;
        }
        self.silent_for += seconds;
        if !self.warned && self.silent_for >= Self::AFTER_SECONDS {
            self.warned = true;
            return true;
        }
        false
    }
}

/// Something the user should hear about, coming out of [`Sink::push`].
#[derive(Debug, PartialEq)]
pub enum Notice {
    /// the file reached the size limit; carries the hours it holds
    Full(f64),
    /// writing failed (the disk may be full)
    WriteFailed(String),
}

struct Inner {
    writer: Option<hound::WavWriter<BufWriter<File>>>,
    frames: u64,
    full: bool,
    write_failed: bool,
    last_sound: Instant,
    resampler: Resampler,
}

/// One track's WAV file: mono, 16-bit, at the rate the device had when it started.
pub struct Sink {
    pub rate: u32,
    started: Instant,
    inner: Mutex<Inner>,
}

impl Sink {
    pub fn create(path: &Path, rate: u32) -> Result<Sink, String> {
        let spec = hound::WavSpec { channels: 1, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let writer = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
        let now = Instant::now();
        Ok(Sink {
            rate,
            started: now,
            inner: Mutex::new(Inner {
                writer: Some(writer),
                frames: 0,
                full: false,
                write_failed: false,
                last_sound: now,
                resampler: Resampler::new(rate, rate),
            }),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn frames(&self) -> u64 {
        self.lock().frames
    }

    /// A (new) device is about to send sound at `device_rate`.
    pub fn attach(&self, device_rate: u32) {
        let mut inner = self.lock();
        inner.resampler = Resampler::new(device_rate, self.rate);
        inner.last_sound = Instant::now();
    }

    /// Add mono sound that arrived from the device.
    pub fn push(&self, mono: &[f32]) -> Option<Notice> {
        let mut inner = self.lock();
        inner.last_sound = Instant::now();
        let samples = inner.resampler.process(mono);
        Self::write(&mut inner, samples.into_iter().map(to_i16), self.rate)
    }

    /// Fill a gap in the sound with silence, so this track keeps time with the others.
    pub fn pad_to_now(&self) -> Option<Notice> {
        self.pad_to(self.started.elapsed())
    }

    pub fn pad_to(&self, elapsed: Duration) -> Option<Notice> {
        let mut inner = self.lock();
        let n = silence_to_pad(elapsed, inner.last_sound.elapsed(), self.rate, inner.frames);
        if n == 0 {
            return None;
        }
        Self::write(&mut inner, std::iter::repeat_n(0i16, n as usize), self.rate)
    }

    fn write(inner: &mut Inner, samples: impl ExactSizeIterator<Item = i16>, rate: u32) -> Option<Notice> {
        if inner.full || inner.write_failed {
            return None;
        }
        let n = samples.len() as u64;
        if 2 * (inner.frames + n) > MAX_WAV_BYTES {
            inner.full = true;
            return Some(Notice::Full(MAX_WAV_BYTES as f64 / (2.0 * rate as f64 * 3600.0)));
        }
        let writer = inner.writer.as_mut()?;
        for x in samples {
            if let Err(e) = writer.write_sample(x) {
                inner.write_failed = true;
                return Some(Notice::WriteFailed(e.to_string()));
            }
        }
        inner.frames += n;
        None
    }

    /// Bring the file's header up to date, so the file can be read even if the app
    /// is killed before it finishes.
    pub fn checkpoint(&self) -> Option<Notice> {
        let mut inner = self.lock();
        if inner.write_failed {
            return None;
        }
        let result = inner.writer.as_mut().map(|w| w.flush());
        match result {
            Some(Err(e)) => {
                inner.write_failed = true;
                Some(Notice::WriteFailed(e.to_string()))
            }
            _ => None,
        }
    }

    /// Close the file properly.
    pub fn finish(&self) -> Result<(), String> {
        match self.lock().writer.take() {
            Some(w) => w.finalize().map_err(|e| e.to_string()),
            None => Ok(()),
        }
    }
}

pub fn notice_text(n: &Notice) -> String {
    match n {
        Notice::Full(hours) => format!(
            "This recording reached the longest Notetaker can save in one go (about {hours:.0} hours); \
             the rest was not recorded. Stop and start a new recording to go on."
        ),
        Notice::WriteFailed(e) => format!(
            "Notetaker could not save the sound to disk ({e}). The disk may be full. \
             Stop the recording to keep what was saved so far."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_becomes_mono_16_bit() {
        assert_eq!(to_mono_i16(&[1.0, 0.0, -0.5, -0.5, 2.0, 2.0], 2), vec![16384, -16384, 32767]);
        assert_eq!(to_mono_i16(&[0.25, 0.25, 0.25, 0.25], 4), vec![8192]);
        assert_eq!(to_mono_i16(&[0.5], 1), vec![16384]);
        assert_eq!(to_mono_i16(&[0.5, 0.5], 0), vec![16384, 16384]);
    }

    #[test]
    fn same_rate_passes_through() {
        let mut r = Resampler::new(48_000, 48_000);
        assert_eq!(r.process(&[0.1, 0.2, 0.3]), vec![0.1, 0.2, 0.3]);
    }

    #[test]
    fn resampling_keeps_the_length_across_buffers() {
        // 1 second at 44.1 kHz in odd-sized buffers becomes 1 second at 48 kHz
        let mut r = Resampler::new(44_100, 48_000);
        let input: Vec<f32> = (0..44_100).map(|i| (i as f32 / 100.0).sin()).collect();
        let out: usize = input.chunks(441 + 7).map(|c| r.process(c).len()).sum();
        assert!((out as i64 - 48_000).abs() <= 2, "got {out}");

        let mut down = Resampler::new(48_000, 16_000);
        let out: usize = vec![0.0f32; 48_000].chunks(1000).map(|c| down.process(c).len()).sum();
        assert!((out as i64 - 16_000).abs() <= 2, "got {out}");
    }

    #[test]
    fn resampling_follows_a_ramp_without_jumps_at_buffer_edges() {
        let mut r = Resampler::new(16_000, 48_000);
        let ramp: Vec<f32> = (0..1600).map(|i| i as f32 / 1600.0).collect();
        let out: Vec<f32> = ramp.chunks(100).flat_map(|c| r.process(c)).collect();
        for pair in out.windows(2) {
            let d = pair[1] - pair[0];
            assert!((0.0..0.001).contains(&d), "step {d}");
        }
    }

    #[test]
    fn gaps_are_filled_only_when_the_sound_stopped() {
        let s = Duration::from_secs;
        // still arriving: leave a slow clock alone
        assert_eq!(silence_to_pad(s(10), Duration::from_millis(20), 16_000, 150_000), 0);
        // nothing for 2 s: catch up with the clock
        assert_eq!(silence_to_pad(s(10), s(2), 16_000, 130_000), 30_000);
        // already ahead: nothing to add
        assert_eq!(silence_to_pad(s(10), s(2), 16_000, 170_000), 0);
    }

    #[test]
    fn chosen_device_or_default() {
        let names = vec!["Microphone (Realtek)".to_string(), "Headset (Jabra)".to_string()];
        assert_eq!(pick_device(&names, Some("Headset (Jabra)")), Some(1));
        assert_eq!(pick_device(&names, Some("headset (jabra)")), Some(1));
        assert_eq!(pick_device(&names, Some("Gone (USB)")), None);
        assert_eq!(pick_device(&names, Some("  ")), None);
        assert_eq!(pick_device(&names, None), None);
    }

    #[test]
    fn silent_microphone_is_reported_once() {
        let mut w = SilenceWatch::default();
        assert!(!w.update(0.0, 5.0));
        assert!(!w.update(0.2, 0.1)); // real sound resets it
        assert!(!w.update(0.0, 5.0));
        assert!(w.update(0.0, 1.0));
        assert!(!w.update(0.0, 10.0));
    }

    fn read(path: &Path) -> (hound::WavSpec, Vec<i16>) {
        let mut r = hound::WavReader::open(path).unwrap();
        let spec = r.spec();
        (spec, r.samples::<i16>().map(Result::unwrap).collect())
    }

    #[test]
    fn sink_writes_mono_16_bit_and_fills_gaps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mic.wav");
        let sink = Sink::create(&path, 1000).unwrap();
        assert_eq!(sink.push(&[0.5; 100]), None);
        // the device went quiet: 1 s after the start the track holds 1 s of sound
        {
            let mut inner = sink.lock();
            inner.last_sound = Instant::now() - Duration::from_secs(1);
        }
        assert_eq!(sink.pad_to(Duration::from_secs(1)), None);
        assert_eq!(sink.frames(), 1000);
        // a new device at twice the rate
        sink.attach(2000);
        sink.push(&[0.25; 200]);
        assert!((sink.frames() as i64 - 1100).abs() <= 1);
        sink.finish().unwrap();
        let (spec, samples) = read(&path);
        assert_eq!((spec.channels, spec.bits_per_sample, spec.sample_rate), (1, 16, 1000));
        assert_eq!(samples.len() as u64, sink.frames());
        assert_eq!(samples[0], 16384);
        assert_eq!(samples[500], 0);
    }

    #[test]
    fn checkpoint_leaves_a_readable_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("system.wav");
        let sink = Sink::create(&path, 8000).unwrap();
        sink.push(&[0.1; 800]);
        assert_eq!(sink.checkpoint(), None);
        // read it while the sink is still open, as after a crash
        let (_, samples) = read(&path);
        assert_eq!(samples.len(), 800);
        sink.finish().unwrap();
        assert!(sink.finish().is_ok(), "finishing twice is harmless");
    }

    #[test]
    fn sink_stops_at_the_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        let sink = Sink::create(&dir.path().join("long.wav"), 48_000).unwrap();
        sink.lock().frames = MAX_WAV_BYTES / 2 - 10;
        match sink.push(&[0.0; 100]) {
            Some(Notice::Full(hours)) => assert!((hours - 11.6).abs() < 0.1, "{hours}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(sink.push(&[0.0; 100]), None, "reported once");
        assert!(notice_text(&Notice::Full(11.6)).contains("about 12 hours"));
    }
}
