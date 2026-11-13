//! Offline route benchmark: replay.json station.map station_code output_dir
//! Uses saved snapshots only; does not contact the history API.
use anyhow::{ensure, Result};
use signal_replay_core::{routes, AnalysisOptions, AnalysisResult, AnalysisTuning};
use std::{fs, path::PathBuf, time::Instant};
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    ensure!(
        args.len() == 4,
        "usage: bench_routes replay.json station.map station_code NEW_output_dir"
    );
    let output_dir = PathBuf::from(&args[3]);
    ensure!(
        !output_dir.exists(),
        "benchmark output directory must not already exist"
    );
    let load_start = Instant::now();
    let mut result: AnalysisResult =
        serde_json::from_reader(std::io::BufReader::new(fs::File::open(&args[0])?))?;
    let load_seconds = load_start.elapsed().as_secs_f64();
    let options = AnalysisOptions {
        logs: vec![],
        config: PathBuf::new(),
        output_dir,
        full_only: false,
        source_format: "signal_api".into(),
        map_devices: vec![],
        map_path: Some(PathBuf::from(&args[1])),
        station_code: args[2].clone(),
        track_occupied_timeout: 600,
        tuning: AnalysisTuning::default(),
    };
    let start = Instant::now();
    routes::augment(&options, &mut result)?;
    println!(
        "frames={} routes={} load_seconds={:.3} route_seconds={:.3}",
        result.frames.len(),
        result.summary["routes"],
        load_seconds,
        start.elapsed().as_secs_f64()
    );
    Ok(())
}
