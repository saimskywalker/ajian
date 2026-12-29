# Contributing

Ajian is open source, and changes from outside are welcome. This is how we
work, so that the history stays readable as the project grows.

## How changes land

Every change reaches `main` through a pull request that the maintainer
reviews. Nobody pushes to `main`, the maintainer included.

1. **Start from an issue.** Anything larger than a typo has an issue first
   (see "Issues and the backlog"). Small fixes can go straight to a PR.
2. **Branch from the latest `main`** (in your fork, if you are not a
   maintainer), named `<type>/<short-topic>`:
   `feat/exfat-deleted-entries`, `fix/jpeg-eoi-scan`, `docs/plan`,
   `chore/ci-cache`.
3. **Open the PR early** as a draft if you want eyes on the direction.
4. **One topic per PR.** A PR that needs "and also" in its title is two PRs.
5. **Squash merge.** The PR title becomes the commit on `main`, so it follows
   the commit style below. The branch is deleted on merge.

## Commit and PR titles

Short conventional style, lower case, imperative, no full stop:

```
<type>(<scope>): <what changes>
```

- **Types**: `feat`, `fix`, `perf`, `refactor`, `test`, `docs`, `chore`,
  `ci`, `build`.
- **Scope** (optional) is the crate or area without the `ajian-` prefix:
  `io`, `fs`, `carve`, `formats`, `verify`, `repair`, `session`, `app`,
  `bench`.
- Examples: `feat(fs): read deleted exFAT entries`,
  `fix(carve): stop at the cluster boundary`, `docs: plan sprint 4`.

## Pull request descriptions

Use the template. Write it yourself, plainly: what changes, why, how you
checked it. A reviewer should understand the PR without opening the issue.
Link the issue with `Closes #<n>`. For recovery and repair changes, paste the
benchmark rows that moved.

## Issues and the backlog

The backlog is GitHub Issues. There is no second list.

- **Templates**: bug report, feature request, task. A task is a piece of
  planned work: a goal and a "done when" list.
- **Titles** say the outcome in plain words: "Read deleted entries on
  exFAT", not "exFAT" and not "feat: exfat".
- **Milestones** are the sprints in [docs/PLAN.md](docs/PLAN.md), one per
  sprint ("Sprint 0: Foundations"). A sprint is a block of scope; several
  can be open at once. Every planned issue has one.
- **Labels**, one from each group that applies:

| Group | Labels |
|---|---|
| Kind | `bug`, `feature`, `task`, `docs`, `chore` |
| Area | `area:engine`, `area:app`, `area:bench`, `area:web`, `area:infra` |
| Priority | `p0` (blocks a release), `p1` (this sprint), `p2` (later) |
| State | `needs-triage`, `blocked`, `good first issue` |

- New issues arrive with `needs-triage`. The maintainer sets area, priority
  and milestone, and removes it.
- Assign yourself before you start, so two people do not do the same work.

## Checks

CI runs on every PR, on Windows and Linux: `cargo fmt`, `cargo clippy` with
warnings as errors, `cargo test`, and `cargo deny` for dependency licenses.
macOS is not part of CI. If you have a Mac, run the engine and app tests there
and say so in the PR; otherwise the maintainer does it before merging.
A PR merges only when it is green and reviewed.

## License of contributions

Ajian is under [GPL-3.0-or-later](LICENSE). By opening a pull request you say
that you wrote the change or may pass it on, and that it is published under
the same license. Do not paste code from other projects without naming the
source and its license in the PR.

## Releases

Versions follow semantic versioning and are tagged `v<major>.<minor>.<patch>`
on `main`. Release notes are written for users: what is new, what is fixed,
in plain words.

## What a good change looks like

- A parser or format change comes with a test, and with a fuzz target if it
  reads a new structure.
- A change to recovery or repair shows its effect on the benchmark (`bench/`)
  in the PR description: better, or the same and why it is still worth it.
- A bug fix has a test that fails without the fix.

## Things to be careful with

**Disk data is hostile.** Every byte read from a source may be crafted to
break the parser. No `unwrap`, no unchecked arithmetic on sizes and offsets,
no allocation sized by a value read from disk without a limit. Errors are
values; `unwrap` and `expect` belong in tests only.

**Never write to a source.** Nothing in recovery or repair may open a source
for writing. Writing to devices is only for Lebur Saketi, only through the
broker.

**No unsafe in the core crates.** They are `#![forbid(unsafe_code)]`. OS calls
and FFI live in `ajian-io`, `ajian-devices`, `ajian-ffi`, `ajian-erase`
(Windows only), `ajian-broker` and `ajian-worker`, in small documented
modules.

**Erasing is tested on files the test made.** `ajian-erase` runs only on
files in a fresh temporary folder. Test a refusal through `plan`, which
touches nothing, never through `erase`.

**No C in the engine.** C libraries are linked only into `ajian-worker`,
which runs sandboxed.

**Never attach real disk images to issues.** They contain someone's private
data. Use the scenario generator in `bench/scenarios/` to reproduce a case.
