//! Live mode: everything the PC plays is relayed to the virtual microphone.
//!
//! The default output device is recorded in loopback (cpal does this when an output device is
//! opened as an input on WASAPI) and the audio is written to every chosen extra output, which
//! is where the virtual cable sits. The two devices run on their own clocks, so each target
//! reads from its own small buffer, resampled on the fly, and the buffer is kept short.

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::Sample;
use cpal::{SampleFormat, StreamConfig};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Audio waiting to be played is limited to this many milliseconds, and cut back to
/// `TRIM_MS` when it grows past it, so a stalled device never builds up a delay.
const MAX_MS: u32 = 150;
const TRIM_MS: u32 = 50;
/// Playing starts once this much audio is waiting, which absorbs the jitter of the callbacks.
const PREBUFFER_MS: u32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveError {
    /// No virtual microphone output is chosen (or only the default device is).
    NoTarget,
    /// The sound going out of the PC could not be recorded.
    CaptureFailed,
    /// None of the chosen outputs could be opened.
    OutputFailed,
}

type Frame = [f32; 2];

/// The audio of one target, waiting for its device.
struct Ring {
    frames: Mutex<VecDeque<Frame>>,
    in_rate: u32,
}

impl Ring {
    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<Frame>> {
        self.frames.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn push(&self, frames: &[Frame]) {
        let mut ring = self.lock();
        ring.extend(frames.iter().copied());
        trim(&mut ring, self.in_rate);
    }
}

fn frames_in(rate: u32, ms: u32) -> usize {
    (rate as usize * ms as usize) / 1000
}

fn trim(ring: &mut VecDeque<Frame>, rate: u32) {
    if ring.len() > frames_in(rate, MAX_MS) {
        let excess = ring.len() - frames_in(rate, TRIM_MS);
        ring.drain(..excess);
    }
}

/// What a target remembers between two callbacks.
#[derive(Default)]
struct Reader {
    /// Position between the first and the second waiting frame.
    pos: f64,
    playing: bool,
}

impl Reader {
    /// Fills `out` with the waiting audio, converted from `in_rate` to `out_rate`. Silence
    /// while the buffer fills up and when it runs dry.
    fn read(&mut self, ring: &mut VecDeque<Frame>, in_rate: u32, out_rate: u32, out: &mut [Frame]) {
        let step = in_rate as f64 / out_rate.max(1) as f64;
        for frame in out.iter_mut() {
            if !self.playing && ring.len() >= frames_in(in_rate, PREBUFFER_MS).max(2) {
                self.playing = true;
            }
            if !self.playing || ring.len() < 2 {
                self.playing = false;
                *frame = [0.0; 2];
                continue;
            }
            let (a, b) = (ring[0], ring[1]);
            let t = self.pos as f32;
            *frame = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
            self.pos += step;
            while self.pos >= 1.0 && !ring.is_empty() {
                ring.pop_front();
                self.pos -= 1.0;
            }
        }
    }
}

/// One frame of a device with `channels` channels as a stereo frame; surround adds the centre.
fn to_stereo(samples: &[f32]) -> Frame {
    match samples {
        [] => [0.0; 2],
        [m] => [*m; 2],
        [l, r] => [*l, *r],
        [l, r, c, ..] if samples.len() >= 6 => [l + c * 0.707, r + c * 0.707],
        [l, r, ..] => [*l, *r],
    }
}

/// Keeps a stream alive on its own thread (streams are not `Send`) until the sender drops.
fn run_stream(
    build: impl FnOnce() -> Option<cpal::Stream> + Send + 'static,
) -> Option<SyncSender<()>> {
    let (keep_tx, keep_rx) = sync_channel::<()>(1);
    let (ready_tx, ready_rx) = sync_channel::<bool>(1);
    std::thread::spawn(move || {
        let stream = build().filter(|s| s.play().is_ok());
        let _ = ready_tx.send(stream.is_some());
        if stream.is_some() {
            let _ = keep_rx.recv();
        }
    });
    match ready_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(true) => Some(keep_tx),
        Err(RecvTimeoutError::Timeout) => {
            log::warn!("live: a device is slow to open, carrying on");
            Some(keep_tx)
        }
        _ => None,
    }
}

pub struct LiveRelay {
    targets: Vec<String>,
    /// The loudest sample since the level was last read, as the bits of a positive float.
    peak: Arc<AtomicU32>,
    dead: Arc<AtomicBool>,
    _streams: Vec<SyncSender<()>>,
}

impl LiveRelay {
    /// Records `source` in loopback and plays it on each of `targets` (device and name).
    pub fn start(
        source: cpal::Device,
        targets: Vec<(cpal::Device, String)>,
    ) -> Result<LiveRelay, LiveError> {
        if targets.is_empty() {
            return Err(LiveError::NoTarget);
        }
        // cpal only reports the mix format of an output device as an output config; opening
        // the device as an input still records it in loopback, in that same format
        let capture = source
            .default_output_config()
            .map_err(|_| LiveError::CaptureFailed)?;
        let in_rate = capture.sample_rate();

        let peak = Arc::new(AtomicU32::new(0));
        let dead = Arc::new(AtomicBool::new(false));
        let mut streams = Vec::new();
        let mut rings: Vec<Arc<Ring>> = Vec::new();
        let mut names = Vec::new();

        for (device, name) in targets {
            let ring = Arc::new(Ring {
                frames: Mutex::new(VecDeque::new()),
                in_rate,
            });
            let (thread_ring, thread_dead) = (ring.clone(), dead.clone());
            let opened = run_stream(move || build_sink(&device, thread_ring, thread_dead));
            match opened {
                Some(keep) => {
                    streams.push(keep);
                    rings.push(ring);
                    names.push(name);
                }
                None => log::error!("live: could not open the output {name}"),
            }
        }
        if rings.is_empty() {
            return Err(LiveError::OutputFailed);
        }

        let (thread_peak, thread_dead) = (peak.clone(), dead.clone());
        let capturing = run_stream(move || build_capture(&source, rings, thread_peak, thread_dead))
            .ok_or(LiveError::CaptureFailed)?;
        streams.push(capturing);

        log::info!("live: relaying the PC's sound to {names:?}");
        Ok(LiveRelay {
            targets: names,
            peak,
            dead,
            _streams: streams,
        })
    }

    /// The outputs being fed.
    pub fn targets(&self) -> &[String] {
        &self.targets
    }

    /// False once a device went away: the relay has to be stopped.
    pub fn is_alive(&self) -> bool {
        !self.dead.load(Ordering::Relaxed)
    }

    /// The loudest sample (0 to 1) since the previous call.
    pub fn take_level(&self) -> f32 {
        f32::from_bits(self.peak.swap(0, Ordering::Relaxed)).min(1.0)
    }
}

/// A glitch (underrun) is only logged; a device that went away ends the relay.
fn stream_failed(what: &str, error: &cpal::Error, dead: &AtomicBool) {
    match error.kind() {
        cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated => {
            log::error!("live: {what} lost: {error}");
            dead.store(true, Ordering::Relaxed);
        }
        _ => log::debug!("live: {what}: {error}"),
    }
}

fn build_capture(
    source: &cpal::Device,
    rings: Vec<Arc<Ring>>,
    peak: Arc<AtomicU32>,
    dead: Arc<AtomicBool>,
) -> Option<cpal::Stream> {
    let config = source.default_output_config().ok()?;
    let format = config.sample_format();
    let stream_config: StreamConfig = config.into();
    let channels = stream_config.channels as usize;
    let err_fn = move |e: cpal::Error| stream_failed("capture", &e, &dead);

    macro_rules! build {
        ($ty:ty) => {{
            let mut frames: Vec<Frame> = Vec::new();
            let mut floats: Vec<f32> = Vec::new();
            source
                .build_input_stream(
                    stream_config,
                    move |data: &[$ty], _| {
                        floats.clear();
                        floats.extend(data.iter().map(|s| f32::from_sample(*s)));
                        frames.clear();
                        frames.extend(floats.chunks(channels.max(1)).map(to_stereo));
                        let loudest = frames
                            .iter()
                            .flatten()
                            .fold(0.0f32, |m, s| m.max(s.abs()));
                        peak.fetch_max(loudest.to_bits(), Ordering::Relaxed);
                        for ring in &rings {
                            ring.push(&frames);
                        }
                    },
                    err_fn,
                    None,
                )
                .ok()
        }};
    }
    match format {
        SampleFormat::F32 => build!(f32),
        SampleFormat::I16 => build!(i16),
        SampleFormat::U16 => build!(u16),
        _ => None,
    }
}

fn build_sink(
    device: &cpal::Device,
    ring: Arc<Ring>,
    dead: Arc<AtomicBool>,
) -> Option<cpal::Stream> {
    let config = device.default_output_config().ok()?;
    let format = config.sample_format();
    let out_rate = config.sample_rate();
    let stream_config: StreamConfig = config.into();
    let channels = (stream_config.channels as usize).max(1);
    let err_fn = move |e: cpal::Error| stream_failed("output", &e, &dead);

    macro_rules! build {
        ($ty:ty) => {{
            let mut reader = Reader::default();
            let mut frames: Vec<Frame> = Vec::new();
            device
                .build_output_stream(
                    stream_config,
                    move |out: &mut [$ty], _| {
                        frames.resize(out.len() / channels, [0.0; 2]);
                        reader.read(&mut ring.lock(), ring.in_rate, out_rate, &mut frames);
                        for (slot, frame) in out.chunks_mut(channels).zip(&frames) {
                            for (i, s) in slot.iter_mut().enumerate() {
                                let value = match (channels, i) {
                                    (1, _) => (frame[0] + frame[1]) * 0.5,
                                    (_, 0) => frame[0],
                                    (_, 1) => frame[1],
                                    _ => 0.0,
                                };
                                *s = <$ty as cpal::Sample>::from_sample(value.clamp(-1.0, 1.0));
                            }
                        }
                    },
                    err_fn,
                    None,
                )
                .ok()
        }};
    }
    match format {
        SampleFormat::F32 => build!(f32),
        SampleFormat::I16 => build!(i16),
        SampleFormat::U16 => build!(u16),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring_of(values: &[f32]) -> VecDeque<Frame> {
        values.iter().map(|v| [*v, *v]).collect()
    }

    #[test]
    fn nothing_plays_until_the_buffer_is_primed() {
        let mut reader = Reader::default();
        let mut ring = ring_of(&[0.5; 10]);
        let mut out = [[1.0; 2]; 4];
        reader.read(&mut ring, 1000, 1000, &mut out);
        assert!(out.iter().all(|f| *f == [0.0; 2]));
        assert_eq!(ring.len(), 10, "nothing is consumed while priming");
    }

    #[test]
    fn same_rate_passes_audio_through() {
        let mut reader = Reader::default();
        let values: Vec<f32> = (0..50).map(|i| i as f32 / 100.0).collect();
        let mut ring = ring_of(&values);
        let mut out = [[0.0; 2]; 5];
        reader.read(&mut ring, 1000, 1000, &mut out);
        for (i, f) in out.iter().enumerate() {
            assert!((f[0] - values[i]).abs() < 1e-6, "frame {i}: {f:?}");
        }
    }

    #[test]
    fn a_slower_target_resamples_by_interpolating() {
        let mut reader = Reader::default();
        let values: Vec<f32> = (0..50).map(|i| i as f32).collect();
        let mut ring = ring_of(&values);
        let mut out = [[0.0; 2]; 4];
        // 1000 Hz in, 2000 Hz out: every other frame is halfway between two inputs
        reader.read(&mut ring, 1000, 2000, &mut out);
        assert_eq!(out.map(|f| f[0]), [0.0, 0.5, 1.0, 1.5]);
    }

    #[test]
    fn running_dry_gives_silence_then_waits_for_the_buffer_again() {
        let mut reader = Reader::default();
        let mut ring = ring_of(&[0.5; 40]);
        let mut out = [[1.0; 2]; 60];
        reader.read(&mut ring, 1000, 1000, &mut out);
        assert_eq!(out[0], [0.5; 2]);
        assert_eq!(out[59], [0.0; 2], "dry: silence");
        assert!(!reader.playing);
        ring.extend(ring_of(&[0.9; 5]));
        let mut out = [[1.0; 2]; 3];
        reader.read(&mut ring, 1000, 1000, &mut out);
        assert_eq!(out[0], [0.0; 2], "a few frames are not enough to restart");
    }

    #[test]
    fn a_stalled_reader_never_builds_a_delay() {
        let ring = Ring {
            frames: Mutex::new(VecDeque::new()),
            in_rate: 1000,
        };
        for _ in 0..100 {
            ring.push(&[[0.1; 2]; 10]);
        }
        assert!(ring.lock().len() <= frames_in(1000, MAX_MS));
    }

    #[test]
    fn surround_and_mono_become_stereo() {
        assert_eq!(to_stereo(&[0.5]), [0.5, 0.5]);
        assert_eq!(to_stereo(&[0.1, 0.2]), [0.1, 0.2]);
        assert_eq!(to_stereo(&[0.1, 0.2, 0.0, 0.0]), [0.1, 0.2]);
        let s = to_stereo(&[0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
        assert!((s[0] - 0.707).abs() < 1e-6 && (s[1] - 0.707).abs() < 1e-6);
    }
}
