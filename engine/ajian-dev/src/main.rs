//! Internal tool that drives the engine: recovery on image files, and erasing
//! chosen files and folders.
//!
//! For development, scripts and the benchmark. It is not a product and is
//! never shipped.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ajian_core::restore::{dest_holds_source, restore};
use ajian_core::{Flow, Namer, Progress, ScanOptions};
use ajian_erase::{Obstacle, Outcome};
use ajian_io::ImageFile;
use ajian_model::{FoundItem, State};

const USAGE: &str = "\
usage:
  ajian-dev scan <image>                  count what a scan finds
  ajian-dev list <image>                  one line per file found
  ajian-dev recover <image> <folder>      restore deleted files into a new or empty folder
      --all                               existing files too
  ajian-dev erase <path>...               show what erasing would do; changes nothing
  ajian-dev erase --confirm <phrase> <path>...
                                          erase for good, with the phrase that was shown";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let outcome = match words.as_slice() {
        ["scan", image] => list(Path::new(image), false),
        ["list", image] => list(Path::new(image), true),
        ["recover", image, folder] => recover(Path::new(image), Path::new(folder), false),
        ["recover", image, folder, "--all"] | ["recover", "--all", image, folder] => {
            recover(Path::new(image), Path::new(folder), true)
        }
        ["erase", "--confirm", phrase, paths @ ..] if !paths.is_empty() => {
            erase(paths, Some(phrase))
        }
        ["erase", first, rest @ ..] if ![*first].iter().chain(rest).any(|p| p.starts_with('-')) => {
            erase(words.get(1..).unwrap_or_default(), None)
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("ajian-dev: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Scans `image` and returns everything found.
fn found_in(image: &Path) -> Result<(ImageFile, Vec<FoundItem>), String> {
    let source = ImageFile::open(image).map_err(|error| error.to_string())?;
    let mut items = Vec::new();
    let mut last_shown = 0u64;
    let mut progress = |progress: Progress| {
        // One line for every gibibyte, so long scans show they are alive.
        if progress.scanned.saturating_sub(last_shown) >= 1 << 30 {
            last_shown = progress.scanned;
            eprintln!(
                "deep scan: {} of {} MiB",
                progress.scanned >> 20,
                progress.total >> 20
            );
        }
        Flow::Continue
    };
    let summary = ajian_core::scan(
        &source,
        ScanOptions::default(),
        &mut progress,
        &mut |item| {
            items.push(item);
        },
    )
    .map_err(|error| error.to_string())?;
    if let Some(deep) = &summary.deep {
        eprintln!(
            "deep scan: {} whole, {} reassembled, {} cut off, {} read errors",
            deep.files_whole, deep.files_reassembled, deep.files_truncated, deep.read_errors
        );
    }
    match &summary.volume {
        Some(volume) => eprintln!(
            "filesystem: {:?}, cluster {} bytes, label {:?}",
            volume.kind, volume.cluster_size, volume.label
        ),
        None => eprintln!("filesystem: none recognised"),
    }
    Ok((source, items))
}

fn list(image: &Path, lines: bool) -> Result<(), String> {
    let (_, items) = found_in(image)?;
    if lines {
        for item in &items {
            let name = item.name.as_ref().map_or("", |name| name.value.as_str());
            let folder = item
                .folder
                .as_ref()
                .map_or("", |folder| folder.value.as_str());
            let modified = item.modified.as_ref().map_or(0, |time| time.value);
            println!(
                "{:?}\t{:?}\t{:?}\t{}\t{}\t{}\t{}\t{}",
                item.state,
                item.origin,
                item.kind,
                item.size,
                modified,
                if item.extents_certain {
                    "certain"
                } else {
                    "guess"
                },
                folder,
                name
            );
        }
    }
    let deleted = items
        .iter()
        .filter(|item| item.state == State::Deleted)
        .count();
    eprintln!("{} files found, {deleted} of them deleted", items.len());
    Ok(())
}

fn recover(image: &Path, folder: &Path, all: bool) -> Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    if dest_holds_source(image, folder) {
        return Err("the destination holds the image; choose another folder".to_owned());
    }
    let (source, items) = found_in(image)?;
    let mut namer = Namer::new();
    let (mut saved, mut failed) = (0u64, 0u64);
    for item in items
        .iter()
        .filter(|item| all || item.state == State::Deleted)
    {
        let dest: PathBuf = folder.join(namer.path_for(item));
        match restore(&source, item, &dest) {
            Ok(_) => saved = saved.saturating_add(1),
            Err(error) => {
                failed = failed.saturating_add(1);
                eprintln!("skipped {}: {error}", dest.display());
            }
        }
    }
    eprintln!("{saved} files restored, {failed} skipped");
    Ok(())
}

/// Shows what erasing `paths` would do, and does it when `phrase` is given
/// and still fits.
fn erase(paths: &[&str], phrase: Option<&str>) -> Result<(), String> {
    let plan = ajian_erase::plan(paths, &ajian_erase::Options::default())
        .map_err(|error| error.to_string())?;
    for skipped in plan.skipped() {
        eprintln!("left alone: {}: {:?}", skipped.path.display(), skipped.why);
    }
    for warning in plan.warnings() {
        eprintln!(
            "may remain: {:?} ({} files)",
            warning.remains, warning.files
        );
    }
    let Some(phrase) = phrase else {
        for item in plan.items() {
            println!("{:?}\t{}\t{}", item.kind, item.size, item.path.display());
        }
        eprintln!(
            "{} bytes; nothing was changed. To erase: --confirm \"{}\"",
            plan.total_bytes(),
            plan.phrase()
        );
        return Ok(());
    };
    let report = ajian_erase::erase(&plan, phrase, &mut |_| ControlFlow::Continue(()))
        .map_err(|error| error.to_string())?;
    let mut kept = 0u64;
    for item in &report.items {
        println!("{:?}\t{}", item.outcome, item.path.display());
        // A folder that stays because of something in it is not a failure of
        // its own.
        let failed =
            matches!(&item.outcome, Outcome::Kept { why, .. } if *why != Obstacle::FolderNotEmpty);
        kept = kept.saturating_add(u64::from(failed));
    }
    if kept > 0 {
        return Err(format!("{kept} items could not be erased"));
    }
    Ok(())
}
