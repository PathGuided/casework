use crate::process::remaining;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
    time::Instant,
};
use tempfile::{TempDir, tempdir};

/// Each control and variation starts from the same private snapshot.
/// Keep the original basename for applications that derive identity from it.
pub struct Fixture {
    _root: TempDir,
    snapshot: PathBuf,
    path: PathBuf,
    pub digest: String,
}

fn copy_tree(
    source: &Path,
    dest: &Path,
    end: Instant,
    hash: &mut Sha256,
    depth: usize,
) -> Result<()> {
    ensure!(depth <= 64, "fixture nesting exceeds 64 directories");
    fs::create_dir(dest)?;
    let mut entries = Vec::new();
    for entry in fs::read_dir(source)? {
        remaining(end)?;
        entries.push(entry?);
    }
    entries.sort_by_key(|e| e.file_name());
    hash.update((entries.len() as u64).to_le_bytes());
    for entry in entries {
        remaining(end)?;
        let from = entry.path();
        let name = entry.file_name();
        let to = dest.join(&name);
        let info = fs::symlink_metadata(&from)?;
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_encoded_bytes());
        if info.is_dir() {
            hash.update(b"d");
            copy_tree(&from, &to, end, hash, depth + 1)?;
        } else {
            ensure!(
                info.is_file(),
                "fixture contains a link or special file at {}",
                from.display()
            );
            hash.update(b"f");
            hash.update(info.len().to_le_bytes());
            let mode = info.permissions().mode() & 0o777;
            hash.update(mode.to_le_bytes());
            let mut input = fs::File::open(&from)?;
            let mut file = fs::File::create_new(&to)?;
            let mut buffer = [0; 16384];
            loop {
                remaining(end)?;
                let n = input.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                hash.update(&buffer[..n]);
                std::io::Write::write_all(&mut file, &buffer[..n])?;
            }
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
    }
    Ok(())
}

impl Fixture {
    pub fn capture(source: &Path, path: &Path, end: Instant) -> Result<Self> {
        ensure!(
            !path.as_os_str().is_empty()
                && path.components().all(|c| matches!(c, Component::Normal(_))),
            "--path must name a directory inside the fixture without . or .."
        );
        let meta = fs::symlink_metadata(source)
            .with_context(|| format!("cannot open fixture {}", source.display()))?;
        ensure!(meta.is_dir(), "fixture must be a real directory");
        let source = source.canonicalize()?;
        let name = source
            .file_name()
            .context("cannot use filesystem root as fixture")?;
        ensure!(
            !std::env::temp_dir().canonicalize()?.starts_with(&source),
            "temporary directory must be outside the fixture"
        );
        let root = tempdir()?;
        let snapshot = root.path().join(name);
        let mut hash = Sha256::new();
        copy_tree(&source, &snapshot, end, &mut hash, 0)?;
        let optional = snapshot.join(path);
        ensure!(
            optional.parent().unwrap().is_dir(),
            "parent of optional directory must exist"
        );
        if optional.try_exists()? {
            ensure!(
                optional.is_dir() && fs::read_dir(&optional)?.next().is_none(),
                "optional directory must be empty or absent, use a smaller fixture"
            );
        }
        Ok(Self {
            _root: root,
            snapshot,
            path: path.to_owned(),
            digest: format!("{:x}", hash.finalize()),
        })
    }

    pub fn make(&self, present: bool, end: Instant) -> Result<(TempDir, String)> {
        let root = tempdir()?;
        let copy = root.path().join(self.snapshot.file_name().unwrap());
        copy_tree(&self.snapshot, &copy, end, &mut Sha256::new(), 0)?;
        let optional = copy.join(&self.path);
        if present && !optional.exists() {
            fs::create_dir(&optional)?;
        } else if !present && optional.exists() {
            fs::remove_dir(&optional)?;
        }
        Ok((
            root,
            copy.to_str()
                .context("fixture path must be UTF-8")?
                .to_owned(),
        ))
    }
}
