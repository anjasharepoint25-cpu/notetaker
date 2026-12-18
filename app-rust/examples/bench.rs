//! Times the slow steps on one recording, for comparing speed between
//! versions and machines (it is not part of the app).
//!
//!   cargo run --release --example bench -- meeting.m4a [--old-order] [--no-speakers]
//!
//! Prints how long the language pass, the whole transcription and the speaker
//! pass take, then the transcript. The model comes from ~/Notetaker/models (or
//! NOTETAKER_MODEL), and is downloaded the first time.

use notetaker::{audio, speakers, transcribe};
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = args.iter().find(|a| !a.starts_with("--")).expect("usage: bench <recording> [--old-order] [--no-speakers]");
    let quiet = |_: f32, _: &str| {};
    transcribe::ensure_model(&quiet)?;
    let samples = audio::load(std::path::Path::new(file))?;
    let louder = transcribe::normalize(&samples);
    let ranges = transcribe::split_points(&louder);
    println!(
        "recording: {:.1} s, {} utterances, Core ML encoder: {}",
        samples.len() as f32 / audio::SAMPLE_RATE as f32,
        ranges.len(),
        if transcribe::uses_coreml() { "yes" } else { "no" }
    );

    let t = Instant::now();
    let ctx = transcribe::context()?;
    println!("load model: {:.1} s", t.elapsed().as_secs_f32());

    // the language pass in the new order, and (optionally) in the old one
    for grouped in [true, false] {
        if !grouped && !args.iter().any(|a| a == "--old-order") {
            continue;
        }
        let mut state = ctx.create_state()?;
        let t = Instant::now();
        let langs = transcribe::detect_languages(&mut state, &louder, &ranges, grouped, &quiet)?;
        let ids = langs.iter().filter(|(l, _)| l == "id").count();
        println!(
            "languages ({} order): {:.1} s ({} Indonesian, {} English)",
            if grouped { "new" } else { "old" },
            t.elapsed().as_secs_f32(),
            ids,
            langs.len() - ids
        );
    }

    let t = Instant::now();
    let mut segments = transcribe::transcribe_samples(&samples, &[], &quiet)?;
    println!("transcribe (all steps): {:.1} s", t.elapsed().as_secs_f32());

    if !args.iter().any(|a| a == "--no-speakers") {
        let t = Instant::now();
        let voices = speakers::label_track(&louder, &mut segments, 1);
        println!("speakers: {:.1} s, {} voices", t.elapsed().as_secs_f32(), voices);
    }
    println!();
    println!("{}", transcribe::transcript_text(&segments, &Default::default()));
    Ok(())
}
