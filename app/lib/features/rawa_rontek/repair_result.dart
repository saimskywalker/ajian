import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/repairer.dart';
import '../../l10n/gen/app_localizations.dart';
import '../../platform/pickers.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../lebur_saketi/erase_widgets.dart';
import 'repair_controller.dart';
import 'repair_text.dart';
import 'repair_widgets.dart';

/// What the engine says about the new file: what is in it, what is missing
/// and what is not certain. Never that it plays.
class RepairDone extends ConsumerWidget {
  const RepairDone({super.key, required this.flow, required this.report});

  final RepairFlow flow;
  final RepairReport report;

  /// The parts of the picture and sound that could not be looked at. Without
  /// them, finding no damage means little.
  static const _unchecked = {
    'video_not_checked',
    'sound_not_checked',
    'sound_unlike_aac',
  };

  /// The recording contradicts the healthy video. Said at the top, not in the
  /// list of doubts.
  static const _disputed = 'settings_disputed';

  bool get _isDisputed => report.guesses.contains(_disputed);

  /// How much of the recording is in the new file. Rounded down, so that all
  /// of it is only said when it is.
  static String _part(int used, int total) =>
      '${used >= total ? 100 : used * 100 ~/ total}%';

  List<String> _facts(AppLocalizations l, Fmt fmt) => [
    report.rebuilt ? l.rrRebuilt : l.rrKept,
    if (report.video case final video? when _isDisputed)
      l.rrPictureUnsure(fmt.clock(video.length))
    else if (report.video case final video?)
      l.rrPicture(fmt.clock(video.length), '${video.width}', '${video.height}')
    else
      l.rrNoPicture,
    switch (report.sound) {
      RepairSound.found => l.rrSound(fmt.clock(report.soundLength)),
      RepairSound.notRecorded => l.rrSoundNone,
      RepairSound.notFound => l.rrSoundLost,
    },
    if (report.mediaBytes > 0)
      l.rrShare(
        fmt.bytes(report.usedBytes),
        fmt.bytes(report.mediaBytes),
        _part(report.usedBytes, report.mediaBytes),
      ),
    if (report.usedBytes < report.mediaBytes) l.rrShareRest,
    if (report.damagedPlaces > 0)
      l.rrDamaged(fmt.count(report.damagedPlaces))
    else if (!report.stoppedEarly &&
        !_isDisputed &&
        !report.guesses.any(_unchecked.contains))
      l.rrNoDamage,
    if (report.lastFrameCut) l.rrCut,
    if (report.stoppedEarly) l.rrStoppedEarly,
  ];

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    const text = TextStyle(fontSize: 14, height: 1.45);
    Widget line(String line) => Padding(
      padding: const EdgeInsets.only(bottom: 6),
      child: Text(line, style: text),
    );
    // An index that fits only the start is always cut before a damaged place.
    // One that fits to the end can look the same, so the text says "may".
    final mayHoldMore =
        !report.rebuilt &&
        flow.reference == null &&
        report.lastFrameCut &&
        report.damagedPlaces > 0 &&
        report.usedBytes < report.mediaBytes;
    final anotherMayHelp = report.guesses.any(
      const {_disputed, 'reference_not_used', 'rebuild_gives_little'}.contains,
    );
    // Two that are newer than this version read the same.
    final doubts = {
      for (final guess in report.guesses)
        if (guess != _disputed) guessText(l, guess),
    };
    return ErasePage(
      title: 'Rawa Rontek',
      mark: repairMark,
      children: [
        EraseCard(
          children: [
            Semantics(
              liveRegion: true,
              child: Text(l.rrDone, style: AjianText.dialogTitle),
            ),
            if (ref.watch(repairerProvider)?.isSimulated ?? false) ...[
              const SizedBox(height: 6),
              Text(l.simulatedWrite, style: AjianText.muted),
            ],
            const SizedBox(height: 10),
            if (_isDisputed) ...[
              RepairWarning(guessText(l, _disputed)),
              const SizedBox(height: 10),
            ],
            EraseNotice(l.rrWatch),
            const SizedBox(height: 18),
            RepairLabel(l.rrNewFile),
            RepairPath(flow.output!),
            Text(context.fmt.bytes(report.outputBytes), style: AjianText.muted),
            const SizedBox(height: 18),
            RepairLabel(l.rrFound),
            for (final fact in _facts(l, context.fmt)) line(fact),
            if (doubts.isNotEmpty) ...[
              const SizedBox(height: 12),
              RepairLabel(l.rrGuesses),
              for (final doubt in doubts) line(doubt),
            ],
            if (mayHoldMore) ...[
              const SizedBox(height: 12),
              Text(l.rrTryReference, style: text),
            ],
            const RepairNoticeText(),
            RepairActions([
              FilledButton(
                onPressed: () => ref.read(pickersProvider).reveal(flow.folder!),
                child: Text(l.openFolder),
              ),
              if (mayHoldMore || anotherMayHelp)
                OutlinedButton(
                  onPressed: () => pickReference(ref),
                  child: Text(l.rrChooseReference),
                ),
              OutlinedButton(
                onPressed: ref.read(repairProvider.notifier).reset,
                child: Text(l.rrAnother),
              ),
            ]),
          ],
        ),
      ],
    );
  }
}

/// Why there is no new file, and the way on.
class RepairFailed extends ConsumerWidget {
  const RepairFailed({super.key, required this.flow});

  final RepairFlow flow;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final control = ref.read(repairProvider.notifier);
    final code = flow.status?.failure;
    final next = switch (code) {
      'reference_needed' ||
      'unusable_reference' ||
      'reference_mismatch' => FilledButton(
        onPressed: () => pickReference(ref),
        child: Text(l.rrChooseReference),
      ),
      'output_exists' ||
      'write_full' ||
      'write_too_large' ||
      'write_denied' ||
      'write' => FilledButton(
        onPressed: () => pickPlace(ref),
        child: Text(l.rrOtherPlace),
      ),
      _ => null,
    };
    // Trying the same again cannot end otherwise.
    final settled = {'nothing_to_repair', 'no_video', 'unsupported'};
    return ErasePage(
      title: 'Rawa Rontek',
      mark: repairMark,
      children: [
        EraseCard(
          children: [
            Semantics(
              liveRegion: true,
              child: Text(failureTitle(l, code), style: AjianText.dialogTitle),
            ),
            const SizedBox(height: 10),
            Text(
              failureText(l, code),
              style: const TextStyle(fontSize: 15, height: 1.55),
            ),
            const SizedBox(height: 10),
            Text(l.rrFailUntouched, style: AjianText.muted),
            const SizedBox(height: 14),
            RepairPath(flow.video!),
            const RepairNoticeText(),
            RepairActions([
              ?next,
              if (!settled.contains(code))
                OutlinedButton(
                  onPressed: control.again,
                  child: Text(l.rrAgain),
                ),
              OutlinedButton(
                onPressed: control.reset,
                child: Text(l.rrAnother),
              ),
            ]),
          ],
        ),
      ],
    );
  }
}
