//! Decode one installed theme cue off the UI thread. Only the resulting bounded
//! PCM wave reaches a platform player. No filename or URL is accepted here.
use std::{
    io::Cursor,
    sync::Arc,
    time::{Duration, Instant},
};
use symphonia::core::{
    codecs::audio::AudioDecoderOptions,
    common::Limit,
    formats::{FormatOptions, TrackType, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
};

const ASSET_LIMIT: usize = 2 * 1024 * 1024;
const SECONDS: usize = 15;
const PACKET_FRAMES: usize = 65_536;
const HEADER: usize = 44;
const DECODE_BUDGET: Duration = Duration::from_secs(2);

pub(super) struct Decoded {
    pub(super) wave: Vec<u8>,
    pub(super) duration: Duration,
}

fn supported(bytes: &[u8]) -> bool {
    if !(12..=ASSET_LIMIT).contains(&bytes.len()) {
        return false;
    }
    match &bytes[..4] {
        b"RIFF" => {
            let size = u32::from_le_bytes(bytes[4..8].try_into().expect("header present"));
            &bytes[8..12] == b"WAVE" && size as usize <= bytes.len() - 8
        }
        b"fLaC" | b"OggS" => true,
        _ => {
            bytes.starts_with(b"ID3")
                || (bytes[0] == 0xff && bytes[1] & 0xe6 == 0xe2)
                || &bytes[4..8] == b"ftyp"
        }
    }
}

fn valid_rate(rate: u32) -> bool {
    (8_000..=96_000).contains(&rate)
}

fn finish(mut wave: Vec<u8>, rate: u32, channels: usize) -> Option<Decoded> {
    let data_bytes = u32::try_from(wave.len().checked_sub(HEADER)?).ok()?;
    if data_bytes == 0 {
        return None;
    }
    let channels = channels as u16;
    let stride = channels * 2;
    let bytes_per_sec = u32::from(stride) * rate;
    let mut header = [0_u8; HEADER];
    header[..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&(data_bytes + 36).to_le_bytes());
    header[8..16].copy_from_slice(b"WAVEfmt ");
    header[16..20].copy_from_slice(&16_u32.to_le_bytes());
    header[20..22].copy_from_slice(&1_u16.to_le_bytes());
    header[22..24].copy_from_slice(&channels.to_le_bytes());
    header[24..28].copy_from_slice(&rate.to_le_bytes());
    header[28..32].copy_from_slice(&bytes_per_sec.to_le_bytes());
    header[32..34].copy_from_slice(&stride.to_le_bytes());
    header[34..36].copy_from_slice(&16_u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    wave[..HEADER].copy_from_slice(&header);
    Some(Decoded {
        wave,
        duration: Duration::from_secs_f64(f64::from(data_bytes) / f64::from(bytes_per_sec)),
    })
}

pub(super) fn decode(bytes: Arc<[u8]>, cancelled: impl Fn() -> bool) -> Option<Decoded> {
    if !supported(&bytes) || cancelled() {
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
    let mut output = vec![0; HEADER];
    let mut spec = None;
    let mut samples: Vec<i16> = Vec::new();
    // Even malformed packets with zero frames must make bounded progress.
    for _ in 0..16_384 {
        if cancelled() || started.elapsed() > DECODE_BUDGET {
            return None;
        }
        let Some(packet) = source.next_packet().ok()? else {
            let (rate, channels) = spec?;
            return finish(output, rate, channels);
        };
        if packet.track_id != id {
            continue;
        }
        let audio = decoder.decode(&packet).ok()?;
        let rate = audio.spec().rate();
        let channels = audio.spec().channels().count();
        if !valid_rate(rate)
            || !(1..=2).contains(&channels)
            || audio.frames() > PACKET_FRAMES
            || spec.is_some_and(|previous| previous != (rate, channels))
        {
            return None;
        }
        spec = Some((rate, channels));
        if audio.frames() == 0 {
            continue;
        }
        samples.resize(audio.samples_interleaved(), 0);
        audio.copy_to_slice_interleaved(&mut samples);
        let remaining = rate as usize * SECONDS * channels - (output.len() - HEADER) / 2;
        let count = remaining.min(samples.len());
        output.extend(samples[..count].iter().flat_map(|n| n.to_le_bytes()));
        if count == remaining {
            return finish(output, rate, channels);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wave(rate: u32, channels: usize, frames: usize) -> Vec<u8> {
        finish(vec![0x03; HEADER + channels * 2 * frames], rate, channels)
            .unwrap()
            .wave
    }

    #[test]
    fn decodes_pcm_and_clips_a_long_theme_cue_at_fifteen_seconds() {
        let stereo = wave(44_100, 2, 4420);
        let decoded = decode(stereo.clone().into(), || false).unwrap();
        assert_eq!(decoded.wave, stereo);
        assert!(decoded.duration.as_millis() >= 100);
        let long = wave(8_000, 1, 8_000 * 17);
        let decoded = decode(long.into(), || false).unwrap();
        assert_eq!(decoded.duration, Duration::from_secs(15));
        assert_eq!(decoded.wave.len(), HEADER + 2 * 8_000 * 15);
    }

    #[test]
    fn ignores_invalid_oversized_or_cancelled_assets() {
        let mut truncated = wave(44_100, 1, 20);
        truncated.pop();
        for bytes in [
            vec![],
            b"<html>not-a-sound</html>".to_vec(),
            b"OggSnot-a-real-ogg".to_vec(),
            b"fLaCbad-metadata".to_vec(),
            b"ID3not-an-mp3".to_vec(),
            truncated,
            wave(192_000, 2, 4),
            wave(44_100, 1, ASSET_LIMIT / 2),
        ] {
            assert!(decode(bytes.into(), || false).is_none());
        }
        let valid = wave(44_100, 1, 4096);
        assert!(decode(valid.into(), || true).is_none());
    }
}
