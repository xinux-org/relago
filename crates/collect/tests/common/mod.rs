// Fixture discovery shared by the fixture and contract tests. Each test crate
// uses only part of it.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fs, io};

use anyhow::{Context, Result};
use relago_collect::bench::DetectorBench;
use relago_collect::{Detector, DetectorOutput};
use serde::Deserialize;

pub const SETTLE: Duration = Duration::from_mins(5);

// `crates/collect/tests/fixtures/<name>/`: one `journalctl -o export` recording.
pub struct Recording {
    pub name: String,
    pub dir: PathBuf,
}

impl Recording {
    pub fn input(&self) -> PathBuf {
        self.dir.join("input.export")
    }

    pub fn run<D: Detector>(&self, detector: D) -> Result<Vec<DetectorOutput>> {
        let mut bench = DetectorBench::from_export(detector, &self.input())?;
        bench.feed_journal().advance(SETTLE);
        Ok(bench.outputs().to_vec())
    }
}

impl std::fmt::Display for Recording {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name)
    }
}

// A recording that `fixtures/detectors.toml` gives a detector, with the
// outputs expected of it in `<name>/<detector>.json`.
pub struct Scenario {
    pub detector: String,
    pub recording: Recording,
}

impl Scenario {
    pub fn input(&self) -> PathBuf {
        self.recording.input()
    }

    pub fn expected(&self) -> PathBuf {
        self.recording.dir.join(format!("{}.json", self.detector))
    }

    pub fn run<D: Detector>(&self, detector: D) -> Result<Vec<DetectorOutput>> {
        self.recording.run(detector)
    }
}

impl std::fmt::Display for Scenario {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.detector, self.recording)
    }
}

// One table of `detectors.toml`.
#[derive(Deserialize)]
struct Groups {
    positive: Vec<String>,
    negative: Vec<String>,
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn recording(name: &str) -> Recording {
    Recording {
        name: name.to_owned(),
        dir: root().join(name),
    }
}

// Every recording, whichever detectors it serves.
pub fn recordings() -> Result<Vec<Recording>> {
    let root = root();
    let mut paths = fs::read_dir(&root)
        .with_context(|| format!("no fixtures in {}", root.display()))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.retain(|path| path.is_dir());
    paths.sort();
    Ok(paths
        .iter()
        .filter_map(|path| path.file_name())
        .map(|name| recording(&name.to_string_lossy()))
        .collect())
}

// Every scenario of every detector, as `detectors.toml` lists them.
pub fn scenarios() -> Result<Vec<Scenario>> {
    let path = root().join("detectors.toml");
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let detectors: BTreeMap<String, Groups> =
        toml::from_str(&text).with_context(|| path.display().to_string())?;
    Ok(detectors
        .into_iter()
        .flat_map(|(detector, groups)| {
            groups
                .positive
                .into_iter()
                .chain(groups.negative)
                .map(move |name| Scenario {
                    detector: detector.clone(),
                    recording: recording(&name),
                })
        })
        .collect())
}
