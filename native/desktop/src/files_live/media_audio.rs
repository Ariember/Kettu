//! Bounded, off-UI-thread audio preview decoding (waveform + PCM WAV) and native playback
//! for audio files opened in the GPUI Files pane.
use std::{
    io::Cursor,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use symphonia::core::{
    codecs::audio::AudioDecoderOptions,
    common::Limit,
    formats::{FormatOptions, TrackType, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
};

pub(crate) const MAX_AUDIO_PREVIEW_BYTES: usize = 10 * 1024 * 1024;
const MAX_PLAYBACK_SECONDS: usize = 120;
const WAVEFORM_BARS: usize = 48;
const PACKET_FRAMES: usize = 65_536;
const WAV_HEADER: usize = 44;
const DECODE_BUDGET: Duration = Duration::from_secs(4);
const MAX_PACKETS: usize = 65_536;

static AUDIO_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) struct DecodedAudioPreview {
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub peaks: Vec<f32>,
    pub wav: Arc<[u8]>,
    pub clipped: bool,
}

fn supported_audio_header(bytes: &[u8]) -> bool {
    if !(12..=MAX_AUDIO_PREVIEW_BYTES).contains(&bytes.len()) {
        return false;
    }
    match &bytes[..4] {
        b"RIFF" => &bytes[8..12] == b"WAVE",
        b"fLaC" | b"OggS" => true,
        _ => {
            bytes.starts_with(b"ID3")
                || (bytes[0] == 0xff && bytes[1] & 0xe0 == 0xe0)
                || &bytes[4..8] == b"ftyp"
        }
    }
}

fn valid_rate(rate: u32) -> bool {
    (8_000..=192_000).contains(&rate)
}

fn build_waveform_peaks(pcm_bytes: &[u8], channels: usize) -> Vec<f32> {
    let total_samples = pcm_bytes.len() / 2;
    let total_frames = total_samples.checked_div(channels).unwrap_or(0);
    if total_frames == 0 {
        return vec![0.12; WAVEFORM_BARS];
    }
    let mut peaks = vec![0.0_f32; WAVEFORM_BARS];
    let stride = channels.max(1) * 2;
    for (bin, slot) in peaks.iter_mut().enumerate() {
        let start_frame = bin * total_frames / WAVEFORM_BARS;
        let end_frame = ((bin + 1) * total_frames / WAVEFORM_BARS).max(start_frame + 1);
        let step = ((end_frame - start_frame) / 256).max(1);
        let mut max_amp = 0.0_f32;
        let mut frame = start_frame;
        while frame < end_frame && frame < total_frames {
            let offset = frame * stride;
            if offset + 2 <= pcm_bytes.len() {
                let sample = i16::from_le_bytes([pcm_bytes[offset], pcm_bytes[offset + 1]]);
                let amp = (f32::from(sample).abs() / 32768.0).clamp(0.0, 1.0);
                if amp > max_amp {
                    max_amp = amp;
                }
            }
            frame += step;
        }
        *slot = max_amp;
    }
    let global_max = peaks.iter().copied().fold(0.0_f32, f32::max);
    if global_max > 0.001 {
        for p in &mut peaks {
            *p = (*p / global_max).clamp(0.08, 1.0);
        }
    } else {
        peaks.fill(0.12);
    }
    peaks
}

fn finalize_wav(
    mut wave: Vec<u8>,
    rate: u32,
    channels: usize,
    clipped: bool,
) -> Option<DecodedAudioPreview> {
    let data_bytes = u32::try_from(wave.len().checked_sub(WAV_HEADER)?).ok()?;
    if data_bytes == 0 {
        return None;
    }
    let channels_u16 = channels as u16;
    let stride = channels_u16 * 2;
    let bytes_per_sec = u32::from(stride) * rate;
    if bytes_per_sec == 0 {
        return None;
    }
    let mut header = [0_u8; WAV_HEADER];
    header[..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&(data_bytes + 36).to_le_bytes());
    header[8..16].copy_from_slice(b"WAVEfmt ");
    header[16..20].copy_from_slice(&16_u32.to_le_bytes());
    header[20..22].copy_from_slice(&1_u16.to_le_bytes());
    header[22..24].copy_from_slice(&channels_u16.to_le_bytes());
    header[24..28].copy_from_slice(&rate.to_le_bytes());
    header[28..32].copy_from_slice(&bytes_per_sec.to_le_bytes());
    header[32..34].copy_from_slice(&stride.to_le_bytes());
    header[34..36].copy_from_slice(&16_u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    wave[..WAV_HEADER].copy_from_slice(&header);
    let peaks = build_waveform_peaks(&wave[WAV_HEADER..], channels);
    let duration_ms = ((f64::from(data_bytes) / f64::from(bytes_per_sec)) * 1000.0).round() as u64;
    Some(DecodedAudioPreview {
        duration_ms,
        sample_rate: rate,
        channels: channels_u16,
        peaks,
        wav: Arc::from(wave),
        clipped,
    })
}

/// Decodes an audio buffer into normalized waveform peaks and a bounded PCM WAV buffer.
/// Must always be called off the UI thread.
pub(crate) fn decode_audio_preview(bytes: Vec<u8>) -> Option<DecodedAudioPreview> {
    if !supported_audio_header(&bytes) {
        return None;
    }
    let started = Instant::now();
    let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let meta = MetadataOptions::default()
        .limit_tag_bytes(Limit::Maximum(4096))
        .limit_visual_bytes(Limit::Maximum(0));
    let mut source = symphonia::default::get_probe()
        .probe(&Hint::new(), stream, FormatOptions::default(), meta)
        .ok()?;
    let track = source.default_track(TrackType::Audio)?;
    let id = track.id;
    let params = track.codec_params.as_ref()?.audio()?;
    if params.sample_rate.is_some_and(|rate| !valid_rate(rate))
        || params
            .channels
            .as_ref()
            .is_some_and(|ch| !(1..=2).contains(&ch.count()))
        || params
            .max_frames_per_packet
            .is_some_and(|n| n > PACKET_FRAMES as u64)
    {
        return None;
    }
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .ok()?;
    let mut output = vec![0_u8; WAV_HEADER];
    let mut spec: Option<(u32, usize)> = None;
    let mut samples: Vec<i16> = Vec::new();
    for _ in 0..MAX_PACKETS {
        if started.elapsed() > DECODE_BUDGET {
            if let Some((rate, channels)) = spec {
                return finalize_wav(output, rate, channels, true);
            }
            return None;
        }
        let packet = match source.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => {
                let (rate, channels) = spec?;
                return finalize_wav(output, rate, channels, false);
            }
            Err(_) => {
                if let Some((rate, channels)) = spec
                    && output.len() > WAV_HEADER
                {
                    return finalize_wav(output, rate, channels, true);
                }
                return None;
            }
        };
        if packet.track_id != id {
            continue;
        }
        let Ok(audio) = decoder.decode(&packet) else {
            continue;
        };
        let rate = audio.spec().rate();
        let channels = audio.spec().channels().count();
        if !valid_rate(rate)
            || !(1..=2).contains(&channels)
            || audio.frames() > PACKET_FRAMES
            || spec.is_some_and(|prev| prev != (rate, channels))
        {
            return None;
        }
        spec = Some((rate, channels));
        if audio.frames() == 0 {
            continue;
        }
        samples.resize(audio.samples_interleaved(), 0);
        audio.copy_to_slice_interleaved(&mut samples);
        let max_samples = rate as usize * MAX_PLAYBACK_SECONDS * channels;
        let written_samples = (output.len() - WAV_HEADER) / 2;
        let remaining = max_samples.saturating_sub(written_samples);
        let count = remaining.min(samples.len());
        output.extend(samples[..count].iter().flat_map(|n| n.to_le_bytes()));
        if count == remaining {
            return finalize_wav(output, rate, channels, true);
        }
    }
    let (rate, channels) = spec?;
    finalize_wav(output, rate, channels, true)
}

#[cfg(windows)]
fn play_wav_platform(wav: Option<Arc<[u8]>>, seq: u64) -> bool {
    use std::{ptr, sync::Mutex};
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    static ACTIVE_WAV: Mutex<Option<Arc<[u8]>>> = Mutex::new(None);
    let Ok(mut guard) = ACTIVE_WAV.lock() else {
        return false;
    };
    if AUDIO_SEQ.load(Ordering::Acquire) != seq {
        return true;
    }
    let ok = unsafe {
        if let Some(buf) = &wav {
            PlaySoundW(
                buf.as_ptr().cast(),
                ptr::null_mut(),
                SND_ASYNC | SND_MEMORY | SND_NODEFAULT,
            ) != 0
        } else {
            PlaySoundW(ptr::null(), ptr::null_mut(), 0) != 0
        }
    };
    if ok {
        *guard = wav;
    }
    ok
}

#[cfg(not(windows))]
fn play_wav_platform(wav: Option<Arc<[u8]>>, seq: u64) -> bool {
    use std::{
        io::Write as _,
        process::{Command, Stdio},
    };
    let Some(bytes) = wav else {
        return true;
    };
    let Ok(mut file) = tempfile::Builder::new().suffix(".wav").tempfile() else {
        return false;
    };
    if file.write_all(&bytes).is_err() {
        return false;
    }
    #[cfg(target_os = "macos")]
    let players = ["/usr/bin/afplay"];
    #[cfg(not(target_os = "macos"))]
    let players = ["/usr/bin/pw-play", "/usr/bin/paplay", "/usr/bin/aplay"];
    for player in players {
        if AUDIO_SEQ.load(Ordering::Acquire) != seq {
            return true;
        }
        let Ok(mut child) = Command::new(player)
            .arg(file.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return true,
                Ok(Some(_)) => break,
                Ok(None)
                    if AUDIO_SEQ.load(Ordering::Acquire) == seq
                        && started.elapsed()
                            < Duration::from_secs(MAX_PLAYBACK_SECONDS as u64 + 2) =>
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return AUDIO_SEQ.load(Ordering::Acquire) != seq;
                }
            }
        }
    }
    false
}

/// Starts asynchronous playback of a decoded preview WAV on a background OS thread and
/// returns its unique sequence token.
pub(crate) fn start_audio_preview_playback(wav: Arc<[u8]>) -> u64 {
    let seq = AUDIO_SEQ.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    std::thread::spawn(move || {
        let _ = play_wav_platform(Some(wav), seq);
    });
    seq
}

/// Immediately cancels any active audio preview playback.
pub(crate) fn stop_audio_preview_playback() {
    let seq = AUDIO_SEQ.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    #[cfg(windows)]
    {
        let _ = play_wav_platform(None, seq);
    }
    #[cfg(not(windows))]
    {
        let _ = seq;
    }
}

pub(crate) fn is_audio_preview_sequence_active(seq: u64) -> bool {
    AUDIO_SEQ.load(Ordering::Acquire) == seq
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_wav(rate: u32, channels: usize, frames: usize, amp: i16) -> Vec<u8> {
        let mut raw = vec![0_u8; WAV_HEADER + frames * channels * 2];
        for f in 0..frames {
            let sample = if f % 2 == 0 { amp } else { -amp };
            for c in 0..channels {
                let idx = WAV_HEADER + (f * channels + c) * 2;
                raw[idx..idx + 2].copy_from_slice(&sample.to_le_bytes());
            }
        }
        finalize_wav(raw, rate, channels, false)
            .expect("valid wav")
            .wav
            .to_vec()
    }

    #[test]
    fn decodes_valid_wav_and_generates_normalized_waveform() {
        let bytes = synthetic_wav(16_000, 1, 8_000, 12_000);
        let decoded = decode_audio_preview(bytes).expect("decoded");
        assert_eq!(decoded.sample_rate, 16_000);
        assert_eq!(decoded.channels, 1);
        assert!((480..=520).contains(&decoded.duration_ms));
        assert!(!decoded.clipped);
        assert_eq!(decoded.peaks.len(), WAVEFORM_BARS);
        assert!(decoded.peaks.iter().all(|&p| (0.08..=1.0).contains(&p)));
    }

    #[test]
    fn rejects_invalid_or_empty_audio_payloads() {
        assert!(decode_audio_preview(Vec::new()).is_none());
        assert!(decode_audio_preview(b"<html>not audio</html>".to_vec()).is_none());
        assert!(decode_audio_preview(b"ID3broken-mp3-data".to_vec()).is_none());
    }
}
