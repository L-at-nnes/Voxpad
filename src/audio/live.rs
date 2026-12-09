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
    /// Leaving programs out needs Windows 10 version 2004 or later.
    NeedsNewerWindows,
}

type Frame = [f32; 2];

/// The audio of one source (the whole PC, or one program) for one target, waiting for its
/// device.
struct Ring {
    inner: Mutex<RingInner>,
    in_rate: u32,
    /// The source is gone: the target forgets this ring.
    closed: AtomicBool,
}

#[derive(Default)]
struct RingInner {
    frames: VecDeque<Frame>,
    reader: Reader,
}

impl Ring {
    fn new(in_rate: u32) -> Arc<Ring> {
        Arc::new(Ring {
            inner: Mutex::new(RingInner::default()),
            in_rate,
            closed: AtomicBool::new(false),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RingInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn push(&self, frames: &[Frame]) {
        let mut inner = self.lock();
        inner.frames.extend(frames.iter().copied());
        trim(&mut inner.frames, self.in_rate);
    }
}

/// What a target plays: the sum of its sources.
type Sources = Arc<Mutex<Vec<Arc<Ring>>>>;

/// One new source: a ring in every target.
fn add_source(targets: &[Sources], in_rate: u32) -> Vec<Arc<Ring>> {
    targets
        .iter()
        .map(|sources| {
            let ring = Ring::new(in_rate);
            sources
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(ring.clone());
            ring
        })
        .collect()
}

fn close_source(rings: &[Arc<Ring>]) {
    for ring in rings {
        ring.closed.store(true, Ordering::Relaxed);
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
    /// The outputs that get this app's sound through the relay: all of them when the whole
    /// device is recorded, none when programs are recorded one by one (this app is left out).
    own_sound_targets: Vec<String>,
    /// The loudest sample since the level was last read, as the bits of a positive float.
    peak: Arc<AtomicU32>,
    dead: Arc<AtomicBool>,
    /// Ends the thread that follows the programs.
    stop: Arc<AtomicBool>,
    _streams: Vec<SyncSender<()>>,
}

impl Drop for LiveRelay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl LiveRelay {
    /// Records `source` in loopback and plays it on each of `targets` (device and name). With
    /// programs in `excluded` (executable names), records every program with sound but those,
    /// one by one, instead of the whole device.
    pub fn start(
        source: cpal::Device,
        targets: Vec<(cpal::Device, String)>,
        excluded: Vec<String>,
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
        let stop = Arc::new(AtomicBool::new(false));
        let mut sinks: Vec<Sources> = Vec::new();
        let mut names = Vec::new();

        for (device, name) in targets {
            let sources: Sources = Arc::default();
            let (thread_sources, thread_dead) = (sources.clone(), dead.clone());
            let opened = run_stream(move || build_sink(&device, thread_sources, thread_dead));
            match opened {
                Some(keep) => {
                    streams.push(keep);
                    sinks.push(sources);
                    names.push(name);
                }
                None => log::error!("live: could not open the output {name}"),
            }
        }
        if sinks.is_empty() {
            return Err(LiveError::OutputFailed);
        }

        let excluded_any = !excluded.is_empty();
        if excluded.is_empty() {
            let rings = add_source(&sinks, in_rate);
            let (thread_peak, thread_dead) = (peak.clone(), dead.clone());
            let capturing =
                run_stream(move || build_capture(&source, rings, thread_peak, thread_dead))
                    .ok_or(LiveError::CaptureFailed)?;
            streams.push(capturing);
        } else {
            #[cfg(windows)]
            {
                if !crate::audio::process_capture::supported() {
                    return Err(LiveError::NeedsNewerWindows);
                }
                let (thread_peak, thread_stop) = (peak.clone(), stop.clone());
                std::thread::spawn(move || {
                    follow_programs(sinks, excluded, thread_peak, thread_stop)
                });
            }
            #[cfg(not(windows))]
            {
                let _ = excluded;
                return Err(LiveError::NeedsNewerWindows);
            }
        }

        log::info!("live: relaying the PC's sound to {names:?}");
        Ok(LiveRelay {
            own_sound_targets: if excluded_any { Vec::new() } else { names },
            peak,
            dead,
            stop,
            _streams: streams,
        })
    }

    /// The outputs that already get this app's sound through the relay.
    pub fn own_sound_targets(&self) -> &[String] {
        &self.own_sound_targets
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

/// Records each program that makes sound, except the excluded ones, and starts or stops
/// recording as programs come and go.
#[cfg(windows)]
fn follow_programs(
    sinks: Vec<Sources>,
    excluded: Vec<String>,
    peak: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
) {
    use crate::audio::{apps, process_capture};
    use std::collections::HashMap;
    use std::time::Instant;

    struct Recording {
        stop: Arc<AtomicBool>,
        finished: Arc<AtomicBool>,
    }
    let mut recording: HashMap<u32, Recording> = HashMap::new();
    // a program that could not be recorded is left alone for a while
    let mut failed: HashMap<u32, Instant> = HashMap::new();
    let own = std::process::id();

    while !stop.load(Ordering::Relaxed) {
        let sessions: Vec<_> = apps::sessions().into_iter().map(|(s, _)| s).collect();
        let roots = apps::roots_to_capture(&sessions, &apps::processes(), &excluded, own);

        recording.retain(|pid, rec| {
            let keep = !rec.finished.load(Ordering::Relaxed) && roots.contains(pid);
            if !keep {
                rec.stop.store(true, Ordering::Relaxed);
            }
            keep
        });
        failed.retain(|_, at| at.elapsed() < Duration::from_secs(5));

        for pid in roots {
            if recording.contains_key(&pid) || failed.contains_key(&pid) {
                continue;
            }
            let rec = Recording {
                stop: Arc::new(AtomicBool::new(false)),
                finished: Arc::new(AtomicBool::new(false)),
            };
            let rings = add_source(&sinks, process_capture::RATE);
            let (one_stop, finished, peak) = (rec.stop.clone(), rec.finished.clone(), peak.clone());
            std::thread::spawn(move || {
                let result = process_capture::capture(pid, &one_stop, |frames| {
                    let loudest = frames.iter().flatten().fold(0.0f32, |m, s| m.max(s.abs()));
                    peak.fetch_max(loudest.to_bits(), Ordering::Relaxed);
                    for ring in &rings {
                        ring.push(frames);
                    }
                });
                if let Err(e) = result {
                    log::warn!("live: could not record the program {pid}: {e}");
                }
                close_source(&rings);
                finished.store(true, Ordering::Relaxed);
            });
            recording.insert(pid, rec);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    for rec in recording.values() {
        rec.stop.store(true, Ordering::Relaxed);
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
                        let loudest = frames.iter().flatten().fold(0.0f32, |m, s| m.max(s.abs()));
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
    sources: Sources,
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
            let mut frames: Vec<Frame> = Vec::new();
            let mut part: Vec<Frame> = Vec::new();
            device
                .build_output_stream(
                    stream_config,
                    move |out: &mut [$ty], _| {
                        let count = out.len() / channels;
                        frames.clear();
                        frames.resize(count, [0.0; 2]);
                        part.resize(count, [0.0; 2]);
                        let mut sources = sources.lock().unwrap_or_else(|e| e.into_inner());
                        sources.retain(|r| !r.closed.load(Ordering::Relaxed));
                        for ring in sources.iter() {
                            let mut guard = ring.lock();
                            let RingInner {
                                frames: queue,
                                reader,
                            } = &mut *guard;
                            reader.read(queue, ring.in_rate, out_rate, &mut part);
                            for (sum, p) in frames.iter_mut().zip(&part) {
                                sum[0] += p[0];
                                sum[1] += p[1];
                            }
                        }
                        drop(sources);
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
        let ring = Ring::new(1000);
        for _ in 0..100 {
            ring.push(&[[0.1; 2]; 10]);
        }
        assert!(ring.lock().frames.len() <= frames_in(1000, MAX_MS));
    }

    #[test]
    fn a_new_source_gets_a_ring_in_every_target_and_a_closed_one_is_flagged() {
        let targets: Vec<Sources> = vec![Arc::default(), Arc::default()];
        let rings = add_source(&targets, 48_000);
        assert_eq!(rings.len(), 2);
        assert!(targets.iter().all(|t| t.lock().unwrap().len() == 1));
        close_source(&rings);
        assert!(targets[0].lock().unwrap()[0].closed.load(Ordering::Relaxed));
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
