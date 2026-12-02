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
