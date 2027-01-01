//! Self-contained ISO BMFF (`.mp4`) muxer for ISO/IEC 14496-15 length-prefixed
//! H.264 (`avc1`/`avcC`) and HEVC (`hvc1`/`hvcC`) access units captured from live streams.

use super::protocol::MAX_DEVICE_IMAGE_DIMENSION;
use super::*;

pub(super) const MAX_RECORDING_BYTES: usize = 256 * 1024 * 1024;
pub(super) const MAX_RECORDING_SAMPLES: usize = 36_000;
const MP4_TIMESCALE: u32 = 90_000;
const DEFAULT_FRAME_TICKS: u32 = 3_000; // 30 fps at 90 kHz

#[derive(Clone, Debug)]
pub(super) struct RecordedVideoSample {
    pub(super) data: Vec<u8>,
    pub(super) key: bool,
    pub(super) at_ms: i64,
}

pub(super) fn infer_avc_codec(config: &[u8]) -> String {
    let profile = config.get(1).copied().unwrap_or(0x42);
    let compat = config.get(2).copied().unwrap_or(0xe0);
    let level = config.get(3).copied().unwrap_or(0x1e);
    format!("avc1.{profile:02x}{compat:02x}{level:02x}")
}

fn mp4_box(box_type: &[u8; 4], parts: &[&[u8]]) -> ResultOf<Vec<u8>> {
    let payload_len: usize = parts.iter().map(|p| p.len()).sum();
    let total = 8usize.checked_add(payload_len).ok_or("request_failed")?;
    let total_u32 = u32::try_from(total).map_err(|_| "request_failed")?;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&total_u32.to_be_bytes());
    out.extend_from_slice(box_type);
    for part in parts {
        out.extend_from_slice(part);
    }
    Ok(out)
}

fn mp4_full_box(box_type: &[u8; 4], version: u8, flags: u32, parts: &[&[u8]]) -> ResultOf<Vec<u8>> {
    let header = [
        version,
        ((flags >> 16) & 0xff) as u8,
        ((flags >> 8) & 0xff) as u8,
        (flags & 0xff) as u8,
    ];
    let mut all = Vec::with_capacity(parts.len() + 1);
    all.push(header.as_slice());
    all.extend_from_slice(parts);
    mp4_box(box_type, &all)
}

fn write_u16_be(buf: &mut [u8], offset: usize, val: u16) {
    buf[offset..offset + 2].copy_from_slice(&val.to_be_bytes());
}

fn write_u32_be(buf: &mut [u8], offset: usize, val: u32) {
    buf[offset..offset + 4].copy_from_slice(&val.to_be_bytes());
}

/// Muxes length-prefixed H.264 (`avcC`) or HEVC (`hvcC`) access units into a
/// standard, self-contained ISO BMFF `.mp4` byte buffer.
pub(super) fn mux_iso_bmff_mp4(
    codec: &str,
    description: &[u8],
    width: u32,
    height: u32,
    samples: &[RecordedVideoSample],
) -> ResultOf<Vec<u8>> {
    if samples.is_empty() || description.is_empty() {
        return Err("request_failed");
    }
    let width = width.clamp(1, MAX_DEVICE_IMAGE_DIMENSION);
    let height = height.clamp(1, MAX_DEVICE_IMAGE_DIMENSION);
    let is_hevc = codec.starts_with("hvc1") || codec.starts_with("hev1");
    let sample_entry_type: &[u8; 4] = if is_hevc { b"hvc1" } else { b"avc1" };
    let config_box_type: &[u8; 4] = if is_hevc { b"hvcC" } else { b"avcC" };

    // Compute per-sample durations at 90 kHz timescale.
    let mut deltas = Vec::with_capacity(samples.len());
    let mut total_duration: u64 = 0;
    for i in 0..samples.len() {
        let ticks = if i + 1 < samples.len() {
            let dt_ms = samples[i + 1]
                .at_ms
                .saturating_sub(samples[i].at_ms)
                .clamp(1, 10_000) as u64;
            let raw = (dt_ms * u64::from(MP4_TIMESCALE) + 500) / 1_000;
            raw.max(90).min(u64::from(u32::MAX)) as u32
        } else {
            deltas.last().copied().unwrap_or(DEFAULT_FRAME_TICKS)
        };
        deltas.push(ticks);
        total_duration = total_duration.saturating_add(u64::from(ticks));
    }
    let duration_u32 = total_duration.min(u64::from(u32::MAX)) as u32;

    // `ftyp`
    let mut ftyp_body = [0u8; 20];
    ftyp_body[0..4].copy_from_slice(b"isom");
    write_u32_be(&mut ftyp_body, 4, 0x200);
    ftyp_body[8..12].copy_from_slice(b"isom");
    ftyp_body[12..16].copy_from_slice(b"iso2");
    ftyp_body[16..20].copy_from_slice(sample_entry_type);
    let ftyp = mp4_box(b"ftyp", &[&ftyp_body])?;

    // `mdat` payload starts at `ftyp.len() + 8`.
    let mdat_payload_len: usize = samples.iter().map(|s| s.data.len()).sum();
    let mut mdat_payload = Vec::with_capacity(mdat_payload_len);
    for sample in samples {
        mdat_payload.extend_from_slice(&sample.data);
    }
    let mdat = mp4_box(b"mdat", &[&mdat_payload])?;
    let chunk_offset = u32::try_from(ftyp.len() + 8).map_err(|_| "request_failed")?;

    // `mvhd` v0
    let mut mvhd_body = [0u8; 96];
    write_u32_be(&mut mvhd_body, 8, MP4_TIMESCALE);
    write_u32_be(&mut mvhd_body, 12, duration_u32);
    write_u32_be(&mut mvhd_body, 16, 0x0001_0000); // rate 1.0
    write_u16_be(&mut mvhd_body, 20, 0x0100); // volume 1.0
    write_u32_be(&mut mvhd_body, 32, 0x0001_0000); // matrix[0]
    write_u32_be(&mut mvhd_body, 48, 0x0001_0000); // matrix[4]
    write_u32_be(&mut mvhd_body, 64, 0x4000_0000); // matrix[8]
    write_u32_be(&mut mvhd_body, 92, 2); // next_track_id
    let mvhd = mp4_full_box(b"mvhd", 0, 0, &[&mvhd_body])?;

    // `tkhd` v0 (flags = 3: enabled + in_movie)
    let mut tkhd_body = [0u8; 80];
    write_u32_be(&mut tkhd_body, 8, 1); // track_id
    write_u32_be(&mut tkhd_body, 16, duration_u32);
    write_u32_be(&mut tkhd_body, 36, 0x0001_0000);
    write_u32_be(&mut tkhd_body, 52, 0x0001_0000);
    write_u32_be(&mut tkhd_body, 68, 0x4000_0000);
    write_u32_be(&mut tkhd_body, 72, (width & 0xffff) << 16);
    write_u32_be(&mut tkhd_body, 76, (height & 0xffff) << 16);
    let tkhd = mp4_full_box(b"tkhd", 0, 3, &[&tkhd_body])?;

    // `mdhd` v0
    let mut mdhd_body = [0u8; 20];
    write_u32_be(&mut mdhd_body, 8, MP4_TIMESCALE);
    write_u32_be(&mut mdhd_body, 12, duration_u32);
    write_u16_be(&mut mdhd_body, 16, 0x55c4); // 'und'
    let mdhd = mp4_full_box(b"mdhd", 0, 0, &[&mdhd_body])?;

    // `hdlr`
    let hdlr_name = b"VideoHandler\0";
    let mut hdlr_body = vec![0u8; 20 + hdlr_name.len()];
    hdlr_body[4..8].copy_from_slice(b"vide");
    hdlr_body[20..].copy_from_slice(hdlr_name);
    let hdlr = mp4_full_box(b"hdlr", 0, 0, &[&hdlr_body])?;

    // `vmhd`, `dinf` -> `dref` -> `url `
    let vmhd = mp4_full_box(b"vmhd", 0, 1, &[&[0u8; 8]])?;
    let url_box = mp4_full_box(b"url ", 0, 1, &[])?;
    let dref_count = 1u32.to_be_bytes();
    let dref = mp4_full_box(b"dref", 0, 0, &[&dref_count, &url_box])?;
    let dinf = mp4_box(b"dinf", &[&dref])?;

    // `stsd` -> `avc1`/`hvc1` -> `avcC`/`hvcC`
    let mut visual_header = [0u8; 78];
    write_u16_be(&mut visual_header, 6, 1); // data_reference_index
    write_u16_be(&mut visual_header, 24, width as u16);
    write_u16_be(&mut visual_header, 26, height as u16);
    write_u32_be(&mut visual_header, 28, 0x0048_0000); // 72 dpi
    write_u32_be(&mut visual_header, 32, 0x0048_0000);
    write_u16_be(&mut visual_header, 40, 1); // frame_count
    write_u16_be(&mut visual_header, 74, 0x0018); // depth 24-bit
    visual_header[76..78].copy_from_slice(&(-1i16).to_be_bytes());
    let config_box = mp4_box(config_box_type, &[description])?;
    let sample_entry = mp4_box(sample_entry_type, &[&visual_header, &config_box])?;
    let stsd_count = 1u32.to_be_bytes();
    let stsd = mp4_full_box(b"stsd", 0, 0, &[&stsd_count, &sample_entry])?;

    // `stts` (run-length encoded)
    let mut stts_runs: Vec<(u32, u32)> = Vec::new();
    for delta in deltas {
        if let Some(last) = stts_runs.last_mut()
            && last.1 == delta
        {
            last.0 = last.0.saturating_add(1);
        } else {
            stts_runs.push((1, delta));
        }
    }
    let mut stts_body = Vec::with_capacity(4 + stts_runs.len() * 8);
    stts_body.extend_from_slice(&(stts_runs.len() as u32).to_be_bytes());
    for (count, delta) in stts_runs {
        stts_body.extend_from_slice(&count.to_be_bytes());
        stts_body.extend_from_slice(&delta.to_be_bytes());
    }
    let stts = mp4_full_box(b"stts", 0, 0, &[&stts_body])?;

    // `stss` (1-based sync sample indices)
    let sync_indices: Vec<u32> = samples
        .iter()
        .enumerate()
        .filter_map(|(idx, s)| s.key.then_some((idx + 1) as u32))
        .collect();
    let mut stss_body = Vec::with_capacity(4 + sync_indices.len() * 4);
    stss_body.extend_from_slice(&(sync_indices.len() as u32).to_be_bytes());
    for index in sync_indices {
        stss_body.extend_from_slice(&index.to_be_bytes());
    }
    let stss = mp4_full_box(b"stss", 0, 0, &[&stss_body])?;

    // `stsc` (single chunk holding all samples)
    let sample_count = u32::try_from(samples.len()).map_err(|_| "request_failed")?;
    let mut stsc_body = [0u8; 16];
    write_u32_be(&mut stsc_body, 0, 1); // entry_count
    write_u32_be(&mut stsc_body, 4, 1); // first_chunk
    write_u32_be(&mut stsc_body, 8, sample_count);
    write_u32_be(&mut stsc_body, 12, 1); // sample_description_index
    let stsc = mp4_full_box(b"stsc", 0, 0, &[&stsc_body])?;

    // `stsz`
    let mut stsz_body = Vec::with_capacity(8 + samples.len() * 4);
    stsz_body.extend_from_slice(&0u32.to_be_bytes()); // variable sample sizes
    stsz_body.extend_from_slice(&sample_count.to_be_bytes());
    for sample in samples {
        let len = u32::try_from(sample.data.len()).map_err(|_| "request_failed")?;
        stsz_body.extend_from_slice(&len.to_be_bytes());
    }
    let stsz = mp4_full_box(b"stsz", 0, 0, &[&stsz_body])?;

    // `stco`
    let mut stco_body = [0u8; 8];
    write_u32_be(&mut stco_body, 0, 1);
    write_u32_be(&mut stco_body, 4, chunk_offset);
    let stco = mp4_full_box(b"stco", 0, 0, &[&stco_body])?;

    let stbl = mp4_box(b"stbl", &[&stsd, &stts, &stss, &stsc, &stsz, &stco])?;
    let minf = mp4_box(b"minf", &[&vmhd, &dinf, &stbl])?;
    let mdia = mp4_box(b"mdia", &[&mdhd, &hdlr, &minf])?;
    let trak = mp4_box(b"trak", &[&tkhd, &mdia])?;
    let moov = mp4_box(b"moov", &[&mvhd, &trak])?;

    let mut out = Vec::with_capacity(ftyp.len() + mdat.len() + moov.len());
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&mdat);
    out.extend_from_slice(&moov);
    Ok(out)
}
