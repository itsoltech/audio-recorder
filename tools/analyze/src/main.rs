#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command-line tool reports on stdout and stderr"
)]

use std::path::PathBuf;

use anyhow::{Result, bail};
use ar_analyze::{continuity, gated_rms_db, read_audio, sync};

const USAGE: &str = "usage:
  ar-analyze continuity <file> [--channel N] [--freq HZ]
  ar-analyze sync <file-a> <file-b> [--channel-a N] [--channel-b N]
  ar-analyze denoise <clean-reference> <processed>";

fn flag(args: &[String], name: &str, default: &str) -> String {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| default.to_string())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("continuity") if args.len() >= 2 => {
            let (audio, sr) = read_audio(&PathBuf::from(&args[1]))?;
            let ch: usize = flag(&args, "--channel", "0").parse()?;
            let freq: f32 = flag(&args, "--freq", "1000").parse()?;
            let r = continuity(&audio[ch], sr, freq);
            println!(
                "duration: {:.3} s",
                r.samples as f64 / f64::from(sr)
            );
            println!("discontinuities: {}", r.discontinuities.len());
            for p in r.discontinuities.iter().take(50) {
                println!("  at {:.4} s", *p as f64 / f64::from(sr));
            }
            if !r.discontinuities.is_empty() {
                std::process::exit(1);
            }
        }
        Some("sync") if args.len() >= 3 => {
            let (a, sr_a) = read_audio(&PathBuf::from(&args[1]))?;
            let (b, sr_b) = read_audio(&PathBuf::from(&args[2]))?;
            if sr_a != sr_b {
                bail!("sample rates differ: {sr_a} vs {sr_b}");
            }
            let ca: usize = flag(&args, "--channel-a", "1").parse()?;
            let cb: usize = flag(&args, "--channel-b", "0").parse()?;
            let r = sync(&a[ca], &b[cb], sr_a);
            println!("matched clicks: {}", r.pairs);
            println!("first offset: {:.2} ms", r.first_offset_ms);
            println!("last offset: {:.2} ms", r.last_offset_ms);
            println!("drift: {:.2} ms", r.drift_ms);
        }
        Some("denoise") if args.len() >= 3 => {
            let (clean, sr) = read_audio(&PathBuf::from(&args[1]))?;
            let (processed, _) = read_audio(&PathBuf::from(&args[2]))?;
            let db = gated_rms_db(&clean[0], &processed[0], sr, -50.0);
            println!("noise-only RMS: {db:.2} dBFS");
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
    Ok(())
}
