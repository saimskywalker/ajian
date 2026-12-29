import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/eraser.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import 'erase_controller.dart';
import 'erase_list.dart';
import 'erase_review.dart';
import 'erase_widgets.dart';

/// The erase while it runs.
class EraseRunning extends ConsumerWidget {
  const EraseRunning({super.key, required this.flow});

  final EraseFlow flow;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final fmt = context.fmt;
    final status = flow.status!;
    final plan = flow.plan!;
    // Files count by their bytes; without any, the items do.
    final fraction = plan.bytes > 0
        ? status.bytesDone / plan.bytes
        : status.itemsDone / plan.items;
    final part = fraction.clamp(0.0, 1.0);
    return ErasePage(
      title: status.stopping ? l.lsStopping : l.lsErasing,
      children: [
        EraseCard(
          children: [
            Semantics(
              label: l.lsProgressLabel,
              value: '${(part * 100).floor()}%',
              child: ClipRRect(
                borderRadius: BorderRadius.circular(4),
                child: LinearProgressIndicator(value: part, minHeight: 8),
              ),
            ),
            const SizedBox(height: 10),
            Text(
              l.lsProgress(
                fmt.count(status.itemsDone),
                fmt.count(plan.items),
                l.scanBytes(fmt.bytes(status.bytesDone), fmt.bytes(plan.bytes)),
              ),
              style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600),
            ),
            const SizedBox(height: 14),
            Text(l.lsStopNote, style: AjianText.muted.copyWith(height: 1.45)),
            const SizedBox(height: 16),
            OutlinedButton(
              onPressed: status.stopping
                  ? null
                  : ref.read(eraseProvider.notifier).stop,
              child: Text(l.stop),
            ),
          ],
        ),
      ],
    );
  }
}

/// What the engine says became of every item.
class EraseFinished extends ConsumerWidget {
  const EraseFinished({super.key, required this.flow, required this.result});

  final EraseFlow flow;
  final EraseResult result;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final fmt = context.fmt;
    final job = flow.job!;
    final skipped = flow.plan?.skipped ?? 0;
    final left = result.kept + skipped;
    final bad = [
      if (result.kept > 0) l.lsSumKept(fmt.count(result.kept)),
      if (result.contentsLost > 0) l.lsSumLost(fmt.count(result.contentsLost)),
    ];
    final gone = [
      for (final (count, text) in [
        (result.overwritten, l.lsSumOverwritten),
        (result.mayRemain, l.lsSumMayRemain),
        (result.deletedOnly, l.lsSumDeletedOnly),
        (result.foldersRemoved, l.lsSumFolders),
        (result.linksRemoved, l.lsSumLinks),
      ])
        if (count > 0) text(fmt.count(count)),
    ];
    return ErasePage(
      title: 'Lebur Saketi',
      children: [
        EraseCard(
          children: [
            Semantics(
              liveRegion: true,
              child: Text(
                result.stopped
                    ? result.untouched
                          ? l.lsResultUntouched
                          : l.lsResultStopped
                    : result.untouched
                    ? l.lsResultNothing(fmt.count(left))
                    : left > 0
                    ? l.lsResultSome(fmt.count(left))
                    : l.lsResultAll,
                style: AjianText.dialogTitle,
              ),
            ),
            const SizedBox(height: 10),
            for (final line in bad)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Text(
                  line,
                  style: const TextStyle(
                    fontSize: 14,
                    height: 1.45,
                    fontWeight: FontWeight.w600,
                    color: AjianColors.warning,
                  ),
                ),
              ),
            for (final line in gone)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Text(
                  line,
                  style: const TextStyle(fontSize: 14, height: 1.45),
                ),
              ),
            if (skipped > 0)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Text(
                  l.lsSkippedTitle(fmt.count(skipped)),
                  style: const TextStyle(fontSize: 14, height: 1.45),
                ),
              ),
            if (!result.untouched) ...[
              const SizedBox(height: 8),
              EraseDoubts(result.doubts),
              const SizedBox(height: 8),
              Text(l.lsNoProof, style: AjianText.muted.copyWith(height: 1.45)),
            ],
            const SizedBox(height: 18),
            OutlinedButton(
              onPressed: ref.read(eraseProvider.notifier).reset,
              child: Text(l.lsAgain),
            ),
          ],
        ),
        if (result.kept > 0) ...[
          const SizedBox(height: 14),
          EraseCard(
            children: [
              Semantics(
                header: true,
                child: Text(
                  l.lsSumKept(fmt.count(result.kept)),
                  style: AjianText.label,
                ),
              ),
              const SizedBox(height: 6),
              EraseList(job: job, part: ErasePart.kept, total: result.kept),
            ],
          ),
        ],
        if (skipped > 0) ...[
          const SizedBox(height: 14),
          EraseSkipped(job: job, count: skipped),
        ],
        const SizedBox(height: 14),
        EraseCard(
          children: [
            Semantics(
              header: true,
              child: Text(l.lsEachTitle, style: AjianText.label),
            ),
            const SizedBox(height: 6),
            EraseList(job: job, part: ErasePart.result, total: result.total),
          ],
        ),
      ],
    );
  }
}
