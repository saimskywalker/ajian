//! Rawa Rontek through the library: start, watch, stop, and what comes back.
//! Every recording is made here, in a fresh temporary folder.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[path = "../../ajian-repair/tests/made/mod.rs"]
mod made;
use made::{Audio, Codec, Made, SPEC, Spec, make};

/// A new folder of its own for one test, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("ajian-ffi-repair-{name}-{}", std::process::id()));
        // Fails when it exists, so it is ours and new.
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, data).unwrap();
        path
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn answer(request: &Value) -> Value {
    serde_json::from_str(&ajian_ffi::call(&request.to_string())).unwrap()
}

fn ok(request: &Value) -> Value {
    let mut answer = answer(request);
    assert!(answer.get("ok").is_some(), "{request}: {answer}");
    answer["ok"].take()
}

fn start(broken: &Path, reference: Option<&Path>, output: &Path) -> Value {
    let request = json!({"method": "repair_start", "broken": broken,
        "reference": reference, "output": output});
    ok(&request)["job"].clone()
}

/// Polls until the job is over.
fn wait(job: &Value) -> Value {
    let since = Instant::now();
    loop {
        let state = ok(&json!({"method": "repair_poll", "job": job}));
        if state["phase"] != "running" {
            return state;
        }
        assert!(since.elapsed() < Duration::from_secs(60), "{state}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The name of the failure of a repair.
fn failure(broken: &Path, reference: Option<&Path>, output: &Path) -> String {
    let state = wait(&start(broken, reference, output));
    assert_eq!(state["phase"], "failed", "{state}");
    assert_eq!(state["report"], Value::Null);
    state["failure"]["code"].as_str().unwrap().to_owned()
}

/// A recording and a healthy one of the same camera.
fn pair() -> (Made, Made) {
    let seed = SPEC.seed + 1;
    (make(&SPEC), make(&Spec { seed, ..SPEC }))
}

#[test]
fn a_video_is_repaired_into_a_new_file_and_nothing_else_changes() {
    let dir = TempDir::new("round");
    let (made, good) = pair();
    let headless = made.headless();
    let broken = dir.file("broken.mp4", &headless);
    let reference = dir.file("good.mp4", &good.data);
    // Reading is all that is needed.
    for path in [&broken, &reference] {
        let mut rights = fs::metadata(path).unwrap().permissions();
        rights.set_readonly(true);
        fs::set_permissions(path, rights).unwrap();
    }
    let before = [&broken, &reference].map(|path| fs::metadata(path).unwrap().modified().unwrap());
    let output = dir.0.join("new.mp4");

    let job = start(&broken, Some(&reference), &output);
    let state = wait(&job);
    assert_eq!(state["phase"], "done", "{state}");
    assert_eq!(state["stage"], "checking");
    assert_eq!(state["stopping"], false);
    assert_eq!(state["failure"], Value::Null);
    let report = &state["report"];
    assert_eq!(report["rebuilt"], true);
    assert_eq!(
        report["video"],
        json!({"duration_ms": 2000, "width": 1920, "height": 1088})
    );
    assert_eq!(report["sound"]["state"], "found");
    assert_eq!(report["used_bytes"], report["media_bytes"]);
    assert_eq!(report["damaged_places"], 0);
    let guesses = report["guesses"].as_array().unwrap();
    assert!(guesses.contains(&json!("constant_frame_rate")));
    assert!(guesses.contains(&json!("settings_not_confirmed")));
    assert_eq!(report["output_bytes"], fs::metadata(&output).unwrap().len());

    // A stop after the end changes nothing.
    ok(&json!({"method": "repair_stop", "job": job}));
    let state = ok(&json!({"method": "repair_poll", "job": job}));
    assert_eq!(
        (&state["phase"], &state["stopping"]),
        (&json!("done"), &json!(false))
    );
    ok(&json!({"method": "job_close", "job": job}));
    let gone = answer(&json!({"method": "repair_poll", "job": job}));
    assert!(gone["error"].as_str().unwrap().contains("no repair"));

    assert!(fs::read(&broken).unwrap() == headless);
    assert!(fs::read(&reference).unwrap() == good.data);
    let after = [&broken, &reference].map(|path| fs::metadata(path).unwrap().modified().unwrap());
    assert_eq!(before, after);
    assert_eq!(dir.names(), ["broken.mp4", "good.mp4", "new.mp4"]);
}

#[test]
fn nothing_that_exists_is_written_to() {
    let dir = TempDir::new("exists");
    let (made, good) = pair();
    let headless = made.headless();
    let broken = dir.file("broken.mp4", &headless);
    let reference = dir.file("good.mp4", &good.data);
    let other = dir.file("other.mp4", b"mine");
    for taken in [
        &other,
        &broken,
        &reference,
        &dir.0.join(".").join("broken.mp4"),
    ] {
        assert_eq!(
            failure(&broken, Some(&reference), taken),
            "output_exists",
            "{taken:?}"
        );
    }
    assert!(fs::read(&broken).unwrap() == headless);
    assert!(fs::read(&reference).unwrap() == good.data);
    assert_eq!(fs::read(&other).unwrap(), b"mine");
    assert_eq!(dir.names(), ["broken.mp4", "good.mp4", "other.mp4"]);
}

#[test]
fn a_stop_or_a_close_leaves_no_file() {
    let dir = TempDir::new("stop");
    let spec = Spec {
        frames: 3000,
        ..SPEC
    };
    let broken = dir.file("broken.mp4", &make(&spec).headless());
    let reference = dir.file("good.mp4", &make(&Spec { seed: 2, ..SPEC }).data);
    let output = dir.0.join("new.mp4");
    let job = start(&broken, Some(&reference), &output);
    ok(&json!({"method": "repair_stop", "job": job}));
    let state = wait(&job);
    assert_eq!(state["failure"]["code"], "cancelled", "{state}");
    assert_eq!(state["stopping"], false);
    assert_eq!(dir.names(), ["broken.mp4", "good.mp4"]);

    // Closed while it runs, nobody can ask any more, and nothing appears.
    let job = start(&broken, Some(&reference), &output);
    ok(&json!({"method": "job_close", "job": job}));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(dir.names(), ["broken.mp4", "good.mp4"]);
}

#[test]
fn what_cannot_be_repaired_is_told_apart() {
    let dir = TempDir::new("errors");
    let (made, good) = pair();
    let broken = dir.file("broken.mp4", &made.headless());
    let whole = dir.file("whole.mp4", &made.data);
    let reference = dir.file("good.mp4", &good.data);
    let hevc = Spec {
        codec: Codec::Hevc,
        ..SPEC
    };
    let hevc = dir.file("hevc.mp4", &make(&hevc).headless());
    let empty = dir.file("empty.mp4", &made.cut(4));
    // Its index is whole, and nobody can tell about its sound.
    let unknown = Spec {
        audio: Audio::Opus,
        ..SPEC
    };
    let unknown = dir.file("unknown.mp4", &make(&unknown).data);
    let output = dir.0.join("new.mp4");
    let names = dir.names();
    let good = Some(reference.as_path());
    for (broken, reference, output, code) in [
        (&whole, None, &output, "nothing_to_repair"),
        (&broken, None, &output, "reference_needed"),
        (
            &broken,
            Some(broken.as_path()),
            &output,
            "unusable_reference",
        ),
        (&hevc, good, &output, "reference_mismatch"),
        (&empty, good, &output, "no_video"),
        (&unknown, None, &output, "unsupported"),
        (&dir.0.join("nowhere.mp4"), None, &output, "read"),
        (&broken, good, &dir.0.join("nowhere/new.mp4"), "write"),
    ] {
        assert_eq!(failure(broken, reference, output), code);
    }
    assert_eq!(dir.names(), names);
}

#[test]
fn a_path_that_is_not_complete_starts_nothing() {
    let full = std::env::temp_dir().join("a.mp4");
    for (broken, reference, output) in [
        (Path::new("a.mp4"), None, full.as_path()),
        (&full, Some(Path::new("a.mp4")), &full),
        (&full, None, Path::new("a.mp4")),
    ] {
        let request = json!({"method": "repair_start", "broken": broken,
            "reference": reference, "output": output});
        let answer = answer(&request);
        assert_eq!(answer["error"], "a path is not complete", "{answer}");
    }
}

#[cfg(unix)]
#[test]
fn a_pipe_with_the_name_of_a_video_is_refused() {
    let dir = TempDir::new("pipe");
    let (made, _) = pair();
    let broken = dir.file("broken.mp4", &made.headless());
    let pipe = dir.0.join("pipe.mp4");
    let link = dir.0.join("link.mp4");
    let run = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(run.unwrap().success());
    std::os::unix::fs::symlink(&pipe, &link).unwrap();
    let output = dir.0.join("new.mp4");
    for (broken, reference) in [
        (&pipe, None),
        (&link, None),
        (&dir.0, None),
        (&broken, Some(pipe.as_path())),
    ] {
        assert_eq!(failure(broken, reference, &output), "read", "{broken:?}");
    }
    assert!(!output.exists());
}
