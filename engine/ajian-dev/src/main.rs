//! Internal tool that drives the engine: recovery on image files, and erasing
//! chosen files and folders.
//!
//! For development, scripts and the benchmark. It is not a product and is
//! never shipped.

use std::ffi::OsString;
use std::ops::ControlFlow;
use std::path::Path;
use std::process::ExitCode;

use ajian_core::restore::{dest_holds_source, restore_into};
use ajian_core::{Flow, Namer, Progress, ScanOptions};
use ajian_erase::{Outcome, shown};
use ajian_io::ImageFile;
use ajian_model::{FoundItem, State};
use ajian_repair::{Limits, Method, SoundReport, repair_file};

const USAGE: &str = "\
usage:
  ajian-dev scan <image>                  count what a scan finds
  ajian-dev list <image>                  one line per file found
  ajian-dev recover <image> <folder>      restore deleted files into a new or empty folder
      --all                               existing files too
  ajian-dev repair <broken> [--reference <good>] -o <new file>
                                          write a playable copy of a cut-off video;
                                          <good> is a healthy one from the same camera
  ajian-dev erase <path>...               show what erasing would do; changes nothing
  ajian-dev erase --confirm <phrase> <path>...
                                          erase for good, with the phrase that was shown";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Some((command, rest)) = args.split_first()
        && command == "erase"
    {
        return finish(erase_command(rest));
    }
    // Only paths to erase have to work with every name there is.
    let Some(words) = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()
    else {
        return finish(Err("an argument is not valid text".to_owned()));
    };
    let outcome = match words.as_slice() {
        ["scan", image] => list(Path::new(image), false),
        ["list", image] => list(Path::new(image), true),
        ["recover", image, folder] => recover(Path::new(image), Path::new(folder), false),
        ["recover", image, folder, "--all"] | ["recover", "--all", image, folder] => {
            recover(Path::new(image), Path::new(folder), true)
        }
        ["repair", broken, "-o", output] => repair(Path::new(broken), None, Path::new(output)),
        ["repair", broken, "--reference", reference, "-o", output] => repair(
            Path::new(broken),
            Some(Path::new(reference)),
            Path::new(output),
        ),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    finish(outcome)
}

fn finish(outcome: Result<(), String>) -> ExitCode {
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
    if summary.volumes.is_empty() {
        eprintln!("filesystem: none recognised");
    }
    for volume in &summary.volumes {
        eprintln!(
            "filesystem: {:?} at byte {}, cluster {} bytes, label {:?}",
            volume.info.kind, volume.range.offset, volume.info.cluster_size, volume.info.label
        );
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
        let (dest, outcome) = restore_into(None, &source, item, folder, &mut namer, &mut |_| {});
        match outcome {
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

/// `erase <path>...` or `erase --confirm <phrase> <path>...`.
fn erase_command(args: &[OsString]) -> Result<(), String> {
    let (phrase, paths) = match args {
        [flag, phrase, paths @ ..] if flag == "--confirm" => (phrase.to_str(), paths),
        paths => (None, paths),
    };
    let is_flag = |path: &OsString| path.as_encoded_bytes().starts_with(b"-");
    if paths.is_empty() || paths.iter().any(is_flag) {
        return Err(USAGE.to_owned());
    }
    let confirmed = args.first().is_some_and(|flag| flag == "--confirm");
    erase(paths, confirmed.then(|| phrase.unwrap_or_default()))
}

/// Shows what erasing `paths` would do, and does it when `phrase` is given
/// and still fits. Fails when anything chosen is left alone.
fn erase(paths: &[OsString], phrase: Option<&str>) -> Result<(), String> {
    let plan = ajian_erase::plan(paths, &ajian_erase::Options::default())
        .map_err(|error| error.to_string())?;
    for skipped in plan.skipped() {
        eprintln!("left alone: {}: {:?}", shown(&skipped.path), skipped.why);
    }
    for warning in plan.warnings() {
        eprintln!(
            "may remain: {:?} ({} files)",
            warning.remains, warning.files
        );
    }
    let mut left = plan.skipped().len();
    if let Some(phrase) = phrase {
        let report = ajian_erase::erase(&plan, phrase, &mut |_| ControlFlow::Continue(()))
            .map_err(|error| error.to_string())?;
        for item in &report.items {
            println!("{:?}\t{}", item.outcome, shown(&item.path));
            let kept = matches!(item.outcome, Outcome::Kept { .. });
            left = left.saturating_add(usize::from(kept));
        }
    } else {
        for item in plan.items() {
            println!("{:?}\t{}\t{}", item.kind, item.size, shown(&item.path));
        }
        eprintln!(
            "{} bytes; nothing was changed. To erase: --confirm \"{}\"",
            plan.total_bytes(),
            plan.phrase()
        );
    }
    if left > 0 {
        return Err(format!("{left} items are left alone"));
    }
    Ok(())
}

fn repair(broken: &Path, reference: Option<&Path>, output: &Path) -> Result<(), String> {
    let mut last = None;
    let report = repair_file(
        broken,
        reference,
        output,
        &Limits::default(),
        &mut |progress| {
            let step = (progress.stage, progress.done >> 30);
            if last != Some(step) {
                last = Some(step);
                eprintln!(
                    "{:?}: {} of {} MiB",
                    progress.stage,
                    progress.done >> 20,
                    progress.total >> 20
                );
            }
            ControlFlow::Continue(())
        },
    )
    .map_err(|error| error.to_string())?;
    println!(
        "index: {}",
        match report.method {
            Method::KeptIndex => "its own, cut to the media that is there",
            Method::Rebuilt => "new, built from the media and the reference",
        }
    );
    if let Some(video) = &report.video {
        println!(
            "video: {} {}x{}, {} frames ({} keyframes), {} ms",
            video.codec,
            video.width,
            video.height,
            video.frames,
            video.keyframes,
            video.duration_ms
        );
    }
    match &report.sound {
        SoundReport::NotRecorded => println!("sound: none recorded"),
        SoundReport::Found {
            codec,
            samples,
            duration_ms,
        } => println!("sound: {codec}, {samples} samples, {duration_ms} ms"),
        SoundReport::NotFound { reason } => println!("sound: NOT FOUND, {reason}"),
    }
    println!(
        "media: {} of {} bytes used; {} skipped in {} damaged places; {} left at the end{}",
        report.used_bytes,
        report.media_bytes,
        report.skipped_bytes,
        report.damaged_places,
        report.tail_bytes,
        if report.last_frame_cut {
            ", where the last frame is cut off"
        } else {
            ""
        }
    );
    if report.stopped_early {
        println!("stopped early: a limit was reached");
    }
    for guess in &report.guesses {
        println!("assumed: {guess}");
    }
    Ok(())
}
