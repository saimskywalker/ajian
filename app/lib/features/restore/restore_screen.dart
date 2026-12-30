import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../engine/models.dart';
import '../../platform/drives.dart';
import '../../platform/pickers.dart';
import '../../router.dart';
import '../../state/providers.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../scan/session_controller.dart';
import 'restore_controller.dart';

/// The restore while it runs, and "Selesai" when it is over.
class RestoreScreen extends ConsumerWidget {
  const RestoreScreen({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final run = ref.watch(restoreRunProvider);
    if (run == null) {
      return SimplePage(
        title: l.planTitle,
        children: [
          Text(l.noRestore),
          const SizedBox(height: 16),
          const Align(alignment: Alignment.centerLeft, child: _BackButton()),
        ],
      );
    }
    final summary = run.summary;
    return summary == null
        ? _Running(run: run)
        : _Finished(run: run, summary: summary);
  }
}

class _BackButton extends StatelessWidget {
  const _BackButton();

  @override
  Widget build(BuildContext context) => OutlinedButton(
    onPressed: () => context.go(Routes.results),
    child: Text(context.l10n.backToResults),
  );
}

class _Running extends ConsumerWidget {
  const _Running({required this.run});

  final RestoreRun run;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final fmt = context.fmt;
    final progress = run.progress;
    final current = progress.currentName;
    return SimplePage(
      title: l.restoringTitle,
      children: [
        AjianCard(
          radius: 22,
          shadow: true,
          padding: const EdgeInsets.all(22),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(run.destination, style: AjianText.mono),
              const SizedBox(height: 14),
              Semantics(
                label: l.restoreProgressLabel,
                value: '${(progress.fraction * 100).round()}%',
                child: ClipRRect(
                  borderRadius: BorderRadius.circular(4),
                  child: LinearProgressIndicator(
                    value: progress.fraction,
                    minHeight: 8,
                  ),
                ),
              ),
              const SizedBox(height: 10),
              Text(
                l.restoreProgress(
                  fmt.count(progress.filesDone),
                  fmt.count(progress.filesTotal),
                  l.scanBytes(
                    fmt.bytes(progress.bytesDone),
                    fmt.bytes(progress.bytesTotal),
                  ),
                ),
                style: const TextStyle(
                  fontSize: 15,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const SizedBox(height: 4),
              Text(
                current == null ? '' : l.restoreCurrent(current),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: AjianText.muted,
              ),
            ],
          ),
        ),
        const SizedBox(height: 14),
        if (progress.retrying)
          Semantics(
            liveRegion: true,
            child: NoteWithIcon(
              icon: Icons.healing_outlined,
              text: l.restoreRetrying,
              style: AjianText.muted.copyWith(height: 1.45),
            ),
          )
        else
          Text(l.restoreNote, style: AjianText.muted),
        const SizedBox(height: 16),
        Align(
          alignment: Alignment.centerLeft,
          child: OutlinedButton(
            onPressed: () {
              ref.read(restoreRunProvider.notifier).cancel();
              context.go(Routes.results);
            },
            child: Text(l.cancel),
          ),
        ),
      ],
    );
  }
}

/// The files that were saved with gaps, apart from the whole ones: with an
/// icon and words, not only another colour.
class _Gapped extends StatelessWidget {
  const _Gapped({required this.files});

  final List<GappedFile> files;

  /// How many are named; the marks in the names lead to the others.
  static const _shown = 20;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final fmt = context.fmt;
    return Container(
      width: double.infinity,
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        color: AjianColors.partialBg,
        borderRadius: BorderRadius.circular(12),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          NoteWithIcon(
            icon: Icons.incomplete_circle,
            text: l.donePartial(fmt.count(files.length)),
            style: const TextStyle(
              fontSize: 15,
              fontWeight: FontWeight.w600,
              color: AjianColors.partialFg,
            ),
          ),
          const SizedBox(height: 6),
          Text(
            l.donePartialNote,
            style: const TextStyle(fontSize: 13, height: 1.45),
          ),
          for (final file in files.take(_shown)) ...[
            const SizedBox(height: 8),
            MergeSemantics(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(file.name, style: AjianText.mono),
                  Text(
                    file.startMissing
                        ? l.partialMissingStart(fmt.bytes(file.missingBytes))
                        : l.partialMissing(fmt.bytes(file.missingBytes)),
                    style: const TextStyle(
                      fontSize: 13,
                      color: AjianColors.partialFg,
                    ),
                  ),
                ],
              ),
            ),
          ],
          if (files.length > _shown) ...[
            const SizedBox(height: 8),
            Text(
              l.partialMore(fmt.count(files.length - _shown)),
              style: const TextStyle(fontSize: 13),
            ),
          ],
        ],
      ),
    );
  }
}

class _Finished extends ConsumerWidget {
  const _Finished({required this.run, required this.summary});

  final RestoreRun run;
  final RestoreSummary summary;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final fmt = context.fmt;
    final sessionId = ref.watch(sessionProvider.select((s) => s?.id));
    final engine = ref.watch(engineProvider);
    final simulated = sessionId == null
        ? engine.isSimulated
        : engine.isSimulatedSession(sessionId);
    return SimplePage(
      title: l.doneTitle,
      children: [
        AjianCard(
          radius: 22,
          shadow: true,
          padding: const EdgeInsets.all(22),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                l.doneSaved(fmt.count(summary.saved), fmt.bytes(summary.bytes)),
                style: AjianText.dialogTitle,
              ),
              const SizedBox(height: 6),
              Text(
                l.doneVerified(fmt.count(summary.verified)),
                style: const TextStyle(
                  fontSize: 14,
                  fontWeight: FontWeight.w600,
                  color: AjianColors.intactFg,
                ),
              ),
              if (summary.gapped.isNotEmpty) ...[
                const SizedBox(height: 16),
                _Gapped(files: summary.gapped),
              ],
              if (summary.failure case final failure?) ...[
                const SizedBox(height: 12),
                Text(
                  switch (failure) {
                    driveNotOpenFailure =>
                      '${l.sessionDriveMissing} ${l.nothingWritten}',
                    driveDisconnectedFailure => l.restoreDriveGone,
                    sameDriveFailure => l.restoreSameDrive,
                    holdsImageFailure => l.restoreHoldsImage,
                    unknownDriveFailure =>
                      ref.watch(driveServiceProvider).prompt ==
                              AdminPrompt.windows
                          ? l.restoreUnknownDriveWindows
                          : l.restoreUnknownDrive,
                    brokenFailure => l.restoreStopped,
                    _ => l.restoreRefused,
                  },
                  style: const TextStyle(
                    fontSize: 14,
                    height: 1.45,
                    color: AjianColors.warning,
                  ),
                ),
              ],
              if (summary.gapped.isNotEmpty) ...[
                const SizedBox(height: 12),
                Text(
                  l.fragileDrive,
                  style: AjianText.muted.copyWith(height: 1.45),
                ),
              ],
              const SizedBox(height: 16),
              Text(l.doneFolder, style: AjianText.label),
              const SizedBox(height: 4),
              SelectableText(summary.folder, style: AjianText.mono),
              if (summary.skipped.isNotEmpty) ...[
                const SizedBox(height: 16),
                Text(l.skippedTitle, style: AjianText.label),
                const SizedBox(height: 4),
                for (final entry in summary.skipped.entries)
                  Padding(
                    padding: const EdgeInsets.only(top: 2),
                    child: Text(switch (entry.key) {
                      SkipReason.partialNotIncluded => l.skipPartial(
                        fmt.count(entry.value),
                      ),
                      SkipReason.writeFailed => l.skipFailed(
                        fmt.count(entry.value),
                      ),
                      SkipReason.unreadable => l.skipUnreadable(
                        fmt.count(entry.value),
                      ),
                    }, style: AjianText.muted),
                  ),
              ],
            ],
          ),
        ),
        if (simulated) ...[
          const SizedBox(height: 14),
          Text(l.simulatedWrite, style: AjianText.muted),
        ],
        const SizedBox(height: 16),
        Wrap(
          spacing: 10,
          runSpacing: 10,
          children: [
            FilledButton(
              // The mock writes nothing, so the session folder does not
              // exist; the destination the user chose does.
              onPressed: () => ref
                  .read(pickersProvider)
                  .reveal(simulated ? run.destination : summary.folder),
              child: Text(l.openFolder),
            ),
            const _BackButton(),
          ],
        ),
      ],
    );
  }
}
