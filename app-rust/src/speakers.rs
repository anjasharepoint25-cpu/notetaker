//! Tell speakers apart ("speaker diarization") with sherpa-onnx.
//!
//! Same models and settings as the Python version (src/notetaker/speakers.py),
//! sharing the files in ~/Notetaker/models. Each transcript line gets the voice
//! that talks most during it, as "Speaker 1", "Speaker 2", …

use crate::transcribe::Segment;
use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::path::PathBuf;

const SEGMENTATION_URL: &str =
    "https://huggingface.co/csukuangfj/sherpa-onnx-pyannote-segmentation-3-0/resolve/main/model.int8.onnx";
const EMBEDDING_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx";
/// Tried on a real quiet Indonesian meeting: 0.7 split one voice in two,
/// 0.8-0.9 found the two people. Lower = more speakers.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
const CLUSTER_THRESHOLD: f32 = 0.8;
pub const LABEL: &str = "Speaker";

fn models() -> (PathBuf, PathBuf) {
    let root = crate::store::home().join("models");
    (
        root.join("sherpa-onnx-pyannote-segmentation-3-0").join("model.int8.onnx"),
        root.join("3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx"),
    )
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn download(url: &str, path: &PathBuf) -> Result<()> {
    if path.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(path.parent().unwrap())?;
    let bytes = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(600))
        .build()?
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.bytes())?;
    let part = path.with_extension("part");
    std::fs::write(&part, &bytes)?;
    std::fs::rename(&part, path)?;
    Ok(())
}

/// Download the two small models (about 30 MB) the first time.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub fn ensure_models() -> Result<(PathBuf, PathBuf)> {
    let (segmentation, embedding) = models();
    download(SEGMENTATION_URL, &segmentation)?;
    download(EMBEDDING_URL, &embedding)?;
    Ok((segmentation, embedding))
}

/// (start, end, speaker number) for each stretch of speech.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn find_turns(_audio: &[f32]) -> Result<Vec<(f32, f32, i32)>> {
    Err(anyhow!("telling speakers apart is only built into the Mac and Windows versions"))
}

/// (start, end, speaker number) for each stretch of speech.
#[cfg(any(windows, target_os = "macos"))]
pub fn find_turns(audio: &[f32]) -> Result<Vec<(f32, f32, i32)>> {
    use sherpa_rs_sys as sys;
    use std::ffi::CString;
    let (segmentation, embedding) = ensure_models()?;
    let text = |p: &PathBuf| CString::new(p.to_string_lossy().as_bytes()).map_err(|e| anyhow!(e));
    let (seg_model, emb_model, provider) = (text(&segmentation)?, text(&embedding)?, CString::new("cpu")?);
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).saturating_sub(1).max(1) as i32;
    let config = sys::SherpaOnnxOfflineSpeakerDiarizationConfig {
        segmentation: sys::SherpaOnnxOfflineSpeakerSegmentationModelConfig {
            pyannote: sys::SherpaOnnxOfflineSpeakerSegmentationPyannoteModelConfig { model: seg_model.as_ptr() },
            num_threads: threads,
            debug: 0,
            provider: provider.as_ptr(),
        },
        embedding: sys::SherpaOnnxSpeakerEmbeddingExtractorConfig {
            model: emb_model.as_ptr(),
            num_threads: threads,
            debug: 0,
            provider: provider.as_ptr(),
        },
        clustering: sys::SherpaOnnxFastClusteringConfig { num_clusters: -1, threshold: CLUSTER_THRESHOLD },
        min_duration_on: 0.3,
        min_duration_off: 0.5,
    };
    let mut out = vec![];
    // SAFETY: the config strings outlive the calls; every pointer from the
    // library is checked and freed with its matching destroy function.
    unsafe {
        let sd = sys::SherpaOnnxCreateOfflineSpeakerDiarization(&config);
        if sd.is_null() {
            return Err(anyhow!("the speaker models could not be loaded"));
        }
        let result = sys::SherpaOnnxOfflineSpeakerDiarizationProcess(sd, audio.as_ptr(), audio.len() as i32);
        if !result.is_null() {
            let n = sys::SherpaOnnxOfflineSpeakerDiarizationResultGetNumSegments(result);
            let segs = sys::SherpaOnnxOfflineSpeakerDiarizationResultSortByStartTime(result);
            if !segs.is_null() && n > 0 {
                for s in std::slice::from_raw_parts(segs, n as usize) {
                    out.push((s.start, s.end, s.speaker));
                }
                sys::SherpaOnnxOfflineSpeakerDiarizationDestroySegment(segs);
            }
            sys::SherpaOnnxOfflineSpeakerDiarizationDestroyResult(result);
        }
        sys::SherpaOnnxDestroyOfflineSpeakerDiarization(sd);
    }
    Ok(out)
}

/// Give each line the voice that talks most during it, numbering voices in
/// the order they first speak, from `first`. Returns how many voices were
/// used; leaves the lines alone when there's only one voice.
pub fn assign(segments: &mut [Segment], turns: &[(f32, f32, i32)], first: usize) -> usize {
    let picks: Vec<Option<i32>> = segments
        .iter()
        .map(|seg| {
            let mut overlap: HashMap<i32, f32> = HashMap::new();
            for &(start, end, spk) in turns {
                let o = end.min(seg.end) - start.max(seg.start);
                if o > 0.0 {
                    *overlap.entry(spk).or_default() += o;
                }
            }
            if overlap.is_empty() {
                // nothing overlaps: take the nearest stretch
                let gap = |t: &&(f32, f32, i32)| (t.0 - seg.end).abs().min((t.1 - seg.start).abs());
                turns.iter().min_by(|a, b| gap(a).total_cmp(&gap(b))).map(|t| t.2)
            } else {
                overlap.into_iter().max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0))).map(|(k, _)| k)
            }
        })
        .collect();
    let mut numbers: Vec<i32> = vec![];
    for p in picks.iter().flatten() {
        if !numbers.contains(p) {
            numbers.push(*p);
        }
    }
    if numbers.len() < 2 {
        return 0;
    }
    for (seg, p) in segments.iter_mut().zip(&picks) {
        if let Some(p) = p {
            let n = first + numbers.iter().position(|x| x == p).unwrap_or(0);
            seg.speaker = format!("{LABEL} {n}");
        }
    }
    numbers.len()
}

/// Name voices a cloud transcriber already told apart ("0:speaker_1")
/// "Speaker 1", "Speaker 2", … in the order they first speak, from `first`.
/// Returns how many voices were used; with only one, the lines get none.
pub fn renumber(segments: &mut [Segment], first: usize) -> usize {
    let mut seen: Vec<String> = vec![];
    for seg in segments.iter() {
        if !seg.speaker.is_empty() && !seen.contains(&seg.speaker) {
            seen.push(seg.speaker.clone());
        }
    }
    for seg in segments.iter_mut() {
        seg.speaker = match seen.iter().position(|s| *s == seg.speaker) {
            Some(i) if seen.len() > 1 => format!("{LABEL} {}", first + i),
            _ => String::new(),
        };
    }
    if seen.len() > 1 { seen.len() } else { 0 }
}

/// Find the voices in one track and label its lines. Never fails the
/// meeting: on any problem the lines simply stay without speakers.
pub fn label_track(audio: &[f32], segments: &mut [Segment], first: usize) -> usize {
    if segments.is_empty() {
        return 0;
    }
    match find_turns(audio) {
        Ok(turns) => assign(segments, &turns, first),
        Err(e) => {
            crate::store::log(&format!("Speakers could not be told apart: {e}"));
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voices_are_numbered_in_order() {
        let line = |s: f32, e: f32| Segment { start: s, end: e, ..Default::default() };
        let mut segs = vec![line(0.0, 4.0), line(5.0, 8.0), line(9.0, 12.0)];
        assert_eq!(assign(&mut segs, &[(0.0, 4.2, 7), (4.8, 8.1, 3), (8.9, 12.0, 7)], 1), 2);
        let who: Vec<&str> = segs.iter().map(|s| s.speaker.as_str()).collect();
        assert_eq!(who, ["Speaker 1", "Speaker 2", "Speaker 1"]);
        let mut one = vec![line(0.0, 4.0)];
        assert_eq!(assign(&mut one, &[(0.0, 4.0, 0)], 1), 0);
        assert!(one[0].speaker.is_empty());
    }

    #[test]
    fn cloud_speakers_are_renumbered() {
        let line = |spk: &str| Segment { speaker: spk.into(), ..Default::default() };
        let mut segs = vec![line("0:speaker_3"), line("0:speaker_0"), line("0:speaker_3")];
        assert_eq!(renumber(&mut segs, 2), 2);
        let who: Vec<&str> = segs.iter().map(|s| s.speaker.as_str()).collect();
        assert_eq!(who, ["Speaker 2", "Speaker 3", "Speaker 2"]);
        let mut one = vec![line("0:speaker_0")];
        assert_eq!(renumber(&mut one, 1), 0);
        assert!(one[0].speaker.is_empty());
    }
}
