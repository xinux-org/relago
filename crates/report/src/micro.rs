use std::fs;

use anyhow::{Context, Result};
use utils::config::CONFIG;

use crate::upload::upload;
use crate::ReportBuilder;

/// Builds the container for `report` and uploads it.
pub fn send(report: &serde_json::Value) -> Result<()> {
    let config = CONFIG.get();
    let id = report
        .get("report_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("micro");
    let dir = config.tmp_dir.join(format!("micro-{id}"));
    fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;

    let result = (|| -> Result<()> {
        let file = dir.join("micro.json");
        fs::write(&file, serde_json::to_vec_pretty(report)?)?;
        let fingerprint = report
            .pointer("/problem/fingerprint")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let built = ReportBuilder::new(&dir.to_string_lossy())
            .log(&file)
            .meta("schema", "relago.micro/1")
            .meta("fingerprint", fingerprint)
            .encrypt(&config.keys.join("server.pub").to_string_lossy())
            .build()
            .context("could not build the report")?;
        upload(built.file.display().to_string(), None).context("could not upload the report")
    })();

    fs::remove_dir_all(&dir).ok();
    result
}
