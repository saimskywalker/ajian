import 'package:flutter/foundation.dart';

import '../../l10n/gen/app_localizations.dart';

/// The engine's doubt about the new file, in words. One that is newer than
/// this list gets a general text.
String guessText(AppLocalizations l, String guess) => switch (guess) {
  'constant_frame_rate' => l.rrGuessConstantFrameRate,
  'average_frame_rate' => l.rrGuessAverageFrameRate,
  'frame_rate_from_sound' => l.rrGuessFrameRateFromSound,
  'settings_not_confirmed' => l.rrGuessSettingsNotConfirmed,
  'settings_disputed' => l.rrGuessSettingsDisputed,
  'display_order' => l.rrGuessDisplayOrder,
  'no_keyframe' => l.rrGuessNoKeyframe,
  'rotation' => l.rrGuessRotation,
  'other_tracks_left_out' => l.rrGuessOtherTracksLeftOut,
  'sound_may_drift' => l.rrGuessSoundMayDrift,
  'unusual_gaps' => l.rrGuessUnusualGaps,
  'reference_uneven' => l.rrGuessReferenceUneven,
  'sound_start' => l.rrGuessSoundStart,
  'reference_not_used' => l.rrGuessReferenceNotUsed,
  'rebuild_gives_little' => l.rrGuessRebuildGivesLittle,
  'details_left_out' => l.rrGuessDetailsLeftOut,
  'last_sound' => l.rrGuessLastSound,
  'sound_not_checked' => l.rrGuessSoundNotChecked,
  'sound_unlike_aac' => l.rrGuessSoundUnlikeAac,
  'video_not_checked' => l.rrGuessVideoNotChecked,
  _ => l.rrGuessOther,
};

/// [text] speaks of a file that may be hidden. Where the way to see one is known, says so.
String withHiddenHint(AppLocalizations l, String text) =>
    defaultTargetPlatform == TargetPlatform.macOS
    ? '$text ${l.rrPartMac}'
    : text;

/// [text], and that an unfinished file may be left.
String _mayLeave(AppLocalizations l, String text) =>
    withHiddenHint(l, '$text ${l.rrPartLeft}');

/// Why there is no new file, and what to do next.
String failureText(AppLocalizations l, String? code) => switch (code) {
  'nothing_to_repair' => l.rrFailNothingToRepair,
  'reference_needed' => l.rrFailReferenceNeeded,
  'unusable_reference' => l.rrFailUnusableReference,
  'reference_mismatch' => l.rrFailReferenceMismatch,
  'no_video' => l.rrFailNoVideo,
  'unsupported' => l.rrFailUnsupported,
  'check_failed' => _mayLeave(l, l.rrFailCheckFailed),
  'cancelled' => withHiddenHint(l, l.rrFailCancelled),
  'output_exists' => l.rrFailOutputExists,
  'read' => withHiddenHint(l, l.rrFailRead),
  'write_full' => _mayLeave(l, l.rrFailWriteFull),
  'write_too_large' => _mayLeave(l, l.rrFailWriteTooLarge),
  'write_denied' => _mayLeave(l, l.rrFailWriteDenied),
  'write' => withHiddenHint(l, l.rrFailWrite),
  'unanswered' => withHiddenHint(l, l.rrFailUnanswered),
  _ => withHiddenHint(l, l.rrFailOther),
};

String failureTitle(AppLocalizations l, String? code) => switch (code) {
  'nothing_to_repair' => l.rrFailNothingToRepairTitle,
  'reference_needed' => l.rrFailReferenceNeededTitle,
  'cancelled' => l.rrFailCancelledTitle,
  // Whether there is a new file, nobody knows.
  'unanswered' => l.rrLeaveTitle,
  _ => l.rrFailTitle,
};
