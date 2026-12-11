// Every recorded detector fixture must parse into entries and be written back
// byte for byte.

use std::path::{Path, PathBuf};
use std::{fs, io};

use anyhow::{Context, Result};
use relago_journal::export;

// The directories directly inside `path`.
fn subdirs(path: &Path) -> io::Result<Vec<PathBuf>> {
    let paths = fs::read_dir(path)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    Ok(paths.into_iter().filter(|path| path.is_dir()).collect())
}

// `<detector>/<scenario>/input.export` for every recorded scenario.
fn fixtures() -> io::Result<Vec<PathBuf>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../collect/tests/fixtures");
    let mut paths = subdirs(&root)?
        .iter()
        .map(|d| subdirs(d))
        .collect::<io::Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .map(|s| s.join("input.export"))
        .collect::<Vec<_>>();
    paths.sort();
    Ok(paths)
}

#[test]
fn fixtures_parse_and_round_trip() -> Result<()> {
    let paths = fixtures()?;
    assert!(!paths.is_empty(), "no fixtures found");
    paths.iter().try_for_each(|path| {
        let input = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let records = export::parse(&input).with_context(|| path.display().to_string())?;
        assert_eq!(export::write(&records), input, "{}", path.display());
        export::entries(&input).with_context(|| path.display().to_string())?;
        Ok(())
    })
}
