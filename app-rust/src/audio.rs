//! Read any audio or video file into 16 kHz mono samples (what Whisper needs).

use anyhow::{anyhow, Context, Result};
use rubato::{FftFixedInOut, Resampler};
use std::fs::File;
use std::path::Path;
use std::process::Command;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub const SAMPLE_RATE: usize = 16_000;

/// Decode a file to 16 kHz mono. Uses the built-in decoder first and falls
/// back to ffmpeg (if installed) for unusual formats.
pub fn load(path: &Path) -> Result<Vec<f32>> {
    if let Some(wav) = oversized_wav(path) {
        return read_oversized_wav(path, &wav);
    }
    match decode_builtin(path) {
        Ok((samples, rate)) => resample(&samples, rate),
        Err(builtin_err) => decode_ffmpeg(path).map_err(|_| {
            anyhow!("This file could not be read ({builtin_err}). Try saving it as .m4a, .mp3 or .wav.")
        }),
    }
}

fn decode_builtin(path: &Path) -> Result<(Vec<f32>, usize)> {
    let file = File::open(path).context("could not open the file")?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .context("unknown file type")?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL && t.codec_params.sample_rate.is_some())
        .ok_or_else(|| anyhow!("no sound in the file"))?;
    let track_id = track.id;
    let rate = track.codec_params.sample_rate.unwrap_or(16_000) as usize;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .context("unsupported sound format")?;

    let mut out = Vec::new();
    let mut buf: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => break,
            Err(e) => return Err(e.into()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(_)) => continue, // skip a damaged bit
            Err(e) => return Err(e.into()),
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let sb = buf.get_or_insert_with(|| SampleBuffer::new(decoded.capacity() as u64, spec));
        if sb.capacity() < decoded.capacity() * channels {
            *sb = SampleBuffer::new(decoded.capacity() as u64, spec);
        }
        sb.copy_interleaved_ref(decoded);
        for frame in sb.samples().chunks(channels) {
            out.push(frame.iter().sum::<f32>() / channels as f32);
        }
    }
    if out.is_empty() {
        return Err(anyhow!("no sound in the file"));
    }
    Ok((out, rate))
}

fn resample(samples: &[f32], rate: usize) -> Result<Vec<f32>> {
    if rate == SAMPLE_RATE {
        return Ok(samples.to_vec());
    }
    let mut rs = FftFixedInOut::<f32>::new(rate, SAMPLE_RATE, 1024, 1)?;
    let mut out = Vec::with_capacity(samples.len() * SAMPLE_RATE / rate + 1024);
    let mut pos = 0;
    while pos < samples.len() {
        let need = rs.input_frames_next();
        let end = (pos + need).min(samples.len());
        let chunk = &samples[pos..end];
        let res = if chunk.len() == need {
            rs.process(&[chunk], None)?
        } else {
            rs.process_partial(Some(&[chunk]), None)?
        };
        out.extend_from_slice(&res[0]);
        pos = end;
    }
    // the resampler adds a little delay at the start; trim it so times line up
    let delay = rs.output_delay();
    let expected = samples.len() * SAMPLE_RATE / rate;
    let start = delay.min(out.len());
    let end = (start + expected).min(out.len());
    Ok(out[start..end].to_vec())
}

/// A WAV file's header can only count up to 4 GiB of sound. Recordings made by
/// Notetaker 0.2.1 and earlier on Windows could grow past that: the count in
/// the header then wraps round, and the sound looks much shorter than it is.
/// For such files, the size on disk tells the real length.
#[derive(Debug, PartialEq)]
pub struct WavLayout {
    pub data_start: u64,
    pub data_len: u64,
    pub channels: usize,
    pub rate: usize,
    pub bits: u16,
    pub float: bool,
}

pub fn wav_layout(head: &[u8], file_len: u64, wrap_at: u64) -> Option<WavLayout> {
    if head.len() < 12 || &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return None;
    }
    let u16_at = |i: usize| head.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |i: usize| head.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let (mut pos, mut fmt) = (12usize, None);
    while pos + 8 <= head.len() {
        let id = &head[pos..pos + 4];
        let size = u32_at(pos + 4)? as usize;
        if id == b"fmt " {
            let mut tag = u16_at(pos + 8)?;
            if tag == 0xFFFE {
                tag = u16_at(pos + 8 + 24)?; // WAVE_FORMAT_EXTENSIBLE: the real format
            }
            let channels = u16_at(pos + 10)? as usize;
            let rate = u32_at(pos + 12)? as usize;
            let bits = u16_at(pos + 22)?;
            fmt = Some((tag, channels, rate, bits));
        } else if id == b"data" {
            let (tag, channels, rate, bits) = fmt?;
            let data_start = (pos + 8) as u64;
            let actual = file_len.saturating_sub(data_start);
            let float = tag == 3 && bits == 32;
            let pcm16 = tag == 1 && bits == 16;
            if actual < wrap_at || actual <= size as u64 || channels == 0 || rate == 0 || !(float || pcm16) {
                return None; // a normal file: the usual reader handles it
            }
            let frame = channels as u64 * (bits as u64 / 8);
            return Some(WavLayout { data_start, data_len: actual / frame * frame, channels, rate, bits, float });
        }
        pos += 8 + size + (size & 1);
    }
    None
}

fn oversized_wav(path: &Path) -> Option<WavLayout> {
    use std::io::Read;
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) {
        return None;
    }
    let file_len = std::fs::metadata(path).ok()?.len();
    let mut head = vec![0u8; 4096];
    let n = File::open(path).ok()?.read(&mut head).ok()?;
    head.truncate(n);
    wav_layout(&head, file_len, 1 << 32)
}

/// Read a WAV whose header is wrong about its length, a block at a time, to
/// 16 kHz mono, without holding the whole file in memory.
fn read_oversized_wav(path: &Path, wav: &WavLayout) -> Result<Vec<f32>> {
    use std::io::{BufReader, Read, Seek, SeekFrom};
    let mut file = BufReader::with_capacity(1 << 20, File::open(path)?);
    file.seek(SeekFrom::Start(wav.data_start))?;
    let bytes_per_sample = (wav.bits / 8) as usize;
    let frame = wav.channels * bytes_per_sample;
    let block_frames = wav.rate * 60; // a minute at a time
    let mut left = wav.data_len;
    let mut mono: Vec<f32> = Vec::with_capacity(block_frames);
    let mut out = Vec::with_capacity((wav.data_len / frame as u64) as usize * SAMPLE_RATE / wav.rate + 1);
    let mut buf = vec![0u8; block_frames * frame];
    let mut rs = if wav.rate == SAMPLE_RATE { None } else { Some(FftFixedInOut::<f32>::new(wav.rate, SAMPLE_RATE, 1024, 1)?) };
    let mut pending: Vec<f32> = vec![];
    while left > 0 {
        let take = (left as usize).min(buf.len());
        file.read_exact(&mut buf[..take])?;
        left -= take as u64;
        mono.clear();
        for f in buf[..take].chunks_exact(frame) {
            let sum: f32 = f
                .chunks_exact(bytes_per_sample)
                .map(|b| {
                    if wav.float {
                        f32::from_le_bytes([b[0], b[1], b[2], b[3]])
                    } else {
                        i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0
                    }
                })
                .sum();
            mono.push(sum / wav.channels as f32);
        }
        match rs.as_mut() {
            None => out.extend_from_slice(&mono),
            Some(rs) => {
                pending.extend_from_slice(&mono);
                let mut pos = 0;
                while pending.len() - pos >= rs.input_frames_next() {
                    let need = rs.input_frames_next();
                    out.extend_from_slice(&rs.process(&[&pending[pos..pos + need]], None)?[0]);
                    pos += need;
                }
                pending.drain(..pos);
            }
        }
    }
    if let Some(mut rs) = rs {
        if !pending.is_empty() {
            out.extend_from_slice(&rs.process_partial(Some(&[&pending[..]]), None)?[0]);
        }
        let delay = rs.output_delay().min(out.len());
        let expected = (wav.data_len / frame as u64) as usize * SAMPLE_RATE / wav.rate;
        out.drain(..delay);
        out.truncate(expected);
    }
    if out.is_empty() {
        return Err(anyhow!("no sound in the file"));
    }
    Ok(out)
}

fn decode_ffmpeg(path: &Path) -> Result<Vec<f32>> {
    let out = Command::new(ffmpeg_path())
        .args(["-nostdin", "-i"])
        .arg(path)
        .args(["-f", "s16le", "-ac", "1", "-ar", "16000", "-"])
        .output()?;
    if !out.status.success() {
        return Err(anyhow!("ffmpeg could not read the file"));
    }
    Ok(out
        .stdout
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
        .collect())
}

fn ffmpeg_path() -> String {
    for p in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"] {
        if Path::new(p).exists() {
            return p.to_string();
        }
    }
    "ffmpeg".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(tag: u16, channels: u16, rate: u32, bits: u16, data_len: u32) -> Vec<u8> {
        let mut h = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        h.extend_from_slice(&16u32.to_le_bytes());
        h.extend_from_slice(&tag.to_le_bytes());
        h.extend_from_slice(&channels.to_le_bytes());
        h.extend_from_slice(&rate.to_le_bytes());
        h.extend_from_slice(&(rate * channels as u32 * bits as u32 / 8).to_le_bytes());
        h.extend_from_slice(&(channels * bits / 8).to_le_bytes());
        h.extend_from_slice(&bits.to_le_bytes());
        h.extend_from_slice(b"data");
        h.extend_from_slice(&data_len.to_le_bytes());
        h
    }

    #[test]
    fn spots_a_wav_longer_than_its_header_says() {
        // 32-bit float stereo; the header says 100 bytes, the file holds 8000
        let h = header(3, 2, 48_000, 32, 100);
        let wav = wav_layout(&h, 44 + 8000, 1000).unwrap();
        assert_eq!(wav, WavLayout { data_start: 44, data_len: 8000, channels: 2, rate: 48_000, bits: 32, float: true });
        // a normal file is left to the usual reader
        assert!(wav_layout(&header(3, 2, 48_000, 32, 8000), 44 + 8000, 1000).is_none());
        assert!(wav_layout(&h, 44 + 500, 1000).is_none()); // too small to have wrapped
        assert!(wav_layout(b"not a wav file at all", 1 << 33, 1000).is_none());
    }

    #[test]
    fn reads_a_wav_with_a_wrong_header_in_full() {
        let dir = std::env::temp_dir().join(format!("nt-wav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("long.wav");
        // 3 s of 48 kHz stereo float, but the header claims only 400 bytes
        let mut bytes = header(3, 2, 48_000, 32, 400);
        for i in 0..3 * 48_000 {
            let v = ((i as f32) * 0.01).sin() * 0.5;
            bytes.extend_from_slice(&v.to_le_bytes());
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        std::fs::write(&path, &bytes).unwrap();
        let wav = wav_layout(&bytes[..44], bytes.len() as u64, 1000).unwrap();
        let samples = read_oversized_wav(&path, &wav).unwrap();
        assert!((samples.len() as i64 - 3 * 16_000).abs() <= 1, "{}", samples.len());
        assert!(samples.iter().any(|x| x.abs() > 0.3));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
