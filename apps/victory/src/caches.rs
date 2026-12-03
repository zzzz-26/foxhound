//! `victory caches`: the shader translations of other builds in the cache folder, and with
//! `--delete` their removal (the launcher's "Clear old" asks first). With `--start-over`, what
//! the preparation makes instead, so that the next start prepares again (the launcher's "Prepare
//! again").
//!
//! Each translator keeps its entries in a folder of its own under `shaders`
//! (`t-` and its fingerprint, `shader_cache::translator_stamp`). What is another's: the other `t-`
//! folders and temporary files a stopped write left; with `--older` also the two-hex-digit
//! folders of the builds before the stamp (0.8.2 and earlier, which still read them: kept unless
//! asked, so that such a build started beside this one does not translate everything again).
//! Nothing else is touched: not this build's folder, not `pipelines`
//! (the host library is rebuilt from what runs use, `VICTORY_LIBRARY_REBUILD`), not the patched
//! images, and never the data folder, where the saves are. The crash journal
//! (`pipeline-journal`: pipelines that ended a run, refused from then on) is never touched either.
//!
//! `--start-over` takes this build's translations and what `pipelines` holds made from the record
//! of the title's pipelines (the host library, which were made ahead and which failed): the next
//! preparation translates every shader and makes every recorded pipeline again. The record itself
//! (which pipelines the title creates and draws with) is kept. `--everything` takes the record
//! too, every build's translations and the patched images: the next start is a first start. Only
//! names the layer writes are taken, so a cache folder chosen where other files lie loses none
//! of them.
//!
//! The lines it prints, for the launcher:
//! `current <stamp>`, then `other <bytes> <name>` for each (`item <bytes> <name>` with
//! `--start-over`), then `total <bytes> <count>`, then `older <bytes> <count>` for the older
//! builds' folders left out (none with `--older` or `--start-over`), and with `--delete`
//! `deleted <bytes> <count>` (and `kept <name> <why>` for one that would not go).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

/// Whether `name` (a folder or file directly in `shaders`) is another build's (with `older`,
/// the builds' before the stamp too, [`older_build`]).
fn others(name: &str, current: &str, dir: bool, older: bool) -> bool {
    if dir {
        (name.starts_with("t-") && name != current) || (older && older_build(name))
    } else {
        name.starts_with(".tmp-")
    }
}

/// A two-hex-digit folder: the builds before the translator's stamp kept their entries in these.
fn older_build(name: &str) -> bool {
    name.len() == 2 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// What `pipelines` holds made from the record: the host pipeline library (with the file a save
/// leaves beside it and its temporary file), its count, and the warm's lists of pipelines made,
/// failed and slow. All of it is made again.
const MADE: [&str; 7] = [
    "host-pipelines.bin",
    "host-pipelines.next",
    "host-pipelines.tmp",
    "host-pipelines.count",
    "warm-done.txt",
    "warm-bad.txt",
    "slow-pipelines.txt",
];
/// The record: every pipeline the title created with its shaders, those it drew with first, and
/// the static samplers' order (`--everything` only: with the host library gone a new order costs
/// nothing).
const RECORD: [&str; 5] = [
    "known-pipelines.bin",
    "known-shaders.bin",
    "early-pipelines.txt",
    "early-pipelines-runs.txt",
    "static-samplers.txt",
];

/// A patched image the loader wrote (`victory_loader::load`).
fn image_file(name: &str) -> bool {
    name.starts_with("victory-image-") && name.ends_with(".dll")
}

/// A folder of patched images for one output or upscaler (`run.rs`).
fn image_folder(name: &str) -> bool {
    name.starts_with("native-") || name.starts_with("upscaler-") || name.starts_with("1080p-to-")
}

/// Bytes under `path`, links not followed.
fn bytes(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return 0 };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| bytes(&e.path())).sum()
}

/// Whether `path` is a link or junction (a reparse point): never followed or removed through.
#[cfg(windows)]
fn reparse(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_type().is_symlink() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// The entries directly in `dir` that `pick` (name, is a folder) takes, named `<shown>/<name>`;
/// links and junctions never.
fn picked(dir: &Path, shown: &str, pick: impl Fn(&str, bool) -> bool) -> Vec<(PathBuf, String)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { continue };
        if !reparse(&meta) && pick(&name, meta.is_dir()) {
            out.push((entry.path(), format!("{shown}/{name}")));
        }
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

/// What `--start-over` takes from the cache folder `base` (`shaders`, `pipelines` and `images`
/// in it), `current` being this build's translations' folder; with `everything` the record,
/// every build's translations and the patched images too. An image folder goes whole only while
/// it holds patched images alone.
fn start_over(base: &Path, current: &str, everything: bool) -> Vec<(PathBuf, String)> {
    // This build's translations and stopped writes; with `everything` every build's.
    let mut items = picked(&base.join("shaders"), "shaders", |name, dir| match (everything, dir) {
        (true, _) => others(name, "", dir, true),
        (false, true) => name == current,
        (false, false) => others(name, current, false, false),
    });
    items.extend(picked(&base.join("pipelines"), "pipelines", |name, dir| {
        !dir && (MADE.contains(&name) || (everything && RECORD.contains(&name)))
    }));
    if everything {
        let images = base.join("images");
        items.extend(picked(&images, "images", |name, dir| {
            if !dir {
                return image_file(name);
            }
            image_folder(name)
                && std::fs::read_dir(images.join(name)).is_ok_and(|inner| {
                    inner.flatten().all(|e| {
                        let n = e.file_name().to_string_lossy().into_owned();
                        e.file_type().is_ok_and(|t| t.is_file()) && image_file(&n)
                    })
                })
        }));
    }
    items
}

pub fn run(delete: bool, older: bool, start_over_asked: bool, everything: bool) -> Result<()> {
    let cfg = victory_core::Config::load()?;
    let root = cfg.cache_subdir("shaders")?;
    let current = victory_hle::modules::d3d12x::translator_stamp();
    println!("current {current}");
    // The saves live in the data folder: refuse a cache folder that is it or holds it.
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let (cache, data) = (canon(&cfg.cache_dir), canon(&cfg.data_dir));
    ensure!(
        !data.starts_with(&cache) && !cache.starts_with(&data),
        "the cache folder {} and the data folder {} overlap: nothing is removed",
        cache.display(),
        data.display()
    );
    let mut found: Vec<(PathBuf, String, u64)> = Vec::new();
    let (mut left_bytes, mut left) = (0u64, 0usize);
    if start_over_asked {
        let base = root.parent().context("the cache folder")?;
        for (path, name) in start_over(base, &current, everything) {
            let size = bytes(&path);
            println!("item {size} {name}");
            found.push((path, name, size));
        }
    } else {
        let Ok(entries) = std::fs::read_dir(&root) else {
            println!("total 0 0");
            return Ok(());
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { continue };
            if reparse(&meta) {
                continue;
            }
            if !others(&name, &current, meta.is_dir(), older) {
                if meta.is_dir() && older_build(&name) {
                    left_bytes += bytes(&entry.path());
                    left += 1;
                }
                continue;
            }
            let size = bytes(&entry.path());
            println!("other {size} {name}");
            found.push((entry.path(), name, size));
        }
    }
    let total: u64 = found.iter().map(|f| f.2).sum();
    println!("total {total} {}", found.len());
    println!("older {left_bytes} {left}");
    if !delete {
        return Ok(());
    }
    let (mut freed, mut gone) = (0u64, 0usize);
    for (path, name, size) in found {
        // Checked again before it goes: still a plain file or folder where it was listed (and,
        // for other builds, not this build's).
        let there = std::fs::symlink_metadata(&path).is_ok_and(|m| !reparse(&m));
        if !there || (!start_over_asked && (path.parent() != Some(root.as_path()) || name == current)) {
            println!("kept {name} not where it was listed");
            continue;
        }
        let removed = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
        match removed.with_context(|| format!("removing {}", path.display())) {
            Ok(()) => {
                freed += size;
                gone += 1;
            }
            // (In use by a running build, or read only: left, the rest goes on.)
            Err(e) => println!("kept {name} {e:#}"),
        }
    }
    println!("deleted {freed} {gone}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{others, start_over};

    #[test]
    fn only_other_builds_folders_and_stopped_writes() {
        let current = "t-0123456789abcdef";
        for older in [false, true] {
            assert!(others("t-fedcba9876543210", current, true, older));
            assert!(!others(current, current, true, older));
            assert!(!others("3g", current, true, older));
            assert!(!others("pipelines", current, true, older));
            assert!(!others("abc", current, true, older));
            assert!(others(".tmp-1234-5", current, false, older));
            assert!(!others("t-fedcba9876543210", current, false, older));
            assert!(!others("notes.txt", current, false, older));
        }
        // The builds before the stamp (0.8.2 and earlier read them): two-hex-digit folders, only
        // when asked.
        assert!(!others("3f", current, true, false));
        assert!(others("3f", current, true, true));
    }

    /// A cache folder as the layer leaves it, with a player's own files in it too.
    fn layout() -> tempfile::TempDir {
        let base = tempfile::tempdir().unwrap();
        let p = base.path();
        for dir in [
            "shaders/t-0123456789abcdef",
            "shaders/t-fedcba9876543210",
            "shaders/3f",
            "shaders/mine",
            "pipeline-journal/pending",
            "pipelines/keep-me",
            "images/native-1440p-sdr",
            "images/upscaler-balanced",
            "images/holiday",
        ] {
            std::fs::create_dir_all(p.join(dir)).unwrap();
        }
        for file in [
            "shaders/t-0123456789abcdef/aa.bin",
            "shaders/.tmp-12-3",
            "shaders/notes.txt",
            "pipelines/host-pipelines.bin",
            "pipelines/host-pipelines.count",
            "pipelines/warm-done.txt",
            "pipelines/warm-bad.txt",
            "pipeline-journal/crashed.txt",
            "pipelines/known-pipelines.bin",
            "pipelines/known-shaders.bin",
            "pipelines/early-pipelines.txt",
            "pipelines/static-samplers.txt",
            "pipelines/mine.txt",
            "images/victory-image-0123456789abcdef.dll",
            "images/native-1440p-sdr/victory-image-0123456789abcdef.dll",
            "images/upscaler-balanced/victory-image-0123456789abcdef.dll",
            "images/upscaler-balanced/photo.jpg",
            "images/holiday/victory-image-0123456789abcdef.dll",
            "images/photo.jpg",
        ] {
            std::fs::write(p.join(file), b"x").unwrap();
        }
        base
    }

    fn names(base: &std::path::Path, everything: bool) -> Vec<String> {
        let mut names: Vec<String> =
            start_over(base, "t-0123456789abcdef", everything).into_iter().map(|(_, n)| n).collect();
        names.sort();
        names
    }

    /// Prepare again: this build's translations and what is made from the record; the record,
    /// other builds' translations, the images and anything not the layer's stay.
    #[test]
    fn starting_over_keeps_the_record() {
        let base = layout();
        assert_eq!(
            names(base.path(), false),
            [
                "pipelines/host-pipelines.bin",
                "pipelines/host-pipelines.count",
                "pipelines/warm-bad.txt",
                "pipelines/warm-done.txt",
                "shaders/.tmp-12-3",
                "shaders/t-0123456789abcdef",
            ]
        );
    }

    /// Everything: the record, every build's translations and the patched images too; a folder
    /// or file the layer does not write stays, and so does an image folder holding another file.
    #[test]
    fn starting_over_with_everything_takes_only_the_layers_names() {
        let base = layout();
        assert_eq!(
            names(base.path(), true),
            [
                "images/native-1440p-sdr",
                "images/victory-image-0123456789abcdef.dll",
                "pipelines/early-pipelines.txt",
                "pipelines/host-pipelines.bin",
                "pipelines/host-pipelines.count",
                "pipelines/known-pipelines.bin",
                "pipelines/known-shaders.bin",
                "pipelines/static-samplers.txt",
                "pipelines/warm-bad.txt",
                "pipelines/warm-done.txt",
                "shaders/.tmp-12-3",
                "shaders/3f",
                "shaders/t-0123456789abcdef",
                "shaders/t-fedcba9876543210",
            ]
        );
    }
}
