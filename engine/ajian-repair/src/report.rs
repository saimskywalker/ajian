//! What a repair did, in terms the app can show.

use std::fmt;

/// How the new index was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// The recording still had its own index. It was cut to the media that
    /// is there. Nothing was guessed.
    KeptIndex,
    /// The recording had no index. A new one was built from the media, with
    /// the reference as the model.
    Rebuilt,
}

/// The video in the repaired file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoReport {
    /// `H.264`, `H.265`, or the four-letter type of another codec.
    pub codec: String,
    /// How many frames it has.
    pub frames: u64,
    /// How many of them decoding can start at.
    pub keyframes: u64,
    /// How long it is.
    pub duration_ms: u64,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// The sound in the repaired file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoundReport {
    /// The camera records no sound.
    NotRecorded,
    /// There is sound in the repaired file.
    Found {
        /// `AAC`, `PCM`, or the four-letter type of another codec.
        codec: String,
        /// How many samples of the container: AAC frames, or single moments
        /// of uncompressed sound.
        samples: u64,
        /// How long it is.
        duration_ms: u64,
    },
    /// The recording should have sound, but it could not be found reliably,
    /// so the repaired file has none.
    NotFound {
        /// Why.
        reason: String,
    },
}

/// Something in the repaired file that does not come from the recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Guess {
    /// All frames are shown equally long, as in the reference.
    ConstantFrameRate,
    /// The reference's frame rate varies, so its average is used.
    AverageFrameRate,
    /// The frame rate varies in the reference, so here it was chosen to make
    /// the video as long as the sound.
    FrameRateFromSound,
    /// The recording holds nothing to compare the reference's picture size
    /// and codec settings with. If the reference was made with another
    /// picture size, the video will not look right. Decode a frame to know.
    SettingsNotConfirmed,
    /// Some pictures of the recording come with a picture size or codec
    /// settings of their own that contradict the reference's. They may be left
    /// over from an older recording, or the reference is the wrong one and the
    /// video will not look right. Said instead of
    /// [`Self::SettingsNotConfirmed`].
    SettingsDisputed,
    /// The order frames are shown in could not be read; motion may stutter.
    DisplayOrder,
    /// No frame says that decoding can start at it; the first is marked.
    NoKeyframe,
    /// The picture is turned as in the reference.
    Rotation,
    /// The camera records more tracks, for example with positions or time
    /// codes. They are not in the repaired file.
    OtherTracksLeftOut,
    /// Part of the recording is damaged, so from there on sound and picture
    /// may be out of step. Also said when nothing looks damaged, but sound
    /// and picture do not advance together as they do in the reference.
    SoundMayDrift,
    /// What lies between some frames is unlike anything in the reference.
    /// Something may be missing or wrong there.
    UnusualGaps,
    /// Searching the reference itself does not find exactly what its index
    /// says, so a few samples may be missing or wrong here too.
    ReferenceUneven,
    /// How far apart sound and picture start in the reference could not be
    /// kept, because the recording does not say when they started.
    SoundStart,
    /// The recording's own index fits only the start, and no new index could
    /// be built with the reference, because that does not fit or for another
    /// reason. Only the start was kept. There may be more in the recording.
    ReferenceNotUsed,
    /// The recording's own index fits only the start. That was kept, because
    /// a rebuild with the reference does not give clearly more, or only with
    /// guessed times. There may be more in the recording.
    RebuildGivesLittle,
    /// The recording's own index held details about its samples, such as
    /// which ones others depend on, that are not in the repaired file.
    DetailsLeftOut,
    /// The last stretch of uncompressed sound is known only by its place
    /// after the last frame. It may be noise.
    LastSound,
    /// The sound is where the recording's own index says, but its form does
    /// not allow a check, so parts may be missing or noise.
    SoundNotChecked,
    /// Most of the sound does not have the form its description promises. It
    /// is damaged, or of a kind that is not understood.
    SoundUnlikeAac,
    /// The video is where the recording's own index says, but it is of a kind
    /// that cannot be checked, so parts may be missing or noise.
    VideoNotChecked,
}

impl fmt::Display for Guess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ConstantFrameRate => "a constant frame rate, taken from the reference",
            Self::AverageFrameRate => "the average frame rate of the reference",
            Self::FrameRateFromSound => "a frame rate that makes the video as long as the sound",
            Self::SettingsNotConfirmed => {
                "picture size and codec settings are the reference's; \
                 the recording itself cannot confirm them"
            }
            Self::SettingsDisputed => {
                "picture size and codec settings are the reference's, but parts of \
                 the recording say otherwise; the picture may be wrong"
            }
            Self::DisplayOrder => "frames are shown in the order they are stored",
            Self::NoKeyframe => "the first frame is marked as a place to start",
            Self::Rotation => "the picture is turned as in the reference",
            Self::OtherTracksLeftOut => "tracks besides video and sound are left out",
            Self::SoundMayDrift => "sound and picture may be out of step in places",
            Self::UnusualGaps => {
                "some data between the frames is unlike the reference's; \
                 something may be missing there"
            }
            Self::ReferenceUneven => {
                "the reference itself is not found again exactly, \
                 so a few samples may be missing or wrong"
            }
            Self::SoundStart => "sound and picture may not start as far apart as in the reference",
            Self::ReferenceNotUsed => {
                "only the start that the recording's own index fits is kept, \
                 because no new index could be built with the reference; \
                 there may be more"
            }
            Self::RebuildGivesLittle => {
                "only the start that the recording's own index fits is kept, \
                 because a rebuild with the reference does not give clearly more \
                 picture and sound; there may be more"
            }
            Self::DetailsLeftOut => "some details about the samples are left out of the index",
            Self::LastSound => "the last moment of sound is known only by its place",
            Self::SoundNotChecked => "the sound could not be checked for damage",
            Self::SoundUnlikeAac => "most of the sound does not have the expected form",
            Self::VideoNotChecked => "the video could not be checked for damage",
        })
    }
}

/// What a repair found and did. It is about where frames and sound are:
/// nothing is decoded, so damage inside a single frame of video or sound that
/// leaves its form intact is not seen and not reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// How the new index was made.
    pub method: Method,
    /// The video, when the recording has any.
    pub video: Option<VideoReport>,
    /// The sound.
    pub sound: SoundReport,
    /// How many bytes of media the broken file holds.
    pub media_bytes: u64,
    /// How many of them are in the repaired file.
    pub used_bytes: u64,
    /// In how many places data between frames could not be explained.
    pub damaged_places: u64,
    /// How many bytes between frames were left out.
    pub skipped_bytes: u64,
    /// How many bytes after the last frame were left out.
    pub tail_bytes: u64,
    /// The file ends in the middle of a frame, which was left out.
    pub last_frame_cut: bool,
    /// A limit on the work ended the search, so there may be more.
    pub stopped_early: bool,
    /// What was assumed.
    pub guesses: Vec<Guess>,
    /// The size of the repaired file.
    pub output_bytes: u64,
}
