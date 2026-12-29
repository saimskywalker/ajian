import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/eraser.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import 'erase_controller.dart';
import 'erase_list.dart';
import 'erase_widgets.dart';

/// The engine's plan: what would be erased, what is left alone and why, and
/// what may survive.
class EraseReview extends ConsumerWidget {
  const EraseReview({
    super.key,
    required this.job,
    required this.plan,
    required this.seen,
  });

  final int job;
  final ErasePlan plan;

  /// Whether the list of what would be erased is on screen.
  final bool seen;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final fmt = context.fmt;
    final control = ref.read(eraseProvider.notifier);
    final empty = plan.items == 0;
    return ErasePage(
      title: l.lsReviewTitle,
      children: [
        EraseCard(
          children: [
            if (empty)
              EraseNotice(plan.skipped > 0 ? l.lsPlanEmpty : l.lsPlanEmptyShort)
            else ...[
              Semantics(
                liveRegion: true,
                child: Text(
                  l.lsPlanSum(fmt.count(plan.items), fmt.bytes(plan.bytes)),
                  style: AjianText.dialogTitle,
                ),
              ),
              const SizedBox(height: 4),
              Text(
                l.lsPlanParts(
                  fmt.count(plan.files),
                  fmt.count(plan.folders),
                  fmt.count(plan.links),
                ),
                style: AjianText.muted,
              ),
              const SizedBox(height: 14),
              EraseDoubts(plan.warnings),
              // Their list comes after what would be erased, which can be long.
              if (plan.skipped > 0) ...[
                const SizedBox(height: 6),
                Text(l.lsSkippedTitle(fmt.count(plan.skipped))),
              ],
            ],
            const SizedBox(height: 18),
            Wrap(
              spacing: 10,
              runSpacing: 10,
              children: [
                OutlinedButton(
                  onPressed: control.changeChoice,
                  child: Text(l.lsChangeChoice),
                ),
                if (!empty)
                  FilledButton(
                    onPressed: seen ? control.toConfirm : null,
                    child: Text(l.lsContinue),
                  ),
              ],
            ),
          ],
        ),
        if (!empty) ...[
          const SizedBox(height: 14),
          EraseCard(
            children: [
              Semantics(
                header: true,
                child: Text(l.lsReviewTitle, style: AjianText.label),
              ),
              const SizedBox(height: 6),
              EraseList(
                job: job,
                part: ErasePart.planned,
                total: plan.items,
                onShown: () => control.planShown(job),
              ),
            ],
          ),
        ],
        if (plan.skipped > 0) ...[
          const SizedBox(height: 14),
          EraseSkipped(job: job, count: plan.skipped),
        ],
      ],
    );
  }
}

/// What the plan leaves alone, with the reasons.
class EraseSkipped extends StatelessWidget {
  const EraseSkipped({super.key, required this.job, required this.count});

  final int job;
  final int count;

  @override
  Widget build(BuildContext context) => EraseCard(
    children: [
      Semantics(
        header: true,
        child: Text(
          context.l10n.lsSkippedTitle(context.fmt.count(count)),
          style: AjianText.label,
        ),
      ),
      const SizedBox(height: 6),
      EraseList(job: job, part: ErasePart.skipped, total: count),
    ],
  );
}
