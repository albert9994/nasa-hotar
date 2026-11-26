//! Provenance of a benchmark run: which data and which commit produced the numbers.

use crate::hash::sha256_hex;
use serde::Serialize;
use std::path::Path;

/// `{dataVersion, manifestSha256, gitSha, protocol}` embedded in the benchmark JSON next to the scores, so every
/// published number names the data (`apps/web/public/data/manifest.json`) and the commit that produced it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Provenance {
    /// `version` of the data manifest (a digest over every published data file's sha256).
    pub data_version: String,
    /// SHA-256 of the manifest file itself.
    pub manifest_sha256: String,
    /// `git rev-parse HEAD` of the repository (`-dirty` appended when the working tree has uncommitted changes),
    /// `unknown` outside a git checkout.
    pub git_sha: String,
    /// The protocol of the run (windows, scores, bootstrap).
    pub protocol: String,
}

impl Provenance {
    /// Reads the manifest under `data_root` and the git state of `repo_root`. A missing or unreadable manifest is
    /// recorded as `missing`, never silently as a plausible version.
    pub fn collect(data_root: &Path, repo_root: &Path, protocol: &str) -> Provenance {
        let manifest = std::fs::read(data_root.join("manifest.json")).ok();
        let data_version = manifest
            .as_deref()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(b).ok())
            .and_then(|v| v["version"].as_str().map(str::to_string))
            .unwrap_or_else(|| "missing".into());
        let manifest_sha256 = manifest
            .as_deref()
            .map_or_else(|| "missing".into(), sha256_hex);
        Provenance {
            data_version,
            manifest_sha256,
            git_sha: git_sha(repo_root),
            protocol: protocol.to_string(),
        }
    }
}

fn git(repo_root: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git_sha(repo_root: &Path) -> String {
    let Some(sha) = git(repo_root, &["rev-parse", "HEAD"]).filter(|s| !s.is_empty()) else {
        return "unknown".into();
    };
    // only tracked files count: untracked scratch files do not change what produced the numbers
    let dirty = git(
        repo_root,
        &["status", "--porcelain", "--untracked-files=no"],
    )
    .is_some_and(|s| !s.is_empty());
    if dirty {
        format!("{sha}-dirty")
    } else {
        sha
    }
}
