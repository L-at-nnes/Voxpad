use crate::audio::devices;
use crate::audio::live::{LiveError, LiveRelay};
use crate::ctx::{Ctx, Event};
use crate::models::{ErrorCode, PlayingSound, Settings, Sound};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use std::collections::HashMap;
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Length of the fade applied on every transition (start, stop/skip, seek) so nothing ever
/// cuts or jumps abruptly — requested after skip/seek felt like a harsh click to the ear.
const FADE_MS: f64 = 200.0;

/// Shared, atomics-only playback control block — both the local (default device) stream and
/// the optional remote (second output device) stream read/write this, so pause/seek/repeat
/// naturally apply to both without the id-pairing bookkeeping the old `groupedSounds` map did.
pub struct PlaybackControl {
    pub paused: AtomicBool,
    pub repeat: AtomicBool,
    pub should_seek: AtomicBool,
    pub seek_to_frame: AtomicU64,
    /// Set to request a faded stop instead of an instant cut; the stream fades to silence over
    /// `FADE_MS` and then reports itself finished via `EngineEvent::StopComplete`.
    pub should_stop: AtomicBool,
    /// Current playback position in source frames, written by the *local* stream only.
    pub position_frames: AtomicU64,
    pub local_volume_bits: AtomicU32,
    pub remote_volume_bits: AtomicU32,
}

impl PlaybackControl {
    fn new(local_volume: f32, remote_volume: f32) -> Self {
        PlaybackControl {
            paused: AtomicBool::new(false),
            repeat: AtomicBool::new(false),
            should_seek: AtomicBool::new(false),
            seek_to_frame: AtomicU64::new(0),
            should_stop: AtomicBool::new(false),
            position_frames: AtomicU64::new(0),
            local_volume_bits: AtomicU32::new(local_volume.to_bits()),
            remote_volume_bits: AtomicU32::new(remote_volume.to_bits()),
        }
    }
}

struct PlayingSoundHandle {
    sound: Sound,
    control: Arc<PlaybackControl>,
    total_frames: u64,
    sample_rate: u32,
}

enum EngineEvent {
    Finished(u32),
    StopComplete(u32),
}

pub struct AudioEngine {
    ctx: Ctx,
    playing: Mutex<HashMap<u32, PlayingSoundHandle>>,
    /// tab_id -> id of the sound currently playing in that tab (Voxpad plays one sound per
    /// board at a time; playing a new sound in a board stops the previous one there only).
    tab_active: Mutex<HashMap<u32, u32>>,
    next_id: AtomicU32,
    event_tx: SyncSender<EngineEvent>,
    /// Serializes `play()` calls: decoding a long file takes a while, and a second click during
    /// that window would otherwise find nothing to fade out in its tab yet, so both sounds would
    /// start and the older one would be left playing with no reference the UI could stop.
    play_lock: Mutex<()>,
    /// Number of `play()` calls waiting for / holding `play_lock`. While > 0 an empty `playing`
    /// map is just a transition (old sound faded out, new one still decoding), so no
    /// "all finished" event must be emitted — it would wipe the UI's bar for the new sound.
    pending_plays: AtomicU32,
    /// One output stream per device, opened on first use and kept for the whole session: sounds
    /// are mixed into it instead of opening (and closing) a stream for every play, which is
    /// cheaper, lowers the latency and avoids the per-stream leak seen with Windows audio
    /// enhancements.
    mixers: Mutex<HashMap<String, Arc<Mixer>>>,
    /// Live mode: while it runs, the PC's whole sound is relayed to the extra outputs, this
    /// app's included unless programs are left out (this app is then left out too).
    live: Mutex<Option<LiveRelay>>,
}

impl AudioEngine {
    pub fn new(ctx: Ctx) -> Arc<Self> {
        let (event_tx, event_rx) = sync_channel::<EngineEvent>(256);
        let engine = Arc::new(AudioEngine {
            ctx,
            playing: Mutex::new(HashMap::new()),
            tab_active: Mutex::new(HashMap::new()),
            next_id: AtomicU32::new(1),
            event_tx,
            play_lock: Mutex::new(()),
            pending_plays: AtomicU32::new(0),
            mixers: Mutex::new(HashMap::new()),
            live: Mutex::new(None),
        });

        let worker = engine.clone();
        std::thread::spawn(move || {
            for event in event_rx {
                match event {
                    EngineEvent::Finished(id) => worker.finish(id),
                    EngineEvent::StopComplete(id) => worker.stop_complete(id),
                }
            }
        });

        let poller = engine.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(100));
            poller.emit_progress();
            // Backstop: the audio callback *should* report a natural finish itself (via
            // `EngineEvent::Finished`, sent from the realtime thread), but if that ever fails
            // to arrive for any reason, a sound whose position has already reached its end
            // would otherwise sit "playing" forever — silently freezing shuffle's auto-advance
            // and leaving the playback bar stuck. Catch that here within one poll tick (100ms).
            poller.reap_stuck_sounds();
        });

        engine
    }

    /// Poison-tolerant lock helpers: if any operation ever panics while holding one of these
    /// mutexes, a plain `.lock().unwrap()` everywhere else would then panic too (a poisoned
    /// mutex stays poisoned), permanently wedging playback for the rest of the session — one
    /// bad panic would silently kill the whole audio engine. Recovering the guard instead keeps
    /// the engine limping along on whatever state it had, which is always better than "frozen
    /// forever until the app is restarted".
    fn playing_lock(&self) -> std::sync::MutexGuard<'_, HashMap<u32, PlayingSoundHandle>> {
        self.playing.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// The open stream of `device`, opening it the first time (or again after it failed).
    fn mixer_for(&self, device: &cpal::Device) -> Option<Arc<Mixer>> {
        let name = devices::device_name(device)?;
        let mut mixers = self.mixers.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mixer) = mixers.get(&name) {
            if !mixer.dead.load(Ordering::Relaxed) {
                return Some(mixer.clone());
            }
        }
        let mixer = Mixer::open(device.clone())?;
        mixers.insert(name, mixer.clone());
        Some(mixer)
    }

    fn tab_active_lock(&self) -> std::sync::MutexGuard<'_, HashMap<u32, u32>> {
        self.tab_active.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Loudness-normalization gain multiplier for a sound (1.0 if normalization is off or the
    /// sound hasn't been analyzed yet) — shared by both the local and remote volume factors so
    /// normalization levels out loudness for whoever's on the other end too, not just local
    /// monitoring.
    fn normalization_gain(sound: &Sound, settings: &Settings) -> f32 {
        if !settings.normalize {
            return 1.0;
        }
        let Some(rms) = sound.rms else { return 1.0 };
        if rms <= 1e-6 {
            return 1.0;
        }
        let target = 0.12_f64 * 10f64.powf((settings.normalize_strength as f64 - 50.0) / 100.0);
        let mut gain = target / rms as f64;
        if let Some(peak) = sound.peak {
            if peak > 0.0 {
                let ceiling = 0.98 / peak as f64;
                if gain > ceiling {
                    gain = ceiling;
                }
            }
        }
        gain.clamp(0.02, 8.0) as f32
    }

    /// Computes the local-playback volume factor for a sound: its local volume x normalization
    /// gain when normalization is enabled — mirrors `Audio::getVolumeFactor`.
    pub fn volume_factor(sound: &Sound, settings: &Settings) -> f32 {
        let volume = sound.local_volume.unwrap_or(settings.local_volume);
        (volume as f32 / 100.0) * Self::normalization_gain(sound, settings)
    }

    /// Same as `volume_factor` but for the remote (second output device, e.g. VB-Cable) volume
    /// — kept symmetric with `volume_factor` so normalization applies equally to what everyone
    /// else hears.
    pub fn remote_volume_factor(sound: &Sound, settings: &Settings) -> f32 {
        let volume = sound.remote_volume.unwrap_or(settings.remote_volume);
        (volume as f32 / 100.0) * Self::normalization_gain(sound, settings)
    }

    /// Plays `sound`, fading out whatever was playing in `tab_id` first (see `PlaybackControl`
    /// docs) so back-to-back plays crossfade instead of cutting. The devices in
    /// `Settings.outputs` get a copy of the sound too (e.g. VB-Cable, a headset), except the
    /// default device, which always plays.
    /// `force_no_repeat` overrides both the sound's own loop override and the global "loop
    /// everywhere" default — used by shuffle, where looping the same sound forever would
    /// silently defeat "advance to a new random sound" (looks identical to shuffle just
    /// stopping, since nothing ever fires a finish event to trigger the next pick).
    pub fn play(
        self: &Arc<Self>,
        tab_id: u32,
        sound: &Sound,
        settings: &Settings,
        force_no_repeat: bool,
    ) -> Option<PlayingSound> {
        self.pending_plays.fetch_add(1, Ordering::SeqCst);
        let result = self.play_serialized(tab_id, sound, settings, force_no_repeat);
        self.pending_plays.fetch_sub(1, Ordering::SeqCst);
        if result.is_none() {
            // The previous sound was already faded out for nothing; its stop_complete may have
            // skipped the all-finished notification because this play was pending.
            self.notify_if_idle();
        }
        result
    }

    fn play_serialized(
        self: &Arc<Self>,
        tab_id: u32,
        sound: &Sound,
        settings: &Settings,
        force_no_repeat: bool,
    ) -> Option<PlayingSound> {
        let _play_guard = self.play_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.request_fade_stop_tab_active(tab_id);

        let (samples, sample_rate, total_frames) = decode_to_stereo(Path::new(&sound.path))?;
        let samples = Arc::new(samples);

        let local_volume = Self::volume_factor(sound, settings);
        let remote_volume = Self::remote_volume_factor(sound, settings);
        let control = Arc::new(PlaybackControl::new(local_volume, remote_volume));
        let repeat = !force_no_repeat && sound.repeat.unwrap_or(settings.default_loop);
        control.repeat.store(repeat, Ordering::Relaxed);

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);

        let local_device = devices::default_output_device()?;
        let local_name = devices::device_name(&local_device);
        // the outputs live mode feeds already receive this sound through the PC's sound
        let relayed = self.live_targets();
        let remote_devices: Vec<cpal::Device> =
            devices::remote_targets(local_name.as_deref(), &settings.outputs)
                .into_iter()
                .filter(|name| !relayed.iter().any(|r| r == name))
                .filter_map(devices::find_output_device)
                .collect();

        log::info!(
            "play(id={id}, tab_id={tab_id}, sound_id={}, total_frames={total_frames}, sample_rate={sample_rate}, \
             repeat={repeat}, remotes={})",
            sound.id,
            remote_devices.len()
        );

        // the device has to be really open before the sound is announced as playing: one
        // announced without any audio would sit in the bar until stopped by hand
        let Some(local_mixer) = self.mixer_for(&local_device) else {
            log::error!("play(id={id}): could not open the output device");
            self.ctx.emit(Event::Error(ErrorCode::FailedToPlay));
            return None;
        };
        let remote_mixers: Vec<Arc<Mixer>> = remote_devices
            .iter()
            .filter_map(|d| self.mixer_for(d))
            .collect();

        local_mixer.add(Voice::new(
            samples.clone(),
            sample_rate,
            total_frames,
            control.clone(),
            true,
            id,
            self.event_tx.clone(),
            local_mixer.rate,
        ));
        for mixer in &remote_mixers {
            mixer.add(Voice::new(
                samples.clone(),
                sample_rate,
                total_frames,
                control.clone(),
                false,
                id,
                sync_channel(1).0,
                mixer.rate,
            ));
        }

        self.playing_lock().insert(
            id,
            PlayingSoundHandle {
                sound: sound.clone(),
                control: control.clone(),
                total_frames,
                sample_rate,
            },
        );
        self.tab_active_lock().insert(tab_id, id);

        let playing_sound = PlayingSound {
            id,
            length_in_ms: total_frames * 1000 / sample_rate.max(1) as u64,
            read_in_ms: 0,
            paused: false,
            repeat: control.repeat.load(Ordering::Relaxed),
            sound: sound.clone(),
        };
        self.ctx.emit(Event::SoundPlayed(playing_sound.clone()));

        if !settings.push_to_talk_keys.is_empty() {
            if let Some(mgr) = self.ctx.hotkeys() {
                mgr.press_keys(&settings.push_to_talk_keys);
            }
        }

        Some(playing_sound)
    }

    /// Marks whatever's currently playing in `tab_id` to fade out and self-remove — does NOT
    /// remove it synchronously, so it keeps fading while the new sound (about to be inserted by
    /// the caller) fades in over it, producing a crossfade rather than a gap or an overlap at
    /// full volume.
    fn request_fade_stop_tab_active(&self, tab_id: u32) {
        let old_id = self.tab_active_lock().get(&tab_id).copied();
        if let Some(old_id) = old_id {
            if let Some(handle) = self.playing_lock().get(&old_id) {
                handle.control.should_stop.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Requests a faded stop of a specific sound; returns immediately (doesn't block for the
    /// fade), so callers can start the next sound right away for a natural crossfade.
    pub fn stop(&self, id: u32) -> bool {
        let playing = self.playing_lock();
        if let Some(handle) = playing.get(&id) {
            handle.control.should_stop.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    }

    pub fn stop_all(&self) {
        let playing = self.playing_lock();
        for handle in playing.values() {
            handle.control.should_stop.store(true, Ordering::SeqCst);
        }
    }

    fn notify_if_idle(&self) {
        if !self.is_playing() && self.pending_plays.load(Ordering::SeqCst) == 0 {
            self.release_push_to_talk();
            self.ctx.emit(Event::AllSoundsFinished);
        }
    }

    fn release_push_to_talk(&self) {
        let keys = self.ctx.state().settings_lock().push_to_talk_keys.clone();
        if keys.is_empty() {
            return;
        }
        if let Some(mgr) = self.ctx.hotkeys() {
            mgr.release_keys(&keys);
        }
    }

    pub fn pause(&self, id: u32) -> Option<PlayingSound> {
        let playing = self.playing_lock();
        let handle = playing.get(&id)?;
        handle.control.paused.store(true, Ordering::Relaxed);
        Some(self.snapshot(id, handle))
    }

    pub fn resume(&self, id: u32) -> Option<PlayingSound> {
        let playing = self.playing_lock();
        let handle = playing.get(&id)?;
        handle.control.paused.store(false, Ordering::Relaxed);
        Some(self.snapshot(id, handle))
    }

    /// Requests a seek; the callback fades out, jumps, then fades back in rather than jumping
    /// the sample position instantly (which produced an audible click/pop).
    pub fn seek(&self, id: u32, position_ms: u64) -> Option<PlayingSound> {
        let playing = self.playing_lock();
        let handle = playing.get(&id)?;
        let length_ms = handle.total_frames * 1000 / handle.sample_rate.max(1) as u64;
        let target_frame = if length_ms == 0 {
            0
        } else {
            (position_ms as f64 / length_ms as f64 * handle.total_frames as f64) as u64
        };
        handle
            .control
            .seek_to_frame
            .store(target_frame, Ordering::SeqCst);
        handle.control.should_seek.store(true, Ordering::SeqCst);
        handle
            .control
            .position_frames
            .store(target_frame, Ordering::Relaxed);
        Some(self.snapshot(id, handle))
    }

    pub fn set_repeat(&self, id: u32, repeat: bool) {
        if let Some(handle) = self.playing_lock().get(&id) {
            handle.control.repeat.store(repeat, Ordering::Relaxed);
        }
    }

    pub fn set_repeat_for_sound(&self, sound_id: u32, repeat: bool) {
        for handle in self.playing_lock().values() {
            if handle.sound.id == sound_id {
                handle.control.repeat.store(repeat, Ordering::Relaxed);
            }
        }
    }

    pub fn set_local_volume_for_sound(&self, sound_id: u32, factor: f32) {
        for handle in self.playing_lock().values() {
            if handle.sound.id == sound_id {
                handle
                    .control
                    .local_volume_bits
                    .store(factor.to_bits(), Ordering::Relaxed);
            }
        }
    }

    pub fn set_remote_volume_for_sound(&self, sound_id: u32, factor: f32) {
        for handle in self.playing_lock().values() {
            if handle.sound.id == sound_id {
                handle
                    .control
                    .remote_volume_bits
                    .store(factor.to_bits(), Ordering::Relaxed);
            }
        }
    }

    /// Re-applies `settings`-derived volume/normalization to every currently playing sound —
    /// called whenever settings change so master volume and normalization take effect
    /// immediately instead of only on the next `play()`. Sounds with their own per-sound
    /// volume override still use that override (via `volume_factor`/`remote_volume_factor`),
    /// only the normalization gain and the fallback-to-master-volume behavior are live-updated.
    pub fn apply_settings_live(&self, settings: &Settings) {
        for handle in self.playing_lock().values() {
            let local = Self::volume_factor(&handle.sound, settings);
            let remote = Self::remote_volume_factor(&handle.sound, settings);
            handle
                .control
                .local_volume_bits
                .store(local.to_bits(), Ordering::Relaxed);
            handle
                .control
                .remote_volume_bits
                .store(remote.to_bits(), Ordering::Relaxed);
        }
    }

    fn live_lock(&self) -> std::sync::MutexGuard<'_, Option<LiveRelay>> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts relaying the PC's sound to the outputs picked in the settings.
    pub fn start_live(&self, settings: &Settings) -> Result<(), LiveError> {
        let source = devices::default_output_device().ok_or(LiveError::CaptureFailed)?;
        let local_name = devices::device_name(&source);
        let targets: Vec<(cpal::Device, String)> =
            devices::remote_targets(local_name.as_deref(), &settings.outputs)
                .into_iter()
                .filter_map(|name| Some((devices::find_output_device(name)?, name.to_string())))
                .collect();
        if targets.is_empty() {
            return Err(LiveError::NoTarget);
        }
        let mut live = self.live_lock();
        // the old relay is released first: two of them would double the sound
        *live = None;
        *live = Some(LiveRelay::start(
            source,
            targets,
            settings.live_excluded.clone(),
        )?);
        Ok(())
    }

    pub fn stop_live(&self) {
        *self.live_lock() = None;
    }

    /// The loudness since the last call and whether the relay still works; `None` when off.
    pub fn live_status(&self) -> Option<(f32, bool)> {
        self.live_lock()
            .as_ref()
            .map(|live| (live.take_level(), live.is_alive()))
    }

    fn live_targets(&self) -> Vec<String> {
        self.live_lock()
            .as_ref()
            .map(|live| live.own_sound_targets().to_vec())
            .unwrap_or_default()
    }

    pub fn is_playing(&self) -> bool {
        !self.playing_lock().is_empty()
    }

    fn snapshot(&self, id: u32, handle: &PlayingSoundHandle) -> PlayingSound {
        let position_frames = handle.control.position_frames.load(Ordering::Relaxed);
        let length_ms = handle.total_frames * 1000 / handle.sample_rate.max(1) as u64;
        PlayingSound {
            id,
            length_in_ms: length_ms,
            read_in_ms: position_frames * 1000 / handle.sample_rate.max(1) as u64,
            paused: handle.control.paused.load(Ordering::Relaxed),
            repeat: handle.control.repeat.load(Ordering::Relaxed),
            sound: handle.sound.clone(),
        }
    }

    fn emit_progress(&self) {
        let playing = self.playing_lock();
        for (id, handle) in playing.iter() {
            if handle.control.paused.load(Ordering::Relaxed) {
                continue;
            }
            let snap = self.snapshot(*id, handle);
            self.ctx.emit(Event::SoundProgress(snap));
        }
    }

    /// See the call site in `new()` — force-finishes anything whose reported position has
    /// already reached its end (and isn't looping/paused/mid-stop) but is still sitting in
    /// `playing`, in case the realtime callback's own `Finished` event never arrived.
    fn reap_stuck_sounds(&self) {
        let stuck: Vec<u32> = {
            let playing = self.playing_lock();
            playing
                .iter()
                .filter(|(_, h)| {
                    h.total_frames > 0
                        && !h.control.paused.load(Ordering::Relaxed)
                        && !h.control.repeat.load(Ordering::Relaxed)
                        && !h.control.should_stop.load(Ordering::SeqCst)
                        && h.control.position_frames.load(Ordering::Relaxed) >= h.total_frames
                })
                .map(|(id, _)| *id)
                .collect()
        };
        for id in stuck {
            log::warn!("reap_stuck_sounds: force-finishing id={id} (Finished event never arrived)");
            self.finish(id);
        }
    }

    fn finish(&self, id: u32) {
        log::info!("finish(id={id}) called");
        let removed = self.playing_lock().remove(&id);
        let Some(handle) = removed else {
            log::warn!("finish(id={id}): not found in playing map (already removed?)");
            return;
        };
        {
            let mut tab_active = self.tab_active_lock();
            tab_active.retain(|_, active_id| *active_id != id);
        }

        let snap_len_ms = handle.total_frames * 1000 / handle.sample_rate.max(1) as u64;
        let sound_id = handle.sound.id;
        let playing_sound = PlayingSound {
            id,
            length_in_ms: snap_len_ms,
            read_in_ms: snap_len_ms,
            paused: false,
            repeat: false,
            sound: handle.sound,
        };
        log::info!("finish(id={id}, sound_id={sound_id}): emitting sound-finished");
        self.ctx.emit(Event::SoundFinished(playing_sound));

        self.notify_if_idle();
    }

    /// A sound finished fading out after a requested stop/skip (as opposed to `finish`, which
    /// is a natural end-of-track) — tear it down and report `SoundStopped`, not `SoundFinished`:
    /// nothing "finished" from the user's perspective, they stopped it.
    fn stop_complete(&self, id: u32) {
        let removed = self.playing_lock().remove(&id);
        let Some(handle) = removed else {
            return;
        };
        {
            let mut tab_active = self.tab_active_lock();
            tab_active.retain(|_, active_id| *active_id != id);
        }
        // tells the UI a stop (button, hotkey, skip) has really happened
        self.ctx
            .emit(Event::SoundStopped(self.snapshot(id, &handle)));
        self.notify_if_idle();
    }
}

/// Decodes an entire audio file into an interleaved stereo `f32` buffer (mono is duplicated to
/// both channels, >2 channels are downmixed to mono then duplicated) so the realtime callback
/// never has to branch on source channel count.
fn decode_to_stereo(path: &Path) -> Option<(Vec<f32>, u32, u64)> {
    let file = File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .ok()?;
    let mut format = probed.format;

    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)?
        .clone();
    let track_id = track.id;
    let sample_rate = track.codec_params.sample_rate.unwrap_or(44100);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &Default::default())
        .ok()?;

    let mut stereo: Vec<f32> = Vec::new();
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(_) => break,
        };

        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let mut buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        buf.copy_interleaved_ref(decoded);
        let src = buf.samples();

        match channels {
            1 => {
                for &s in src {
                    stereo.push(s);
                    stereo.push(s);
                }
            }
            2 => stereo.extend_from_slice(src),
            n => {
                for frame in src.chunks(n) {
                    let mono: f32 = frame.iter().sum::<f32>() / n as f32;
                    stereo.push(mono);
                    stereo.push(mono);
                }
            }
        }
    }

    if stereo.is_empty() {
        return None;
    }
    let total_frames = (stereo.len() / 2) as u64;
    Some((stereo, sample_rate, total_frames))
}

/// Resampling kernel size: each output frame is a weighted sum of this many source frames.
const SINC_TAPS: usize = 32;
/// Number of precomputed fractional positions between two source frames.
const SINC_PHASES: usize = 512;

/// Builds the windowed-sinc interpolation table used when a file's sample rate differs from
/// the output device's: `SINC_PHASES + 1` rows of `SINC_TAPS` coefficients, row `p` being the
/// kernel for a read position `p / SINC_PHASES` of the way between two source frames. Picking
/// the nearest source frame instead (what the callback used to do) is not band-limited, so it
/// sprayed aliasing all over the spectrum — a gritty, "8-bit" sound on e.g. a 44.1 kHz MP3
/// played on a 48 kHz device. `cutoff` (<= 1.0, relative to the source's Nyquist frequency) is
/// lowered when downsampling so content the device can't represent is filtered out rather
/// than folded back.
fn build_sinc_table(cutoff: f64) -> Vec<f32> {
    use std::f64::consts::PI;
    let half = (SINC_TAPS / 2) as f64;
    let mut table = Vec::with_capacity((SINC_PHASES + 1) * SINC_TAPS);
    for phase in 0..=SINC_PHASES {
        let frac = phase as f64 / SINC_PHASES as f64;
        let mut row = [0.0f64; SINC_TAPS];
        for (tap, coeff) in row.iter_mut().enumerate() {
            // Distance (in source frames) from this tap's frame to the read position.
            let x = tap as f64 - (half - 1.0) - frac;
            let sinc = if x.abs() < 1e-9 {
                1.0
            } else {
                (PI * x * cutoff).sin() / (PI * x * cutoff)
            };
            let window = 0.5 * (1.0 + (PI * x / half).cos()); // Hann
            *coeff = sinc * window;
        }
        // Normalize so every phase has exactly unity gain (no level ripple between phases).
        let sum: f64 = row.iter().sum();
        table.extend(row.iter().map(|c| (c / sum) as f32));
    }
    table
}

#[allow(clippy::too_many_arguments)]
/// A sound being played on one device: its position, fade and the flags it shares with the UI.
struct Voice {
    samples: Arc<Vec<f32>>,
    total_frames: u64,
    ratio: f64,
    sinc: Option<Vec<f32>>,
    fade_frames: f64,
    control: Arc<PlaybackControl>,
    is_local: bool,
    id: u32,
    finished_tx: SyncSender<EngineEvent>,
    cursor: f64,
    fade_gain: f32,
    seeking: bool,
    stopping: bool,
    stop_notified: bool,
    done: bool,
}

impl Voice {
    #[allow(clippy::too_many_arguments)]
    fn new(
        samples: Arc<Vec<f32>>,
        src_rate: u32,
        total_frames: u64,
        control: Arc<PlaybackControl>,
        is_local: bool,
        id: u32,
        finished_tx: SyncSender<EngineEvent>,
        device_rate: u32,
    ) -> Self {
        let ratio = src_rate as f64 / device_rate.max(1) as f64;
        Voice {
            samples,
            total_frames,
            ratio,
            // only needed when the rates differ; at a matching rate frames are copied as-is
            sinc: (src_rate != device_rate).then(|| build_sinc_table((1.0 / ratio).min(1.0))),
            fade_frames: (FADE_MS / 1000.0 * device_rate.max(1) as f64).max(1.0),
            control,
            is_local,
            id,
            finished_tx,
            cursor: 0.0,
            fade_gain: 0.0,
            seeking: false,
            stopping: false,
            stop_notified: false,
            done: false,
        }
    }

    fn render(&mut self, out: &mut [f32], channels: usize) {
        self.done = run_callback(
            out,
            channels,
            &self.samples,
            self.total_frames,
            self.ratio,
            self.sinc.as_deref(),
            self.fade_frames,
            &self.control,
            self.is_local,
            self.id,
            &self.finished_tx,
            &mut self.cursor,
            &mut self.fade_gain,
            &mut self.seeking,
            &mut self.stopping,
            &mut self.stop_notified,
        );
    }
}

/// A device's output stream, open for the whole session. Voices are handed over through
/// `pending` and mixed by the audio callback, which drops them when they end.
struct Mixer {
    pending: Arc<Mutex<Vec<Voice>>>,
    /// Set when the stream reports an error (device unplugged): the next play reopens it.
    dead: Arc<AtomicBool>,
    rate: u32,
    /// The stream is not `Send`, so it lives on its own thread; dropping this ends the thread.
    _keep: SyncSender<()>,
}

impl Mixer {
    fn open(device: cpal::Device) -> Option<Arc<Mixer>> {
        let rate = device.default_output_config().ok()?.sample_rate();
        let pending = Arc::new(Mutex::new(Vec::<Voice>::new()));
        let dead = Arc::new(AtomicBool::new(false));
        let (keep_tx, keep_rx) = sync_channel::<()>(1);
        let (ready_tx, ready_rx) = sync_channel::<bool>(1);

        let (thread_pending, thread_dead) = (pending.clone(), dead.clone());
        std::thread::spawn(move || {
            let stream = build_mixer_stream(&device, thread_pending, thread_dead);
            let opened = match &stream {
                Some(s) => match s.play() {
                    Ok(()) => true,
                    Err(e) => {
                        log::error!("output stream: play() FAILED: {e}");
                        false
                    }
                },
                None => {
                    log::error!("output stream: build FAILED");
                    false
                }
            };
            let _ = ready_tx.send(opened);
            if opened {
                // keeps the stream alive until the mixer is dropped
                let _ = keep_rx.recv();
            }
        });

        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(true) => {}
            Err(RecvTimeoutError::Timeout) => {
                log::warn!("the output device is slow to open, carrying on")
            }
            _ => return None,
        }
        Some(Arc::new(Mixer {
            pending,
            dead,
            rate,
            _keep: keep_tx,
        }))
    }

    fn add(&self, voice: Voice) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(voice);
    }
}

fn build_mixer_stream(
    device: &cpal::Device,
    pending: Arc<Mutex<Vec<Voice>>>,
    dead: Arc<AtomicBool>,
) -> Option<cpal::Stream> {
    let config = device.default_output_config().ok()?;
    let sample_format = config.sample_format();
    let stream_config: StreamConfig = config.into();
    let channels = stream_config.channels as usize;
    let err_fn = move |e| {
        log::error!("audio stream error: {e}");
        dead.store(true, Ordering::Relaxed);
    };

    macro_rules! build {
        ($sample_ty:ty) => {{
            let mut voices: Vec<Voice> = Vec::new();
            let mut voice_buf: Vec<f32> = Vec::new();
            let mut mix: Vec<f32> = Vec::new();
            device
                .build_output_stream(
                    stream_config,
                    move |output: &mut [$sample_ty], _| {
                        mix_voices(
                            output,
                            channels,
                            &pending,
                            &mut voices,
                            &mut voice_buf,
                            &mut mix,
                        );
                    },
                    err_fn,
                    None,
                )
                .ok()
        }};
    }

    match sample_format {
        SampleFormat::F32 => build!(f32),
        SampleFormat::I16 => build!(i16),
        SampleFormat::U16 => build!(u16),
        _ => None,
    }
}

/// The audio callback: adds up every voice of the device and writes the result.
fn mix_voices<S: cpal::Sample + cpal::FromSample<f32>>(
    output: &mut [S],
    channels: usize,
    pending: &Mutex<Vec<Voice>>,
    voices: &mut Vec<Voice>,
    voice_buf: &mut Vec<f32>,
    mix: &mut Vec<f32>,
) {
    // a voice that is being handed over right now simply waits for the next callback
    if let Ok(mut incoming) = pending.try_lock() {
        voices.append(&mut incoming);
    }
    if voices.is_empty() {
        for s in output.iter_mut() {
            *s = S::from_sample(0.0f32);
        }
        return;
    }
    mix.clear();
    mix.resize(output.len(), 0.0);
    voice_buf.resize(output.len(), 0.0);
    for voice in voices.iter_mut() {
        voice.render(voice_buf, channels);
        for (m, s) in mix.iter_mut().zip(voice_buf.iter()) {
            *m += *s;
        }
    }
    voices.retain(|v| !v.done);
    for (o, m) in output.iter_mut().zip(mix.iter()) {
        *o = S::from_sample(m.clamp(-1.0, 1.0));
    }
}

#[allow(clippy::too_many_arguments)]
fn run_callback<S: cpal::Sample + cpal::FromSample<f32>>(
    output: &mut [S],
    device_channels: usize,
    samples: &[f32],
    total_frames: u64,
    ratio: f64,
    sinc: Option<&[f32]>,
    fade_frames: f64,
    control: &PlaybackControl,
    is_local: bool,
    id: u32,
    finished_tx: &SyncSender<EngineEvent>,
    cursor: &mut f64,
    fade_gain: &mut f32,
    seeking: &mut bool,
    stopping: &mut bool,
    stop_notified: &mut bool,
) -> bool {
    // A stop request is honoured even while paused: the output is already silent, so there is
    // no fade to wait for, and without the notification the sound never leaves `playing`.
    if !*stopping && control.should_stop.load(Ordering::SeqCst) {
        *stopping = true;
    }

    if control.paused.load(Ordering::Relaxed) {
        for s in output.iter_mut() {
            *s = S::from_sample(0.0f32);
        }
        if *stopping && is_local && !*stop_notified {
            *stop_notified = true;
            let _ = finished_tx.try_send(EngineEvent::StopComplete(id));
        }
        return *stopping;
    }
    if !*stopping && !*seeking && control.should_seek.load(Ordering::SeqCst) {
        *seeking = true;
    }

    let volume = if is_local {
        f32::from_bits(control.local_volume_bits.load(Ordering::Relaxed))
    } else {
        f32::from_bits(control.remote_volume_bits.load(Ordering::Relaxed))
    };

    let fade_step = (1.0 / fade_frames) as f32;
    let mut finished = false;

    for frame in output.chunks_mut(device_channels) {
        // Ease the fade gain toward its target for this frame: down while stopping/seeking-out,
        // up otherwise (covers both the initial fade-in and the fade-in half of a seek/skip).
        if *stopping || *seeking {
            *fade_gain = (*fade_gain - fade_step).max(0.0);
        } else {
            *fade_gain = (*fade_gain + fade_step).min(1.0);
        }

        if *seeking && *fade_gain <= 0.0 {
            *cursor = control.seek_to_frame.load(Ordering::SeqCst) as f64;
            if is_local {
                control.should_seek.store(false, Ordering::SeqCst);
            }
            *seeking = false;
        }

        if *stopping && *fade_gain <= 0.0 {
            for s in frame.iter_mut() {
                *s = S::from_sample(0.0f32);
            }
            if is_local && !*stop_notified {
                *stop_notified = true;
                let _ = finished_tx.try_send(EngineEvent::StopComplete(id));
            }
            continue;
        }

        let mut idx = *cursor as u64;
        if idx >= total_frames {
            if control.repeat.load(Ordering::Relaxed) {
                *cursor = 0.0;
                idx = 0;
            } else {
                for s in frame.iter_mut() {
                    *s = S::from_sample(0.0f32);
                }
                finished = true;
                continue;
            }
        }

        let g = volume * *fade_gain;
        let (l, r) = match sinc {
            None => (
                samples[(idx * 2) as usize] * g,
                samples[(idx * 2 + 1) as usize] * g,
            ),
            Some(table) => {
                let phase = ((*cursor - idx as f64) * SINC_PHASES as f64).round() as usize;
                let coeffs = &table[phase * SINC_TAPS..][..SINC_TAPS];
                let first = idx as i64 - (SINC_TAPS as i64 / 2 - 1);
                let (mut l, mut r) = (0.0f32, 0.0f32);
                for (tap, &c) in coeffs.iter().enumerate() {
                    // Frames before the start / past the end of the sound count as silence.
                    let f = first + tap as i64;
                    if f >= 0 && (f as u64) < total_frames {
                        l += samples[f as usize * 2] * c;
                        r += samples[f as usize * 2 + 1] * c;
                    }
                }
                (l * g, r * g)
            }
        };

        match device_channels {
            1 => frame[0] = S::from_sample((l + r) * 0.5),
            _ => {
                frame[0] = S::from_sample(l);
                if frame.len() > 1 {
                    frame[1] = S::from_sample(r);
                }
                for s in frame.iter_mut().skip(2) {
                    *s = S::from_sample(0.0f32);
                }
            }
        }

        *cursor += ratio;
    }

    if is_local {
        control
            .position_frames
            .store((*cursor as u64).min(total_frames), Ordering::Relaxed);
        if finished {
            let _ = finished_tx.try_send(EngineEvent::Finished(id));
        }
    }
    finished || (*stopping && *fade_gain <= 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drives `run_callback` directly (no real audio device, no Ctx) far enough past the
    /// end of a short fake "sound" and checks that a `Finished` event actually gets sent —
    /// isolates the natural-end detection from everything else (device I/O, the engine's event
    /// worker thread, Tauri IPC) so it can be verified deterministically.
    #[test]
    fn natural_finish_fires_event() {
        let total_frames: u64 = 10;
        let samples = vec![0.5f32; (total_frames * 2) as usize]; // stereo interleaved
        let control = PlaybackControl::new(1.0, 1.0);
        let (tx, rx) = sync_channel::<EngineEvent>(16);

        let mut cursor = 0.0f64;
        let mut fade_gain = 1.0f32; // already faded in, isolate the finish check
        let mut seeking = false;
        let mut stopping = false;
        let mut stop_notified = false;
        let device_channels = 2usize;
        let ratio = 1.0;
        let fade_frames = 1.0;

        let mut output = vec![0.0f32; 4]; // 2 output frames per callback
        for _ in 0..20 {
            run_callback(
                &mut output,
                device_channels,
                &samples,
                total_frames,
                ratio,
                None,
                fade_frames,
                &control,
                true,
                42,
                &tx,
                &mut cursor,
                &mut fade_gain,
                &mut seeking,
                &mut stopping,
                &mut stop_notified,
            );
        }

        match rx.try_recv() {
            Ok(EngineEvent::Finished(id)) => assert_eq!(id, 42),
            Ok(_) => panic!("expected a Finished event, got a different EngineEvent"),
            Err(e) => panic!("expected a Finished event, channel empty/closed: {e:?}"),
        }
    }

    /// Stopping a paused sound must still report `StopComplete`, or it stays in `playing` forever.
    #[test]
    fn stop_while_paused_completes() {
        let samples = vec![0.5f32; 20];
        let control = PlaybackControl::new(1.0, 1.0);
        control.paused.store(true, Ordering::Relaxed);
        control.should_stop.store(true, Ordering::SeqCst);
        let (tx, rx) = sync_channel::<EngineEvent>(16);
        let (mut cursor, mut fade_gain) = (0.0f64, 1.0f32);
        let (mut seeking, mut stopping, mut stop_notified) = (false, false, false);
        let mut output = vec![0.0f32; 4];
        for _ in 0..3 {
            run_callback(
                &mut output,
                2,
                &samples,
                10,
                1.0,
                None,
                1.0,
                &control,
                true,
                7,
                &tx,
                &mut cursor,
                &mut fade_gain,
                &mut seeking,
                &mut stopping,
                &mut stop_notified,
            );
        }
        assert!(matches!(rx.try_recv(), Ok(EngineEvent::StopComplete(7))));
        assert!(rx.try_recv().is_err(), "StopComplete must be sent once");
    }

    /// Same, but with a long-ish fade-in still in progress when the sound ends (as happens for
    /// short clips shorter than the fade duration) — the finish must fire regardless of where
    /// the fade envelope currently is.
    #[test]
    fn natural_finish_fires_even_mid_fade_in() {
        let total_frames: u64 = 10;
        let samples = vec![0.5f32; (total_frames * 2) as usize];
        let control = PlaybackControl::new(1.0, 1.0);
        let (tx, rx) = sync_channel::<EngineEvent>(16);

        let mut cursor = 0.0f64;
        let mut fade_gain = 0.0f32; // fresh start, fade-in not yet complete
        let mut seeking = false;
        let mut stopping = false;
        let mut stop_notified = false;
        let device_channels = 2usize;
        let ratio = 1.0;
        let fade_frames = 100_000.0; // deliberately much longer than the "sound" itself

        let mut output = vec![0.0f32; 4];
        for _ in 0..20 {
            run_callback(
                &mut output,
                device_channels,
                &samples,
                total_frames,
                ratio,
                None,
                fade_frames,
                &control,
                true,
                7,
                &tx,
                &mut cursor,
                &mut fade_gain,
                &mut seeking,
                &mut stopping,
                &mut stop_notified,
            );
        }

        match rx.try_recv() {
            Ok(EngineEvent::Finished(id)) => assert_eq!(id, 7),
            Ok(_) => panic!("expected a Finished event, got a different EngineEvent"),
            Err(e) => panic!("expected a Finished event, channel empty/closed: {e:?}"),
        }
    }

    /// Repeat (loop) must NOT fire a Finished event — it should just wrap the cursor forever.
    #[test]
    fn repeat_does_not_finish() {
        let total_frames: u64 = 10;
        let samples = vec![0.5f32; (total_frames * 2) as usize];
        let control = PlaybackControl::new(1.0, 1.0);
        control.repeat.store(true, Ordering::Relaxed);
        let (tx, rx) = sync_channel::<EngineEvent>(16);

        let mut cursor = 0.0f64;
        let mut fade_gain = 1.0f32;
        let mut seeking = false;
        let mut stopping = false;
        let mut stop_notified = false;
        let device_channels = 2usize;
        let ratio = 1.0;
        let fade_frames = 1.0;

        let mut output = vec![0.0f32; 4];
        for _ in 0..20 {
            run_callback(
                &mut output,
                device_channels,
                &samples,
                total_frames,
                ratio,
                None,
                fade_frames,
                &control,
                true,
                1,
                &tx,
                &mut cursor,
                &mut fade_gain,
                &mut seeking,
                &mut stopping,
                &mut stop_notified,
            );
        }

        assert!(rx.try_recv().is_err(), "repeat=true must not fire Finished");
    }

    /// Plays a pure tone recorded at `src_rate` through `run_callback` on a fake `device_rate`
    /// device and returns the signal-to-noise ratio (dB) against the mathematically ideal tone
    /// at the device rate — i.e. how much garbage the sample-rate conversion adds.
    fn resampled_tone_snr_db(src_rate: u32, device_rate: u32, freq: f64) -> f64 {
        use std::f64::consts::TAU;
        let total_frames = src_rate as u64; // 1s of source audio
        let mut samples = Vec::with_capacity(total_frames as usize * 2);
        for i in 0..total_frames {
            let s = ((i as f64 / src_rate as f64 * freq * TAU).sin() * 0.5) as f32;
            samples.push(s);
            samples.push(s);
        }
        let control = PlaybackControl::new(1.0, 1.0);
        let (tx, _rx) = sync_channel::<EngineEvent>(16);

        let mut cursor = 0.0f64;
        let mut fade_gain = 1.0f32;
        let mut seeking = false;
        let mut stopping = false;
        let mut stop_notified = false;
        let ratio = src_rate as f64 / device_rate as f64;
        let sinc = (src_rate != device_rate).then(|| build_sinc_table((1.0 / ratio).min(1.0)));

        let out_frames = device_rate as usize / 2; // half a second, well clear of the end
        let mut output = vec![0.0f32; out_frames * 2];
        run_callback(
            &mut output,
            2,
            &samples,
            total_frames,
            ratio,
            sinc.as_deref(),
            1.0,
            &control,
            true,
            1,
            &tx,
            &mut cursor,
            &mut fade_gain,
            &mut seeking,
            &mut stopping,
            &mut stop_notified,
        );

        let (mut signal, mut noise) = (0.0f64, 0.0f64);
        for n in 100..out_frames - 100 {
            let ideal = (n as f64 / device_rate as f64 * freq * TAU).sin() * 0.5;
            let got = output[n * 2] as f64;
            signal += ideal * ideal;
            noise += (got - ideal) * (got - ideal);
        }
        10.0 * (signal / noise).log10()
    }

    /// A file whose sample rate differs from the output device's must still come out clean:
    /// nearest-sample resampling only managed ~28 dB here (audibly gritty, "8-bit" sounding).
    #[test]
    fn resampling_keeps_tones_clean() {
        for (src_rate, device_rate, freq) in [
            (44100, 48000, 1000.0),
            (44100, 48000, 5000.0),
            (22050, 48000, 3000.0),
            (48000, 44100, 5000.0),
        ] {
            let snr = resampled_tone_snr_db(src_rate, device_rate, freq);
            println!("{src_rate} -> {device_rate} Hz, {freq} Hz tone: SNR {snr:.1} dB");
            assert!(
                snr > 60.0,
                "{src_rate} -> {device_rate} Hz, {freq} Hz tone: SNR only {snr:.1} dB"
            );
        }
    }

    /// Writes a minimal valid PCM16 mono WAV file so `AudioEngine::play` can decode a *real*
    /// file through symphonia, exactly like it would for a user's sound.
    fn write_test_wav(path: &std::path::Path, sample_rate: u32, seconds: f32) {
        let num_samples = (sample_rate as f32 * seconds) as u32;
        let data_size = num_samples * 2; // 16-bit mono
        let mut buf = Vec::new();
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&(36 + data_size).to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&1u16.to_le_bytes()); // mono
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
        buf.extend_from_slice(&2u16.to_le_bytes()); // block align
        buf.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_size.to_le_bytes());
        // A quiet 440Hz tone rather than silence, in case a decoder/backend ever special-cases
        // an all-zero buffer.
        for i in 0..num_samples {
            let t = i as f32 / sample_rate as f32;
            let sample = (t * 440.0 * std::f32::consts::TAU).sin() * 0.05 * i16::MAX as f32;
            buf.extend_from_slice(&(sample as i16).to_le_bytes());
        }
        std::fs::write(path, buf).expect("failed to write test wav");
    }

    /// Opens a *real* cpal output stream on the actual default device and decodes a *real*
    /// short WAV file through symphonia (i.e. everything `AudioEngine::play` does, minus the
    /// event plumbing, which needs a whole Ctx) — verifies the finish detection survives real device callback
    /// timing/scheduling, not just 20 manually-driven invocations of the callback function.
    #[test]
    fn real_device_stream_fires_finished_for_a_short_wav() {
        let dir = std::env::temp_dir().join(format!("voxpad_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav_path = dir.join("tone.wav");
        write_test_wav(&wav_path, 8000, 0.3); // short: 0.3s @ 8kHz

        let (samples, sample_rate, total_frames) =
            decode_to_stereo(&wav_path).expect("failed to decode the test wav via symphonia");
        assert!(total_frames > 0, "decoded wav has zero frames");
        let samples = Arc::new(samples);

        // CI runners have no audio hardware: skip instead of failing.
        let Some(device) = devices::default_output_device() else {
            eprintln!("skipping: no default output device on this machine");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };
        let control = Arc::new(PlaybackControl::new(1.0, 1.0));
        let (tx, rx) = sync_channel::<EngineEvent>(16);

        let mixer = Mixer::open(device)
            .expect("Mixer::open returned None — could not open the real output device");
        mixer.add(Voice::new(
            samples,
            sample_rate,
            total_frames,
            control,
            true,
            99,
            tx,
            mixer.rate,
        ));

        let got_finished = match rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(EngineEvent::Finished(id)) => {
                assert_eq!(id, 99);
                true
            }
            Ok(EngineEvent::StopComplete(_)) => false,
            Err(_) => false,
        };

        drop(mixer);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(
            got_finished,
            "no Finished event within 5s from a REAL device stream playing a 0.3s wav — the \
             isolated run_callback unit tests pass, so this points at real device/callback \
             timing (e.g. the callback never firing enough times, or firing on a cadence that \
             doesn't reach the end) rather than the finish-detection math itself"
        );
    }

    /// Two voices on one stream add up, and a voice that ends leaves the mix on its own.
    #[test]
    fn voices_add_up_and_leave_when_they_end() {
        let pending = Mutex::new(Vec::<Voice>::new());
        let (tx, _rx) = sync_channel::<EngineEvent>(16);
        for id in [1, 2] {
            let mut voice = Voice::new(
                Arc::new(vec![0.25f32; 20]), // 10 stereo frames of 0.25
                48_000,
                10,
                Arc::new(PlaybackControl::new(1.0, 1.0)),
                true,
                id,
                tx.clone(),
                48_000,
            );
            voice.fade_gain = 1.0; // already faded in
            voice.fade_frames = 1.0;
            pending.lock().unwrap().push(voice);
        }
        let (mut voices, mut voice_buf, mut mix) = (Vec::new(), Vec::new(), Vec::new());
        let mut out = vec![0.0f32; 4]; // 2 frames
        mix_voices(&mut out, 2, &pending, &mut voices, &mut voice_buf, &mut mix);
        assert!(
            out.iter().all(|s| (s - 0.5).abs() < 1e-6),
            "two voices sum: {out:?}"
        );
        for _ in 0..10 {
            mix_voices(&mut out, 2, &pending, &mut voices, &mut voice_buf, &mut mix);
        }
        assert!(voices.is_empty(), "ended voices are dropped");
        assert!(out.iter().all(|s| *s == 0.0), "and the stream goes silent");
    }
}
