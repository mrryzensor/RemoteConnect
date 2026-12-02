//! Native OS microphone capture and speaker playback via `cpal` (WASAPI on Windows)
//! for bidirectional P2P voice calls — zero Tauri permission prompts, zero server relay.

use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use tokio::sync::mpsc;
use tracing::{info, warn};

/// Target sample rate for P2P voice calls (16 kHz mono i16 LE = 32 KB/s, crisp speech).
pub const VOICE_SAMPLE_RATE: u32 = 16_000;

/// Binary packet type on the P2P `media` DataChannel for bidirectional voice PCM (legacy fallback).
pub const PACKET_VOICE_PCM: u8 = 0x05;

/// Binary packet type on the P2P `media` DataChannel for Opus-compressed bidirectional voice (~10x smaller).
/// Format: `[0x06, sample_rate_u32_be, channels_u8, opus_packet_bytes...]`
pub const PACKET_VOICE_OPUS: u8 = 0x06;

/// Binary packet type on the P2P `media` DataChannel for Opus-compressed remote system audio.
/// Format: `[0x07, sample_rate_u32_be, channels_u16_be, opus_packet_bytes...]`
pub const PACKET_AUDIO_OPUS: u8 = 0x07;

/// Echo-tail suppression window (ms): suppresses local mic while remote voice is playing
/// on local speakers (+WASAPI output latency + room reverb tail) so speaker bleed never
/// bounces back or causes infinite echo / acoustic feedback screech.
const ECHO_SUPPRESS_TAIL_MS: u64 = 850;

fn is_loopback_or_stereo_mix(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("stereo mix")
        || low.contains("mezcla estéreo")
        || low.contains("mezcla estereo")
        || low.contains("what u hear")
        || low.contains("loopback")
        || low.contains("wave out")
        || low.contains("mixage")
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A 40ms chunk of captured microphone audio (16 kHz mono i16 LE).
pub struct VoiceChunk {
    pub sample_rate: u32,
    pub channels: u8,
    pub pcm_i16_le: Vec<u8>,
}

/// Spawns a dedicated OS thread capturing the default microphone (`default_input_device`),
/// resampling linearly to 16 kHz mono i16 LE in ~40ms chunks until `active` becomes false.
/// When `playback_duck_ms` is provided, suppresses mic transmission while remote voice is
/// actively playing on the local speakers (+280ms reverb tail) to eliminate echo & screech.
pub fn spawn_mic_capture(
    active: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    playback_duck_ms: Option<Arc<AtomicU64>>,
) -> mpsc::UnboundedReceiver<VoiceChunk> {
    let (tx, rx) = mpsc::unbounded_channel();

    std::thread::spawn(move || {
        let host = cpal::default_host();
        // Pick a real physical microphone and explicitly reject "Stereo Mix / Mezcla estéreo"
        // or virtual loopback devices that would feed speaker output back into an infinite loop!
        let default_dev = host.default_input_device();
        let device = match default_dev {
            Some(d) if !is_loopback_or_stereo_mix(&d.name().unwrap_or_default()) => d,
            _ => {
                let fallback = host.input_devices().ok().and_then(|mut devs| {
                    devs.find(|d| !is_loopback_or_stereo_mix(&d.name().unwrap_or_default()))
                });
                match fallback {
                    Some(d) => d,
                    None => {
                        warn!("No physical microphone input device available (only loopback/Stereo Mix found)");
                        return;
                    }
                }
            }
        };

        let Ok(supported) = device.default_input_config() else {
            warn!("Failed to query default microphone input config");
            return;
        };

        let in_rate = supported.sample_rate().0.max(8000);
        let in_ch = (supported.channels() as usize).max(1);
        let sample_format = supported.sample_format();
        let stream_config: StreamConfig = supported.into();

        info!(
            "Starting native mic capture: {} Hz, {} ch, {:?} -> {} Hz mono",
            in_rate, in_ch, sample_format, VOICE_SAMPLE_RATE
        );

        let err_fn = |err| warn!("Mic capture stream error: {}", err);

        // Simple fractional resampler from in_rate -> VOICE_SAMPLE_RATE (16 kHz)
        let ratio = (in_rate as f64) / (VOICE_SAMPLE_RATE as f64);
        let target_samples = ((VOICE_SAMPLE_RATE as usize) * 40) / 1000; // 640 samples = 40ms
        let mut accum: Vec<u8> = Vec::with_capacity(target_samples * 2);
        let mut phase: f64 = 0.0;
        let mut energy_sum: f64 = 0.0;
        let mut energy_count: usize = 0;
        let mut noise_floor_rms: f64 = 0.012;
        let mut hp_prev_x: f32 = 0.0;
        let mut hp_prev_y: f32 = 0.0;

        let push_mono = move |mono_samples: &[f32],
                              accum: &mut Vec<u8>,
                              phase: &mut f64,
                              energy_sum: &mut f64,
                              energy_count: &mut usize,
                              noise_floor_rms: &mut f64,
                              hp_x: &mut f32,
                              hp_y: &mut f32,
                              is_muted: bool,
                              tx_c: &mpsc::UnboundedSender<VoiceChunk>| {
            let speaker_active = playback_duck_ms
                .as_ref()
                .map(|ts| {
                    now_epoch_ms().saturating_sub(ts.load(Ordering::Relaxed))
                        < ECHO_SUPPRESS_TAIL_MS
                })
                .unwrap_or(false);

            // Clear `accum` immediately whenever muted OR speaker is actively playing (+reverb tail),
            // so ZERO echo samples ever leak into the first chunk after playback finishes!
            if is_muted || speaker_active {
                accum.clear();
                *energy_sum = 0.0;
                *energy_count = 0;
                return;
            }
            let len = mono_samples.len();
            if len == 0 {
                return;
            }
            let mut idx = *phase;
            while (idx as usize) < len {
                let i0 = idx as usize;
                let i1 = (i0 + 1).min(len - 1);
                let frac = (idx - (i0 as f64)) as f32;
                let raw_s = mono_samples[i0] + (mono_samples[i1] - mono_samples[i0]) * frac;
                // 1-pole high-pass filter (~130 Hz at 16 kHz) removes DC offset & 50/60 Hz ground hum
                let s = (raw_s - *hp_x + 0.95 * *hp_y).clamp(-1.0, 1.0);
                *hp_x = raw_s;
                *hp_y = s;
                *energy_sum += (s as f64) * (s as f64);
                *energy_count += 1;
                let sample = (s * 32767.0) as i16;
                accum.extend_from_slice(&sample.to_le_bytes());
                idx += ratio;

                if accum.len() >= target_samples * 2 {
                    let payload = std::mem::take(accum);
                    let rms = if *energy_count > 0 {
                        (*energy_sum / (*energy_count as f64)).sqrt()
                    } else {
                        0.0
                    };
                    *energy_sum = 0.0;
                    *energy_count = 0;

                    // Adaptive noise floor: tracks constant mic static/hum without opening the gate
                    if rms < *noise_floor_rms * 1.6 {
                        *noise_floor_rms = (*noise_floor_rms * 0.92 + rms * 0.08).clamp(0.010, 0.08);
                    }
                    let gate_threshold = (*noise_floor_rms * 2.6).max(0.028);
                    if rms > gate_threshold {
                        let _ = tx_c.send(VoiceChunk {
                            sample_rate: VOICE_SAMPLE_RATE,
                            channels: 1,
                            pcm_i16_le: payload,
                        });
                    }
                }
            }
            *phase = idx - (len as f64);
        };

        let muted_c = muted.clone();
        let stream_res = match sample_format {
            SampleFormat::F32 => {
                let tx_c = tx.clone();
                let mut mono_buf: Vec<f32> = Vec::with_capacity(2048);
                device.build_input_stream(
                    &stream_config,
                    move |data: &[f32], _| {
                        let is_muted = muted_c.load(Ordering::Relaxed);
                        mono_buf.clear();
                        let frames = data.len() / in_ch;
                        for f in 0..frames {
                            let mut sum = 0.0f32;
                            for c in 0..in_ch {
                                sum += data[f * in_ch + c];
                            }
                            mono_buf.push(sum / (in_ch as f32));
                        }
                        push_mono(
                            &mono_buf,
                            &mut accum,
                            &mut phase,
                            &mut energy_sum,
                            &mut energy_count,
                            &mut noise_floor_rms,
                            &mut hp_prev_x,
                            &mut hp_prev_y,
                            is_muted,
                            &tx_c,
                        );
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::I16 => {
                let tx_c = tx.clone();
                let mut mono_buf: Vec<f32> = Vec::with_capacity(2048);
                device.build_input_stream(
                    &stream_config,
                    move |data: &[i16], _| {
                        let is_muted = muted_c.load(Ordering::Relaxed);
                        mono_buf.clear();
                        let frames = data.len() / in_ch;
                        for f in 0..frames {
                            let mut sum = 0.0f32;
                            for c in 0..in_ch {
                                sum += (data[f * in_ch + c] as f32) / 32768.0;
                            }
                            mono_buf.push(sum / (in_ch as f32));
                        }
                        push_mono(
                            &mono_buf,
                            &mut accum,
                            &mut phase,
                            &mut energy_sum,
                            &mut energy_count,
                            &mut noise_floor_rms,
                            &mut hp_prev_x,
                            &mut hp_prev_y,
                            is_muted,
                            &tx_c,
                        );
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::U16 => {
                let tx_c = tx.clone();
                let mut mono_buf: Vec<f32> = Vec::with_capacity(2048);
                device.build_input_stream(
                    &stream_config,
                    move |data: &[u16], _| {
                        let is_muted = muted_c.load(Ordering::Relaxed);
                        mono_buf.clear();
                        let frames = data.len() / in_ch;
                        for f in 0..frames {
                            let mut sum = 0.0f32;
                            for c in 0..in_ch {
                                sum += ((data[f * in_ch + c] as f32) - 32768.0) / 32768.0;
                            }
                            mono_buf.push(sum / (in_ch as f32));
                        }
                        push_mono(
                            &mono_buf,
                            &mut accum,
                            &mut phase,
                            &mut energy_sum,
                            &mut energy_count,
                            &mut noise_floor_rms,
                            &mut hp_prev_x,
                            &mut hp_prev_y,
                            is_muted,
                            &tx_c,
                        );
                    },
                    err_fn,
                    None,
                )
            }
            other => {
                warn!("Unsupported mic sample format: {:?}", other);
                return;
            }
        };

        let Ok(stream) = stream_res else {
            warn!("Failed to build native mic capture stream");
            return;
        };

        if let Err(e) = stream.play() {
            warn!("Failed to start mic capture stream: {}", e);
            return;
        }

        while active.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(60));
        }

        drop(stream);
        info!("Native mic capture stopped");
    });

    rx
}

/// Thread-safe handle to play incoming voice PCM packets directly through the OS default speakers.
#[derive(Clone)]
pub struct VoicePlayer {
    queue: Arc<Mutex<VecDeque<f32>>>,
    out_rate: Arc<Mutex<u32>>,
    last_playback_ms: Arc<AtomicU64>,
}

impl VoicePlayer {
    /// Spawns the native `cpal` speaker playback thread until `active` becomes false.
    pub fn spawn(active: Arc<AtomicBool>, last_playback_ms: Arc<AtomicU64>) -> Self {
        let queue: Arc<Mutex<VecDeque<f32>>> = Arc::new(Mutex::new(VecDeque::with_capacity(16_384)));
        let out_rate: Arc<Mutex<u32>> = Arc::new(Mutex::new(48_000));
        let queue_c = queue.clone();
        let out_rate_c = out_rate.clone();
        let last_pb_thread = last_playback_ms.clone();

        std::thread::spawn(move || {
            #[cfg(target_os = "windows")]
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
            }
            let host = cpal::default_host();
            let Some(device) = host.default_output_device() else {
                warn!("No output speaker device available for voice playback");
                return;
            };
            let dev_name = device.name().unwrap_or_else(|_| "unknown".into());
            let Ok(supported) = device.default_output_config() else {
                warn!("Failed to query default speaker output config on '{}'", dev_name);
                return;
            };

            let dev_rate = supported.sample_rate().0.max(8000);
            let dev_ch = (supported.channels() as usize).max(1);
            let sample_format = supported.sample_format();
            let stream_config: StreamConfig = supported.into();
            if let Ok(mut r) = out_rate_c.lock() {
                *r = dev_rate;
            }

            info!(
                "Starting native voice speaker playback on '{}': {} Hz, {} ch, {:?}",
                dev_name, dev_rate, dev_ch, sample_format
            );

            let err_fn = |err| warn!("Voice speaker playback error: {}", err);

            let last_pb_cb = last_pb_thread.clone();
            let stream_res = match sample_format {
                SampleFormat::F32 => {
                    let q = queue_c.clone();
                    let pb = last_pb_cb.clone();
                    device.build_output_stream(
                        &stream_config,
                        move |data: &mut [f32], _| {
                            let mut guard = match q.lock() {
                                Ok(g) => g,
                                Err(_) => {
                                    data.fill(0.0);
                                    return;
                                }
                            };
                            let frames = data.len() / dev_ch;
                            let mut audible = false;
                            for f in 0..frames {
                                let s = guard.pop_front().unwrap_or(0.0);
                                if s.abs() > 0.008 {
                                    audible = true;
                                }
                                for c in 0..dev_ch {
                                    data[f * dev_ch + c] = s;
                                }
                            }
                            if audible {
                                pb.store(now_epoch_ms(), Ordering::Relaxed);
                            }
                        },
                        err_fn,
                        None,
                    )
                }
                SampleFormat::I16 => {
                    let q = queue_c.clone();
                    let pb = last_pb_cb.clone();
                    device.build_output_stream(
                        &stream_config,
                        move |data: &mut [i16], _| {
                            let mut guard = match q.lock() {
                                Ok(g) => g,
                                Err(_) => {
                                    data.fill(0);
                                    return;
                                }
                            };
                            let frames = data.len() / dev_ch;
                            let mut audible = false;
                            for f in 0..frames {
                                let raw = guard.pop_front().unwrap_or(0.0);
                                if raw.abs() > 0.008 {
                                    audible = true;
                                }
                                let s = (raw.clamp(-1.0, 1.0) * 32767.0) as i16;
                                for c in 0..dev_ch {
                                    data[f * dev_ch + c] = s;
                                }
                            }
                            if audible {
                                pb.store(now_epoch_ms(), Ordering::Relaxed);
                            }
                        },
                        err_fn,
                        None,
                    )
                }
                SampleFormat::U16 => {
                    let q = queue_c.clone();
                    let pb = last_pb_cb.clone();
                    device.build_output_stream(
                        &stream_config,
                        move |data: &mut [u16], _| {
                            let mut guard = match q.lock() {
                                Ok(g) => g,
                                Err(_) => {
                                    data.fill(32768);
                                    return;
                                }
                            };
                            let frames = data.len() / dev_ch;
                            let mut audible = false;
                            for f in 0..frames {
                                let raw = guard.pop_front().unwrap_or(0.0);
                                if raw.abs() > 0.008 {
                                    audible = true;
                                }
                                let s = ((raw.clamp(-1.0, 1.0) * 32767.0) + 32768.0) as u16;
                                for c in 0..dev_ch {
                                    data[f * dev_ch + c] = s;
                                }
                            }
                            if audible {
                                pb.store(now_epoch_ms(), Ordering::Relaxed);
                            }
                        },
                        err_fn,
                        None,
                    )
                }
                other => {
                    warn!("Unsupported speaker sample format: {:?}", other);
                    return;
                }
            };

            let Ok(stream) = stream_res else {
                warn!("Failed to build native voice speaker stream");
                return;
            };
            if let Err(e) = stream.play() {
                warn!("Failed to start voice speaker stream: {}", e);
                return;
            }

            while active.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(60));
            }
            drop(stream);
            info!("Native voice speaker playback stopped");
        });

        Self {
            queue,
            out_rate,
            last_playback_ms,
        }
    }

    /// Immediately flush any buffered PCM audio (e.g. mute system loopback when a voice call starts).
    pub fn clear(&self) {
        if let Ok(mut q) = self.queue.lock() {
            q.clear();
        }
    }

    /// Push incoming mono/stereo i16 LE PCM from P2P into the playback ring buffer,
    /// linearly resampling from `src_rate` to the output device's native sample rate.
    pub fn push_pcm(&self, src_rate: u32, channels: u8, pcm_i16_le: &[u8]) {
        if src_rate == 0 || pcm_i16_le.len() < 2 {
            return;
        }
        let ch = (channels as usize).max(1);
        let sample_count = pcm_i16_le.len() / 2;
        let frames = sample_count / ch;
        if frames == 0 {
            return;
        }

        let mut mono = Vec::with_capacity(frames);
        let mut peak: i32 = 0;
        for f in 0..frames {
            let mut sum = 0.0f32;
            for c in 0..ch {
                let off = (f * ch + c) * 2;
                let s = i16::from_le_bytes([pcm_i16_le[off], pcm_i16_le[off + 1]]);
                let a = (s as i32).abs();
                if a > peak {
                    peak = a;
                }
                sum += (s as f32) / 32768.0;
            }
            mono.push(sum / (ch as f32));
        }

        if peak > 90 {
            self.last_playback_ms
                .store(now_epoch_ms(), Ordering::Relaxed);
        }

        let dst_rate = self.out_rate.lock().map(|r| *r).unwrap_or(48_000);
        let out_frames = ((frames as f64) * (dst_rate as f64) / (src_rate as f64)).round() as usize;
        if out_frames == 0 {
            return;
        }

        if let Ok(mut q) = self.queue.lock() {
            // Cap buffer to ~220ms to guarantee low latency and prevent drift
            let max_buffered = ((dst_rate as usize) * 220) / 1000;
            if q.len() > max_buffered {
                let drop_n = q.len() - max_buffered / 2;
                q.drain(..drop_n);
            }
            let step = (frames as f64) / (out_frames as f64);
            for i in 0..out_frames {
                let pos = (i as f64) * step;
                let i0 = (pos as usize).min(frames - 1);
                let i1 = (i0 + 1).min(frames - 1);
                let frac = (pos - (i0 as f64)) as f32;
                let s = mono[i0] + (mono[i1] - mono[i0]) * frac;
                q.push_back(s);
            }
        }
    }
}

/// Build a binary `PACKET_VOICE_PCM` frame: `[0x05, sample_rate_u32_be, channels_u8, pcm_i16_le...]`.
pub fn encode_voice_packet(sample_rate: u32, channels: u8, pcm_i16_le: &[u8]) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(6 + pcm_i16_le.len());
    pkt.push(PACKET_VOICE_PCM);
    pkt.extend_from_slice(&sample_rate.to_be_bytes());
    pkt.push(channels);
    pkt.extend_from_slice(pcm_i16_le);
    pkt
}

/// Pure-Rust Opus encoder for 16 kHz mono 40ms voice chunks (~24 kbps, ~10x smaller than raw PCM).
pub struct OpusVoiceEncoder {
    enc: opus_pure::OpusEncoder,
    pcm_buf: Vec<i16>,
    out_buf: Vec<u8>,
}

impl OpusVoiceEncoder {
    pub fn new() -> Option<Self> {
        let mut enc = opus_pure::OpusEncoder::new(
            VOICE_SAMPLE_RATE as i32,
            1,
            opus_pure::Application::Voip,
        )
        .ok()?;
        enc.bitrate_bps = 24_000;
        Some(Self {
            enc,
            pcm_buf: Vec::with_capacity(640),
            out_buf: vec![0u8; 512],
        })
    }

    /// Encode a 40ms (640-sample) 16 kHz mono i16 LE chunk into a `PACKET_VOICE_OPUS` frame.
    /// Falls back to `None` if frame size doesn't match or encoding fails.
    pub fn encode_packet(&mut self, pcm_i16_le: &[u8]) -> Option<Vec<u8>> {
        let samples = pcm_i16_le.len() / 2;
        // Valid Opus frame sizes at 16 kHz: 160 (10ms), 320 (20ms), 640 (40ms), 960 (60ms)
        if !matches!(samples, 160 | 320 | 640 | 960) {
            return None;
        }
        self.pcm_buf.clear();
        for chunk in pcm_i16_le.chunks_exact(2) {
            self.pcm_buf.push(i16::from_le_bytes([chunk[0], chunk[1]]));
        }
        let n = self
            .enc
            .encode_s16(&self.pcm_buf, samples, &mut self.out_buf)
            .ok()?;
        let mut pkt = Vec::with_capacity(6 + n);
        pkt.push(PACKET_VOICE_OPUS);
        pkt.extend_from_slice(&VOICE_SAMPLE_RATE.to_be_bytes());
        pkt.push(1u8);
        pkt.extend_from_slice(&self.out_buf[..n]);
        Some(pkt)
    }
}

/// Pure-Rust Opus decoder for incoming `PACKET_VOICE_OPUS` frames (16 kHz mono).
pub struct OpusVoiceDecoder {
    dec: opus_pure::OpusDecoder,
    sample_rate: u32,
    channels: u8,
    pcm_out: Vec<i16>,
}

impl OpusVoiceDecoder {
    pub fn new(sample_rate: u32, channels: u8) -> Option<Self> {
        let sr = match sample_rate {
            8000 | 12000 | 16000 | 24000 | 48000 => sample_rate,
            _ => VOICE_SAMPLE_RATE,
        };
        let ch = channels.clamp(1, 2);
        let dec = opus_pure::OpusDecoder::new(sr as i32, ch as usize).ok()?;
        let max_samples_per_ch = (sr as usize * 60) / 1000;
        Some(Self {
            dec,
            sample_rate: sr,
            channels: ch,
            pcm_out: vec![0i16; max_samples_per_ch * ch as usize],
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u8 {
        self.channels
    }

    /// Decode an Opus packet into little-endian i16 PCM bytes.
    pub fn decode_to_pcm16_le(&mut self, opus_bytes: &[u8]) -> Option<Vec<u8>> {
        let max_per_ch = self.pcm_out.len() / (self.channels as usize);
        let decoded_per_ch = match self.dec.decode_s16(opus_bytes, max_per_ch, &mut self.pcm_out) {
            Ok(n) => n,
            Err(e) => {
                warn!("Opus decode error (len={}): {:?}", opus_bytes.len(), e);
                return None;
            }
        };
        let total = decoded_per_ch * (self.channels as usize);
        let mut out = Vec::with_capacity(total * 2);
        for &s in &self.pcm_out[..total] {
            out.extend_from_slice(&s.to_le_bytes());
        }
        Some(out)
    }
}

/// Pure-Rust Opus encoder for 48 kHz stereo system audio (`PACKET_AUDIO_OPUS`, 64 kbps).
pub struct OpusSystemAudioEncoder {
    enc: opus_pure::OpusEncoder,
    sample_rate: u32,
    channels: usize,
    frame_samples_per_ch: usize,
    pending: Vec<i16>,
    out_buf: Vec<u8>,
}

impl OpusSystemAudioEncoder {
    pub fn new(sample_rate: u32, channels: u16) -> Option<Self> {
        let sr = match sample_rate {
            48000 | 24000 | 16000 => sample_rate,
            _ => return None,
        };
        let ch = channels as usize;
        if ch != 1 && ch != 2 {
            return None;
        }
        let mut enc =
            opus_pure::OpusEncoder::new(sr as i32, ch, opus_pure::Application::Audio).ok()?;
        enc.bitrate_bps = if ch == 2 { 64_000 } else { 36_000 };
        let frame_samples_per_ch = (sr as usize * 20) / 1000; // 20ms frames (960 @ 48kHz)
        Some(Self {
            enc,
            sample_rate: sr,
            channels: ch,
            frame_samples_per_ch,
            pending: Vec::with_capacity(frame_samples_per_ch * ch * 2),
            out_buf: vec![0u8; 1024],
        })
    }

    /// Push interleaved i16 LE PCM and return 0 or more encoded `PACKET_AUDIO_OPUS` packets.
    pub fn push_and_encode(&mut self, pcm_i16_le: &[u8]) -> Vec<Vec<u8>> {
        for chunk in pcm_i16_le.chunks_exact(2) {
            self.pending
                .push(i16::from_le_bytes([chunk[0], chunk[1]]));
        }
        let frame_total = self.frame_samples_per_ch * self.channels;
        let mut packets = Vec::new();
        while self.pending.len() >= frame_total {
            let frame: Vec<i16> = self.pending.drain(..frame_total).collect();
            if let Ok(n) =
                self.enc
                    .encode_s16(&frame, self.frame_samples_per_ch, &mut self.out_buf)
            {
                let mut pkt = Vec::with_capacity(7 + n);
                pkt.push(PACKET_AUDIO_OPUS);
                pkt.extend_from_slice(&self.sample_rate.to_be_bytes());
                pkt.extend_from_slice(&(self.channels as u16).to_be_bytes());
                pkt.extend_from_slice(&self.out_buf[..n]);
                packets.push(pkt);
            }
        }
        packets
    }
}
