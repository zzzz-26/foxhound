//! `victory warm`: host pipelines made ahead of a run (`known_pipelines`), in
//! processes of their own: a compiler that crashes or hangs costs the
//! pipelines its process was making, which are then made again one by one.
//!
//! AMD's driver keeps what a process compiles where later runs read it only
//! for the first [`known::DRIVER_CACHE_PARTS`] processes of one executable at
//! a time. The warm used to start two thirds of the logical cores' worth of
//! processes (21 on a 32-thread processor), and what the eleventh and later
//! ones made went into caches no run reads. Now it starts at most
//! [`PROCESSES`] (fewer while other processes of this executable run), each
//! making pipelines on several threads, so as many are made at once as
//! before. `VICTORY_WARM_PROCESSES=<n>` sets the number of processes. After
//! ReVIctory 164990664 (zeex64), GPL-3.0-or-later; xcl 49d6b34f3
//! (raylitebull) took the same idea from it.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use victory_hle::known_pipelines as known;

/// Pipelines a process makes before another takes its place: the compiler's
/// and the translations' memory goes with it.
const AT_ONCE: usize = 40;
/// A pipeline that takes longer is taken for one the compiler hangs on.
const LONGEST: Duration = Duration::from_secs(180);

/// As the runs count one that takes long.
const SLOW_MS: f64 = 1000.0;

/// Processes at most by default: of the driver's cache parts, one is left for
/// a run (or another tool) started meanwhile and one is the warm's own.
const PROCESSES: usize = 8;

/// The processes, and the threads in each, for `jobs` pipelines at once while
/// `others` other processes of this executable run: `asked`
/// (`VICTORY_WARM_PROCESSES`), else at most [`PROCESSES`] and no more than
/// the driver's cache parts left (at least one).
fn processes_and_threads(jobs: usize, others: usize, asked: Option<usize>) -> (usize, usize) {
    let jobs = jobs.max(1);
    let processes = asked
        .unwrap_or_else(|| known::DRIVER_CACHE_PARTS.saturating_sub(1 + others).min(PROCESSES))
        .clamp(1, jobs);
    (processes, jobs.div_ceil(processes))
}

/// The keys of `early-pipelines.txt`: each line's first field (the runs
/// write "key run"; older ones the key alone).
fn early_keys(listed: &str) -> HashSet<&str> {
    listed.lines().filter_map(|l| l.split_whitespace().next()).collect()
}

/// A failed worker is enough to omit a recipe from this warm pass. Live
/// compilation uses the stricter fingerprint-scoped `known::bad_under`.
fn warm_bad_under(listed: &str, fingerprint: &str) -> HashSet<String> {
    let mark = format!("fingerprint={fingerprint}");
    listed.lines().filter(|l| l.split_whitespace().last() == Some(mark.as_str()))
        .filter_map(|l| l.split_whitespace().next().map(str::to_owned)).collect()
}

fn folder() -> Result<PathBuf> {
    let cfg = victory_core::Config::load()?;
    Ok(cfg.cache_subdir("shaders")?.with_file_name("pipelines"))
}

/// The folders the game's files are in: `VICTORY_TITLE_EXE`'s (the launcher
/// sets it), else the configured game folder.
fn game_folders() -> Vec<PathBuf> {
    if let Some(exe) = std::env::var_os("VICTORY_TITLE_EXE").map(PathBuf::from) {
        return vec![if exe.is_dir() { exe } else { exe.parent().map(Path::to_path_buf).unwrap_or(exe) }];
    }
    crate::default_paths(Vec::new()).unwrap_or_default()
}

/// The title profile's list of pipelines (its `pipelines` table; the file
/// `VICTORY_PIPELINE_LIST` names in its place): the entries the record lacks
/// are added, their shaders' containers read from the game's own files, so
/// that a first start finds them made as those of earlier runs are (see
/// `known::Seed`). One line says what came of it.
fn seed(dir: &Path) -> Result<()> {
    let list = match std::env::var_os("VICTORY_PIPELINE_LIST") {
        Some(file) => std::fs::read(&file)
            .with_context(|| format!("VICTORY_PIPELINE_LIST {}", Path::new(&file).display()))?,
        None => {
            let Some(profile) = victory_profile::get() else { return Ok(()) };
            if !profile.table_names().contains(&"pipelines") {
                return Ok(());
            }
            profile.table("pipelines").map_err(|e| anyhow::anyhow!("{e}"))?
        }
    };
    let began = Instant::now();
    std::fs::create_dir_all(dir)?;
    let mut seed = known::Seed::open(dir, &list);
    let mut folders = Vec::new();
    if seed.shaders().0 > 0 {
        folders = game_folders();
        'walk: for root in &folders {
            for entry in walkdir::WalkDir::new(root).into_iter().filter_map(Result::ok) {
                if !entry.file_type().is_file()
                    || !crate::translate::may_hold_shaders(entry.path())
                    || entry.metadata().map_or(0, |m| m.len()) > crate::shader::MAX_FILE
                {
                    continue;
                }
                let Ok(data) = std::fs::read(entry.path()) else { continue };
                for source in crate::shader::sources(&data) {
                    let Some(bytes) = source.bytes() else { continue };
                    // A packed record as unpacked, or cut to its header's size;
                    // one stored as is runs on to the end of its file.
                    let whole = matches!(source, crate::shader::Source::Packed(_)).then_some(&bytes[..]);
                    for container in whole.into_iter().chain(crate::shader::exact(&bytes)) {
                        let hash = *blake3::hash(container).as_bytes();
                        if seed.wants(&hash) {
                            seed.add_shader(&hash, container)?;
                        }
                    }
                }
                let (wanted, found) = seed.shaders();
                if found == wanted {
                    break 'walk;
                }
            }
        }
    }
    let (wanted, found) = seed.shaders();
    let s = seed.finish()?;
    let looked = if wanted == 0 {
        String::new()
    } else if folders.is_empty() {
        format!(" (no game folder to read their {wanted} shaders from)")
    } else {
        format!(" ({found} of {wanted} shaders found)")
    };
    let malformed = if s.malformed > 0 { format!(", {} that do not read", s.malformed) } else { String::new() };
    println!(
        "title profile pipelines: {} listed, {} in the record already, {} added, \
         {} without their shaders in the game's files{looked}{malformed}, {:.1} s",
        s.listed,
        s.there,
        s.added,
        s.without_shaders,
        began.elapsed().as_secs_f64()
    );
    Ok(())
}

pub fn run(
    jobs: Option<usize>,
    limit: Option<usize>,
    again: bool,
    used: bool,
    these: Option<String>,
    threads: Option<usize>,
    store: bool,
) -> Result<()> {
    let dir = folder()?;
    // The same title profile as the run (see `title_profile`).
    crate::title_profile::load_configured(&[]);
    if let Some(these) = these {
        return make(&dir, &these, threads.unwrap_or(1));
    }
    if let Err(e) = seed(&dir) {
        println!("title profile pipelines: not added ({e:#})");
    }
    let began = Instant::now();
    victory_hle::known_pipelines::use_translations(dir.with_file_name("shaders"));
    if store {
        return store_pipelines(&dir, jobs, limit, used, began);
    }
    let fingerprint = known::fingerprint();
    let done_file = dir.join("warm-done.txt");
    let bad_file = dir.join("warm-bad.txt");
    let mut offsets = Vec::new();
    let keys = known::keys_with_offsets(&dir, |offset| offsets.push(offset));
    let listed = std::fs::read_to_string(&done_file).unwrap_or_default();
    let mut done: HashSet<&str> = HashSet::new();
    for line in listed.lines() {
        if let Some((of, key)) = line.split_once(' ')
            && of == fingerprint
        {
            done.insert(key);
        }
    }
    let bad = std::fs::read_to_string(&bad_file).unwrap_or_default();
    let bad = warm_bad_under(&bad, &fingerprint);
    let early = std::fs::read_to_string(dir.join("early-pipelines.txt")).unwrap_or_default();
    let early = early_keys(&early);
    // Those earlier runs drew with first, the others in the record's order (a
    // title profile's list puts those its runs drew with first).
    let mut all: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            !key.is_empty() && (again || !done.contains(key)) && !bad.contains(key) && (!used || early.contains(key))
        })
        .collect();
    all.sort_by_key(|&n| (!early.contains(keys[n].as_str()), n));
    all.truncate(limit.unwrap_or(usize::MAX));
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let jobs = jobs.unwrap_or(cores * 2 / 3).max(1);
    let others = known::others_of_this_executable();
    let asked = std::env::var("VICTORY_WARM_PROCESSES").ok().and_then(|v| v.trim().parse::<usize>().ok());
    let (processes, threads) = processes_and_threads(jobs, others, asked);
    if processes + 1 + others > known::DRIVER_CACHE_PARTS {
        println!(
            "warning: {processes} processes with this one and {others} others of this program: past {} at once, AMD's driver keeps what a process compiles where no run reads it",
            known::DRIVER_CACHE_PARTS
        );
    }
    println!(
        "{} pipelines known, {} made before ({fingerprint}), {} bad; {} to make, {processes} processes of {threads} threads ({jobs} at once; {others} other processes of this program)",
        keys.len(),
        done.len(),
        bad.len(),
        all.len()
    );
    // Located entries include a 32-digit key. Bound the child command line
    // on high-core-count systems, including decimal record numbers and offsets.
    let chunks: Vec<&[usize]> = all.chunks(threads.saturating_mul(AT_ONCE).min(256)).collect();
    let next = AtomicUsize::new(0);
    let state = Mutex::new((Vec::<f64>::new(), 0usize, 0usize));
    let done_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&done_file)?);
    // (Read back by the runs: these are made beside the others, not before.)
    let slow_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(dir.join("slow-pipelines.txt"))?);
    let bad_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&bad_file)?);
    let each = |n: usize, ms: f64, there: bool| {
        if ms >= SLOW_MS {
            let _ = writeln!(lock(&slow_out), "\n{} {ms:.0}", keys[n]);
        }
        let mut state = lock(&state);
        state.0.push(ms);
        state.1 += usize::from(!there);
        let count = state.0.len();
        if count.is_multiple_of(1000) {
            println!("{count} of {}, {:.0} s", all.len(), began.elapsed().as_secs_f64());
        }
        drop(state);
        if there {
            let _ = writeln!(lock(&done_out), "{fingerprint} {}", keys[n]);
        }
    };
    let bad_one = |n: usize, why: &str| {
        println!("pipeline {n} {}: {why}", keys[n]);
        // The fingerprint last: a run leaves the pipeline out only under the same one (`library::bad`).
        let _ = writeln!(lock(&bad_out), "{} {why} fingerprint={fingerprint}", keys[n]);
        lock(&state).2 += 1;
    };
    // A process that ends before it begins any pipeline (it cannot start: a
    // DLL, memory) says nothing of the pipelines: tried once more, then the
    // warm stops rather than blame pipeline after pipeline.
    let cannot_start = AtomicBool::new(false);
    std::thread::scope(|s| -> Result<()> {
        let mut workers = Vec::new();
        for _ in 0..processes.min(chunks.len()) {
            workers.push(s.spawn(|| -> Result<()> {
                while !cannot_start.load(Ordering::Relaxed) && let Some(&chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut rest: Vec<usize> = chunk.to_vec();
                    let mut ended_early = 0;
                    while !rest.is_empty() && !cannot_start.load(Ordering::Relaxed) {
                        let (made, begun, ended) = child(&rest, threads, &keys, &offsets, each)?;
                        let Some(why) = ended else { break };
                        rest.retain(|n| !made.contains(n));
                        if begun.is_empty() && made.is_empty() {
                            ended_early += 1;
                            if ended_early >= 2 && !cannot_start.swap(true, Ordering::Relaxed) {
                                println!("warm processes end before they begin a pipeline ({why}): the warm stops; no pipeline is counted bad");
                            }
                            continue;
                        }
                        ended_early = 0;
                        if begun.is_empty() {
                            // Ended between pipelines: none is to blame; the rest again.
                            continue;
                        }
                        // Those it was making: each made again alone, so that only
                        // the one the compiler fails on is counted bad.
                        rest.retain(|n| !begun.contains(n));
                        if let [n] = begun[..] {
                            bad_one(n, &why);
                            continue;
                        }
                        for n in begun {
                            let (made, begun, ended) = child(&[n], 1, &keys, &offsets, each)?;
                            if let Some(why) = ended.filter(|_| !made.contains(&n)) {
                                anyhow::ensure!(begun.contains(&n), "warm worker ended before starting recipe {n}: {why}");
                                bad_one(n, &why);
                            }
                        }
                    }
                }
                Ok(())
            }));
        }
        for worker in workers {
            worker.join().expect("warm controller thread panicked")?;
        }
        Ok(())
    })?;
    anyhow::ensure!(!cannot_start.load(Ordering::Relaxed), "warm workers could not start; no pipeline counted bad");
    let (mut times, refused, crashed) = state.into_inner().unwrap_or_else(|e| e.into_inner());
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times.get((times.len() as f64 * q) as usize).copied().unwrap_or(0.0);
    println!(
        "{} made in {:.0} s ({refused} have no host pipeline, {crashed} ended their process); ms each: median {:.1}, p90 {:.1}, p99 {:.1}, most {:.0}, sum {:.0} s",
        times.len(),
        began.elapsed().as_secs_f64(),
        at(0.5),
        at(0.9),
        at(0.99),
        times.last().copied().unwrap_or(0.0),
        times.iter().sum::<f64>() / 1e3
    );
    Ok(())
}

fn store_pipelines(dir: &Path, jobs: Option<usize>, limit: Option<usize>, used: bool, began: Instant) -> Result<()> {
    let keys = known::keys(dir);
    let early = std::fs::read_to_string(dir.join("early-pipelines.txt")).unwrap_or_default();
    let early: HashSet<&str> = early.lines().filter_map(|line| line.split_whitespace().next()).collect();
    let bad = std::fs::read_to_string(dir.join("warm-bad.txt")).unwrap_or_default();
    let bad = warm_bad_under(&bad, &known::fingerprint());
    // The driver-cache manifest does not prove the native library has an
    // entry. Probe the actual library on every explicit store run.
    let mut selected: Vec<_> = (0..keys.len())
        .filter(|&n| !bad.contains(keys[n].as_str()) && (!used || early.contains(keys[n].as_str())))
        .collect();
    selected.sort_unstable_by_key(|&n| (!early.contains(keys[n].as_str()), &keys[n]));
    selected.truncate(limit.unwrap_or(usize::MAX));
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let jobs = jobs.unwrap_or(cores * 2 / 3).max(1);
    println!("{} pipelines known; {} to check in the host pipeline library, {jobs} workers", keys.len(), selected.len());
    let stats = known::warm_library(dir, &selected, jobs, |done| {
        if done.is_multiple_of(100) || done == selected.len() {
            println!("{done} of {}, {:.0} s", selected.len(), began.elapsed().as_secs_f64());
        }
    })?;
    println!(
        "host library: {} loaded, {} native creates, {} refused loads, {} sampler bypasses, {} pipelines unavailable, {} bytes saved in {:.1} s",
        stats.loaded, stats.created, stats.refused, stats.sampler_bypass, stats.failed, stats.bytes, began.elapsed().as_secs_f64()
    );
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Has a process make `these` on `threads` threads; those it made, those it
/// had begun and not made, and how it ended if not well (when well, every one
/// counts as made).
fn child(
    these: &[usize],
    threads: usize,
    keys: &[String],
    offsets: &[u64],
    mut each: impl FnMut(usize, f64, bool),
) -> Result<(HashSet<usize>, Vec<usize>, Option<String>)> {
    let all = || these.iter().copied().collect::<HashSet<usize>>();
    let list: Vec<String> = these.iter().map(|&n| format!("{n}@{}@{}", offsets[n], keys[n])).collect();
    let spawned = std::env::current_exe().and_then(|exe| {
        use std::os::windows::process::CommandExt;
        const IDLE_PRIORITY_CLASS: u32 = 0x40;
        Command::new(exe)
            .args(["warm", "--threads", &threads.max(1).to_string(), "--these", &list.join(",")])
            // The title's executable and its hash: each child would hash it again.
            .envs(crate::title_profile::child_env())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(IDLE_PRIORITY_CLASS)
            .spawn()
    });
    let mut process = spawned.context("starting pipeline warm worker")?;
    let out = process.stdout.take().context("reading pipeline warm worker output")?;
    let process = Mutex::new(process);
    let (heard, over) = (Mutex::new(Instant::now()), AtomicBool::new(false));
    let hung = AtomicBool::new(false);
    let mut made = HashSet::new();
    // In the order begun, without those made since.
    let mut begun: Vec<usize> = Vec::new();
    std::thread::scope(|s| {
        let watchdog = s.spawn(|| {
            loop {
                std::thread::park_timeout(Duration::from_millis(500));
                if over.load(Ordering::Acquire) {
                    return;
                }
                if lock(&heard).elapsed() > LONGEST {
                    hung.store(true, Ordering::Relaxed);
                    let _ = lock(&process).kill();
                    return;
                }
            }
        });
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            *lock(&heard) = Instant::now();
            let mut words = line.split(' ');
            match words.next() {
                Some("at") => {
                    if let Some(Ok(n)) = words.next().map(str::parse::<usize>) {
                        begun.push(n);
                    }
                }
                Some("made") => {
                    if let (Some(n), Some(ms), Some(there)) = (words.next(), words.next(), words.next())
                        && let (Ok(n), Ok(ms)) = (n.parse::<usize>(), ms.parse())
                    {
                        begun.retain(|&b| b != n);
                        made.insert(n);
                        each(n, ms, there == "1");
                    }
                }
                _ => {}
            }
        }
        over.store(true, Ordering::Release);
        watchdog.thread().unpark();
    });
    let status = lock(&process).wait();
    let well = status.as_ref().is_ok_and(|s| s.success());
    if well {
        anyhow::ensure!(made == all(), "warm worker exited before reporting every requested recipe");
        return Ok((made, Vec::new(), None));
    }
    let why = if hung.load(Ordering::Relaxed) {
        format!("hung for {} s", LONGEST.as_secs())
    } else {
        status.map_or_else(|e| e.to_string(), |s| format!("{s}"))
    };
    Ok((made, begun, Some(why)))
}

/// What such a process does: `these` on `threads` threads, each with every
/// `threads`-th of them (a line a pipeline begun and made, whole lines).
fn make(dir: &Path, these: &str, threads: usize) -> Result<()> {
    let mut numbers = Vec::new();
    let mut locations = Vec::new();
    for entry in these.split(',') {
        let (number, position) = entry.split_once('@').map_or((entry, None), |(n, pos)| (n, Some(pos)));
        let number = number.parse().context("--these record number")?;
        numbers.push(number);
        if let Some(position) = position {
            let (offset, key) = position.split_once('@').context("--these offset and key")?;
            locations.push(known::RecipeLocation {
                number,
                offset: offset.parse().context("--these file offset")?,
                key: u128::from_str_radix(key, 16).context("--these recipe key")?,
            });
        }
    }
    anyhow::ensure!(locations.is_empty() || locations.len() == numbers.len(), "--these mixes indexed and unindexed records");
    let cfg = victory_core::Config::load()?;
    victory_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
    let out = Mutex::new(std::io::stdout());
    known::make_located(dir, &numbers, &locations, threads, |n, came| {
        let mut out = lock(&out);
        let told = match came {
            None => writeln!(out, "at {n}"),
            Some((ms, there)) => writeln!(out, "made {n} {ms:.2} {}", u8::from(there)),
        };
        if told.and_then(|()| out.flush()).is_err() {
            // Whoever asked is gone.
            std::process::exit(1);
        }
    });
    // Without what a run's end does (nothing to save, the host's threads).
    let _ = lock(&out).flush();
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::{early_keys, processes_and_threads};

    /// Lines of "key run" and of a key alone both give the key.
    #[test]
    fn early_pipelines_are_keyed_by_the_first_field() {
        let keys = early_keys("aa11 7\nbb22\n\ncc33 12  \n");
        assert_eq!(keys.len(), 3);
        assert!(keys.contains("aa11") && keys.contains("bb22") && keys.contains("cc33"));
    }

    /// At most eight processes, fewer while others of this program run, as many
    /// at once as asked; `VICTORY_WARM_PROCESSES` wins.
    #[test]
    fn processes_keep_to_the_drivers_cache_parts() {
        assert_eq!(processes_and_threads(21, 0, None), (8, 3));
        assert_eq!(processes_and_threads(21, 3, None), (6, 4));
        assert_eq!(processes_and_threads(21, 12, None), (1, 21));
        assert_eq!(processes_and_threads(4, 0, None), (4, 1));
        assert_eq!(processes_and_threads(21, 0, Some(21)), (21, 1));
        assert_eq!(processes_and_threads(0, 0, None), (1, 1));
    }
}
