// Fixture discovery shared by the fixture and contract tests. Each test crate
// uses only part of it.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fs, io};

use anyhow::{Context, Result};
use relago_collect::bench::DetectorBench;
use relago_collect::{Detector, DetectorOutput};

pub const SETTLE: Duration = Duration::from_mins(5);

// `crates/collect/tests/fixtures/<detector>/<scenario>/`.
pub struct Scenario {
    pub detector: String,
    pub name: String,
    pub dir: PathBuf,
}

impl Scenario {
    pub fn input(&self) -> PathBuf {
        self.dir.join("input.export")
    }

    pub fn expected(&self) -> PathBuf {
        self.dir.join("expected.json")
    }

    pub fn run<D: Detector>(&self, detector: D) -> Result<Vec<DetectorOutput>> {
        let mut bench = DetectorBench::from_export(detector, &self.input())?;
        bench.feed_journal().advance(SETTLE);
        Ok(bench.outputs().to_vec())
    }
}

impl std::fmt::Display for Scenario {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.detector, self.name)
    }
}

fn subdirs(path: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = fs::read_dir(path)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.retain(|path| path.is_dir());
    paths.sort();
    Ok(paths)
}

fn name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

// Every recorded scenario, of every detector.
pub fn scenarios() -> Result<Vec<Scenario>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let detectors = subdirs(&root).with_context(|| format!("no fixtures in {}", root.display()))?;
    Ok(detectors
        .iter()
        .map(|detector| Ok((name(detector), subdirs(detector)?)))
        .collect::<io::Result<Vec<_>>>()?
        .into_iter()
        .flat_map(|(detector, dirs)| {
            dirs.into_iter().map(move |dir| Scenario {
                detector: detector.clone(),
                name: name(&dir),
                dir,
            })
        })
        .collect())
}
