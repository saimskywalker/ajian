//! Lebur Saketi through the library: plan, look, confirm, erase, stop. Only
//! files made here, each test in a fresh temporary folder, are ever erased.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// A new folder of its own for one test, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "ajian-ffi-erase-{name}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // Fails when it exists, so it is ours and new.
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("app")).unwrap();
        Self(fs::canonicalize(path).unwrap())
    }

    fn at(&self, path: &str) -> PathBuf {
        self.0.join(path)
    }

    /// Plans `paths` and waits for the plan.
    fn plan(&self, paths: &[PathBuf]) -> Value {
        let request = json!({"method": "erase_plan", "paths": paths, "app_data": [self.at("app")]});
        let job = ok(&request)["job"].clone();
        let state = wait(&job, "planning");
        assert_eq!(state["phase"], "planned", "{state}");
        job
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

fn error(request: &Value) -> String {
    let answer = answer(request);
    answer["error"]
        .as_str()
        .unwrap_or_else(|| panic!("{request}: {answer}"))
        .to_owned()
}

fn poll(job: &Value) -> Value {
    ok(&json!({"method": "erase_poll", "job": job}))
}

/// Polls until the job is no longer in `phase`.
fn wait(job: &Value, phase: &str) -> Value {
    let since = Instant::now();
    loop {
        let state = poll(job);
        if state["phase"] != phase {
            return state;
        }
        assert!(since.elapsed() < Duration::from_secs(60), "{state}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn start(job: &Value, confirmation: &Value) {
    ok(&json!({"method": "erase_start", "job": job, "confirmation": confirmation}));
}

fn page(job: &Value, part: &str) -> Vec<Value> {
    let request =
        json!({"method": "erase_page", "job": job, "part": part, "offset": 0, "limit": 100});
    ok(&request)["items"].as_array().unwrap().clone()
}

fn path_of(path: &Path) -> Value {
    json!(ajian_erase::shown(path))
}

#[test]
fn a_plan_is_shown_confirmed_and_reported() {
    let dir = TempDir::new("round");
    fs::create_dir(dir.at("chosen")).unwrap();
    fs::write(dir.at("chosen/a.txt"), b"secret").unwrap();
    fs::write(dir.at("chosen/b.txt"), b"twice").unwrap();
    fs::hard_link(dir.at("chosen/b.txt"), dir.at("other name.txt")).unwrap();
    fs::write(dir.at("bystander.txt"), b"mine").unwrap();
    let job = dir.plan(&[dir.at("chosen"), dir.at("app"), dir.at("nowhere")]);

    let plan = poll(&job)["plan"].clone();
    assert_eq!(plan["items"], 2, "{plan}");
    assert_eq!(plan["files"], 1);
    assert_eq!(plan["folders"], 1);
    assert_eq!(plan["bytes"], 6);
    assert_eq!(plan["skipped"], 3);
    let planned = page(&job, "planned");
    assert_eq!(planned[0]["path"], path_of(&dir.at("chosen")));
    assert_eq!(planned[0]["kind"], "folder");
    assert_eq!(planned[1]["path"], path_of(&dir.at("chosen/a.txt")));
    let skipped = page(&job, "skipped");
    let why = |name: &str| {
        let row = skipped
            .iter()
            .find(|row| row["path"].as_str().unwrap().ends_with(name));
        row.unwrap_or_else(|| panic!("{name}: {skipped:?}"))["why"].clone()
    };
    assert_eq!(why("b.txt")["code"], "hard_linked");
    assert_eq!(why("b.txt")["names"], 2);
    assert_eq!(why("app")["code"], "app_data");
    assert_eq!(why("nowhere")["code"], "missing");
    let next =
        json!({"method": "erase_page", "job": job, "part": "planned", "offset": 1, "limit": 1});
    assert_eq!(ok(&next)["items"], json!([planned[1]]));
    // Nothing happened yet, so there is no result.
    let early =
        json!({"method": "erase_page", "job": job, "part": "result", "offset": 0, "limit": 1});
    assert!(error(&early).contains("no result"));

    // Something new in the folder was not in the plan, so it stays.
    fs::write(dir.at("chosen/new.txt"), b"later").unwrap();
    start(&job, &plan["phrase"]);
    let state = wait(&job, "erasing");
    assert_eq!(state["phase"], "done", "{state}");
    assert!(!dir.at("chosen/a.txt").exists());
    for (path, contents) in [
        ("chosen/b.txt", "twice"),
        ("other name.txt", "twice"),
        ("chosen/new.txt", "later"),
        ("bystander.txt", "mine"),
    ] {
        assert_eq!(fs::read_to_string(dir.at(path)).unwrap(), contents);
    }

    let sum = &state["result"];
    let gone = ["overwritten", "may_remain", "deleted_only"]
        .iter()
        .map(|count| sum[count].as_u64().unwrap())
        .sum::<u64>();
    assert_eq!(gone, 1, "{sum}");
    assert_eq!(sum["kept"], 1);
    assert_eq!(sum["contents_lost"], 0);
    assert_eq!(sum["stopped"], false);
    let kept = page(&job, "kept");
    assert_eq!(kept[0]["path"], path_of(&dir.at("chosen")));
    assert_eq!(kept[0]["why"]["code"], "folder_not_empty");
    let result = page(&job, "result");
    assert_eq!(result.len(), 2);
    // An item that may remain says why.
    let file = &result[0];
    assert_eq!(
        file["outcome"] == "may_remain",
        !file["remains"].as_array().unwrap().is_empty()
    );

    // A plan is used once.
    let again = json!({"method": "erase_start", "job": job, "confirmation": plan["phrase"]});
    assert!(error(&again).contains("no plan"));
    ok(&json!({"method": "job_close", "job": job}));
    assert!(error(&json!({"method": "erase_poll", "job": job})).contains("no erase"));
}

#[test]
fn nothing_is_erased_without_the_phrase_of_this_plan() {
    let dir = TempDir::new("phrase");
    fs::write(dir.at("a.txt"), b"first").unwrap();
    fs::write(dir.at("b.txt"), b"second").unwrap();
    let job = dir.plan(&[dir.at("a.txt")]);
    let other = dir.plan(&[dir.at("b.txt")]);
    let phrase = poll(&job)["plan"]["phrase"].clone();
    let lower = json!(phrase.as_str().unwrap().to_lowercase());
    for wrong in [
        &json!(""),
        &json!("LEBUR 1"),
        &lower,
        &poll(&other)["plan"]["phrase"],
    ] {
        start(&job, wrong);
        let state = wait(&job, "erasing");
        assert_eq!(state["phase"], "planned", "{state}");
        assert_eq!(state["refused"], true);
        assert_eq!(state["items_done"], 0);
    }
    assert_eq!(fs::read(dir.at("a.txt")).unwrap(), b"first");
    // Still good for the right one.
    start(&job, &phrase);
    assert_eq!(wait(&job, "erasing")["phase"], "done");
    assert!(!dir.at("a.txt").exists());
    assert_eq!(fs::read(dir.at("b.txt")).unwrap(), b"second");
}

#[test]
fn a_file_that_changed_after_the_plan_is_left_alone() {
    let dir = TempDir::new("changed");
    fs::write(dir.at("a.txt"), b"before").unwrap();
    let job = dir.plan(&[dir.at("a.txt")]);
    fs::write(dir.at("a.txt"), b"after, and longer").unwrap();
    start(&job, &poll(&job)["plan"]["phrase"]);
    assert_eq!(wait(&job, "erasing")["result"]["kept"], 1);
    assert_eq!(page(&job, "kept")[0]["why"]["code"], "changed");
    assert_eq!(fs::read(dir.at("a.txt")).unwrap(), b"after, and longer");
}

#[test]
fn a_stop_leaves_the_rest_and_says_what_was_damaged() {
    const SIZE: usize = 64 << 20;
    let dir = TempDir::new("stop");
    let files = ["1.bin", "2.bin", "3.bin"].map(|name| dir.at(name));
    for file in &files {
        fs::write(file, vec![7u8; SIZE]).unwrap();
    }
    let job = dir.plan(&files);
    let phrase = poll(&job)["plan"]["phrase"].clone();
    start(&job, &phrase);
    while poll(&job)["bytes_done"] == 0 {
        std::thread::yield_now();
    }
    ok(&json!({"method": "erase_stop", "job": job}));
    let state = wait(&job, "erasing");
    assert_eq!(state["phase"], "done", "{state}");
    assert_eq!(state["result"]["stopped"], true, "{state}");
    assert_eq!(state["result"]["untouched"], false, "{state}");
    let last = page(&job, "kept").pop().unwrap();
    assert_eq!(last["why"]["code"], "stopped");
    assert_eq!(last["contents_lost"], false);
    assert_eq!(fs::read(&files[2]).unwrap(), vec![7u8; SIZE]);
    // Every planned file has an answer, and what is said to be there is.
    for row in page(&job, "result") {
        let there = Path::new(row["path"].as_str().unwrap()).exists();
        assert_eq!(there, row["outcome"] == "kept", "{row}");
    }
}

#[test]
fn a_stop_before_the_start_erases_nothing() {
    let dir = TempDir::new("early");
    fs::write(dir.at("a.txt"), b"mine").unwrap();
    fs::write(dir.at("b.txt"), b"mine too").unwrap();
    let job = dir.plan(&[dir.at("a.txt"), dir.at("b.txt")]);
    ok(&json!({"method": "erase_stop", "job": job}));
    start(&job, &poll(&job)["plan"]["phrase"]);
    let state = wait(&job, "erasing");
    assert_eq!(state["phase"], "done", "{state}");
    assert_eq!(state["result"]["stopped"], true);
    assert_eq!(state["result"]["untouched"], true);
    assert_eq!(state["result"]["kept"], 2);
    assert_eq!(state["bytes_done"], 0);
    assert_eq!(fs::read(dir.at("a.txt")).unwrap(), b"mine");
    assert_eq!(fs::read(dir.at("b.txt")).unwrap(), b"mine too");
}

#[test]
fn requests_that_could_not_be_safe_are_refused() {
    let dir = TempDir::new("bad");
    let paths = [dir.at("app")];
    fs::write(dir.at("file"), b"x").unwrap();
    for request in [
        json!({"method": "erase_plan", "paths": paths}),
        json!({"method": "erase_plan", "paths": paths, "app_data": []}),
        json!({"method": "erase_plan", "paths": paths, "app_data": ["app"]}),
        json!({"method": "erase_plan", "paths": ["app"], "app_data": paths}),
        json!({"method": "erase_plan", "paths": paths, "app_data": [dir.at("not there")]}),
        json!({"method": "erase_plan", "paths": paths, "app_data": [dir.at("file")]}),
        json!({"method": "erase_start", "job": 987_654_321, "confirmation": ""}),
        json!({"method": "erase_stop", "job": 987_654_321}),
    ] {
        error(&request);
    }
}

#[cfg(unix)]
#[test]
fn a_name_cannot_pass_for_another() {
    let dir = TempDir::new("name");
    fs::write(dir.at("a\u{202E}gpj.exe\n"), b"x").unwrap();
    let job = dir.plan(&[dir.at("a\u{202E}gpj.exe\n")]);
    let path = page(&job, "planned")[0]["path"].clone();
    assert!(
        path.as_str().unwrap().ends_with(r"a\u{202e}gpj.exe\u{a}"),
        "{path}"
    );
}

#[test]
fn a_chosen_path_is_written_like_a_planned_one() {
    let request = json!({"method": "erase_paths", "paths": ["/a/b", "/a\u{200B}b"]});
    assert_eq!(ok(&request), json!(["/a/b", r"/a\u{200b}b"]));
}
