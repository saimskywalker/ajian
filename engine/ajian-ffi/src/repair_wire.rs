//! The JSON of a repair. Every doubt and every error of the engine has a name
//! here; one that is newer than these lists is passed on as `other`.

use std::io::ErrorKind;

use ajian_repair::{Error, Guess, Method, Report, SoundReport, Stage};
use serde::Serialize;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    #[default]
    Running,
    /// The new file is there.
    Done,
    /// There is no new file.
    Failed,
}

/// The state of a repair, as the app polls it.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct RepairState {
    pub(crate) phase: Phase,
    pub(crate) stage: &'static str,
    /// Bytes of the current stage.
    pub(crate) done: u64,
    pub(crate) total: u64,
    /// Told to stop, and not there yet.
    pub(crate) stopping: bool,
    pub(crate) report: Option<Summary>,
    pub(crate) failure: Option<Failure>,
}

impl Default for RepairState {
    fn default() -> Self {
        Self {
            phase: Phase::default(),
            stage: stage_name(Stage::Reading),
            done: 0,
            total: 0,
            stopping: false,
            report: None,
            failure: None,
        }
    }
}

pub(crate) const fn stage_name(stage: Stage) -> &'static str {
    match stage {
        Stage::Reading => "reading",
        Stage::Writing => "writing",
        Stage::Checking => "checking",
    }
}

/// Why there is no new file.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Failure {
    code: &'static str,
    /// The engine's own words, for the log. Without paths: they are private,
    /// and a name may be made to fake a line of the log.
    detail: Option<String>,
}

impl Failure {
    /// One of the videos is no ordinary file.
    pub(crate) fn not_a_file() -> Self {
        Self {
            code: "read",
            detail: Some("not an ordinary file".to_owned()),
        }
    }

    /// The engine failed in a way it does not foresee, so an unfinished file
    /// may be left.
    pub(crate) const fn unexpected() -> Self {
        Self {
            code: "unexpected",
            detail: None,
        }
    }
}

impl From<&Error> for Failure {
    fn from(error: &Error) -> Self {
        let code = match error {
            Error::NothingToRepair => "nothing_to_repair",
            Error::ReferenceNeeded => "reference_needed",
            Error::UnusableReference(_) => "unusable_reference",
            Error::ReferenceMismatch(_) => "reference_mismatch",
            Error::NoVideo => "no_video",
            Error::Unsupported(_) => "unsupported",
            Error::CheckFailed(_) => "check_failed",
            Error::Cancelled => "cancelled",
            Error::OutputExists(_) => "output_exists",
            Error::Read(_) => "read",
            Error::Write(error) => match error.kind() {
                ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "write_full",
                ErrorKind::FileTooLarge => "write_too_large",
                ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => "write_denied",
                _ => "write",
            },
            _ => "other",
        };
        let detail = match error {
            Error::OutputExists(_) => "the output already exists".to_owned(),
            Error::Read(ajian_io::Error::Open { source, .. }) => {
                format!("cannot open a video: {source}")
            }
            error => error.to_string(),
        };
        Self {
            code,
            detail: Some(detail),
        }
    }
}

/// What a repair found and did.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Summary {
    /// Whether the index is new, made after the reference. Otherwise it is
    /// the recording's own, cut to what is there.
    rebuilt: bool,
    video: Option<Video>,
    sound: Sound,
    media_bytes: u64,
    used_bytes: u64,
    damaged_places: u64,
    last_frame_cut: bool,
    stopped_early: bool,
    guesses: Vec<&'static str>,
    output_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
struct Video {
    duration_ms: u64,
    width: u32,
    height: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Sound {
    NotRecorded,
    Found {
        duration_ms: u64,
    },
    NotFound {
        /// The engine's own words, for the log.
        detail: String,
    },
}

impl Summary {
    pub(crate) fn of(report: &Report) -> Self {
        Self {
            rebuilt: report.method == Method::Rebuilt,
            video: report.video.as_ref().map(|video| Video {
                duration_ms: video.duration_ms,
                width: video.width,
                height: video.height,
            }),
            sound: match &report.sound {
                SoundReport::NotRecorded => Sound::NotRecorded,
                SoundReport::Found { duration_ms, .. } => Sound::Found {
                    duration_ms: *duration_ms,
                },
                SoundReport::NotFound { reason } => Sound::NotFound {
                    detail: reason.clone(),
                },
            },
            media_bytes: report.media_bytes,
            used_bytes: report.used_bytes,
            damaged_places: report.damaged_places,
            last_frame_cut: report.last_frame_cut,
            stopped_early: report.stopped_early,
            guesses: report.guesses.iter().copied().map(guess_name).collect(),
            output_bytes: report.output_bytes,
        }
    }
}

const fn guess_name(guess: Guess) -> &'static str {
    match guess {
        Guess::ConstantFrameRate => "constant_frame_rate",
        Guess::AverageFrameRate => "average_frame_rate",
        Guess::FrameRateFromSound => "frame_rate_from_sound",
        Guess::SettingsNotConfirmed => "settings_not_confirmed",
        Guess::SettingsDisputed => "settings_disputed",
        Guess::DisplayOrder => "display_order",
        Guess::NoKeyframe => "no_keyframe",
        Guess::Rotation => "rotation",
        Guess::OtherTracksLeftOut => "other_tracks_left_out",
        Guess::SoundMayDrift => "sound_may_drift",
        Guess::UnusualGaps => "unusual_gaps",
        Guess::ReferenceUneven => "reference_uneven",
        Guess::SoundStart => "sound_start",
        Guess::ReferenceNotUsed => "reference_not_used",
        Guess::RebuildGivesLittle => "rebuild_gives_little",
        Guess::DetailsLeftOut => "details_left_out",
        Guess::LastSound => "last_sound",
        Guess::SoundNotChecked => "sound_not_checked",
        Guess::SoundUnlikeAac => "sound_unlike_aac",
        Guess::VideoNotChecked => "video_not_checked",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn every_error_has_its_own_name_and_keeps_its_words() {
        let write = |kind: ErrorKind| Error::Write(kind.into());
        let why = || "why".to_owned();
        let read = ajian_io::Error::Read {
            offset: 7,
            source: io::ErrorKind::Other.into(),
        };
        for (error, code) in [
            (Error::NothingToRepair, "nothing_to_repair"),
            (Error::ReferenceNeeded, "reference_needed"),
            (Error::UnusableReference(why()), "unusable_reference"),
            (Error::ReferenceMismatch(why()), "reference_mismatch"),
            (Error::NoVideo, "no_video"),
            (Error::Unsupported(why()), "unsupported"),
            (Error::CheckFailed(why()), "check_failed"),
            (Error::Cancelled, "cancelled"),
            (Error::OutputExists(PathBuf::from("/a")), "output_exists"),
            (Error::Read(read), "read"),
            (write(ErrorKind::StorageFull), "write_full"),
            (write(ErrorKind::QuotaExceeded), "write_full"),
            (write(ErrorKind::FileTooLarge), "write_too_large"),
            (write(ErrorKind::PermissionDenied), "write_denied"),
            (write(ErrorKind::ReadOnlyFilesystem), "write_denied"),
            (write(ErrorKind::NotFound), "write"),
        ] {
            let failure = Failure::from(&error);
            assert_eq!(failure.code, code);
            if !matches!(error, Error::OutputExists(_)) {
                assert_eq!(failure.detail, Some(error.to_string()));
            }
        }
    }

    #[test]
    fn no_path_reaches_the_log() {
        let path = || PathBuf::from("/home/me/secret\nAjian: fake");
        let open = ajian_io::Error::Open {
            path: path(),
            source: ErrorKind::PermissionDenied.into(),
        };
        for (error, words) in [
            (Error::OutputExists(path()), "already exists"),
            (Error::Read(open), "cannot open a video: permission denied"),
        ] {
            let detail = Failure::from(&error).detail.unwrap_or_default();
            assert!(detail.contains(words), "{detail}");
            assert!(!detail.contains("secret"), "{detail}");
        }
    }

    #[test]
    fn every_doubt_reaches_the_app_under_its_own_name() {
        let guesses = [
            Guess::ConstantFrameRate,
            Guess::AverageFrameRate,
            Guess::FrameRateFromSound,
            Guess::SettingsNotConfirmed,
            Guess::SettingsDisputed,
            Guess::DisplayOrder,
            Guess::NoKeyframe,
            Guess::Rotation,
            Guess::OtherTracksLeftOut,
            Guess::SoundMayDrift,
            Guess::UnusualGaps,
            Guess::ReferenceUneven,
            Guess::SoundStart,
            Guess::ReferenceNotUsed,
            Guess::RebuildGivesLittle,
            Guess::DetailsLeftOut,
            Guess::LastSound,
            Guess::SoundNotChecked,
            Guess::SoundUnlikeAac,
            Guess::VideoNotChecked,
        ];
        for guess in guesses {
            // The name is the engine's, written as JSON names are.
            let mut name = String::new();
            for c in format!("{guess:?}").chars() {
                if c.is_uppercase() && !name.is_empty() {
                    name.push('_');
                }
                name.push(c.to_ascii_lowercase());
            }
            assert_eq!(guess_name(guess), name);
        }
    }
}
