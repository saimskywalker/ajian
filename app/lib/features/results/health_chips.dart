import 'package:flutter/material.dart' hide Badge;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/models.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/health_badge.dart';
import 'results_controller.dart';

/// One chip per badge, with how many files carry it. Pressing chips
/// narrows the result to those badges.
class HealthChips extends ConsumerWidget {
  const HealthChips({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final counts = ref.watch(resultsProvider.select((r) => r.counts.byBadge));
    final chosen = ref.watch(resultsProvider.select((r) => r.query.badges));
    final unchecked = counts[Badge.unchecked] ?? 0;
    return Semantics(
      container: true,
      label: l.filterByHealth,
      child: Wrap(
        spacing: 8,
        runSpacing: 8,
        children: [
          for (final badge in const [
            Badge.intact,
            Badge.partial,
            Badge.repairable,
            Badge.broken,
          ])
            _HealthChip(
              badge: badge,
              count: counts[badge] ?? 0,
              pressed: chosen.contains(badge),
            ),
          if (unchecked > 0 || chosen.contains(Badge.unchecked))
            _HealthChip(
              badge: Badge.unchecked,
              count: unchecked,
              pressed: chosen.contains(Badge.unchecked),
            ),
        ],
      ),
    );
  }
}

class _HealthChip extends ConsumerWidget {
  const _HealthChip({
    required this.badge,
    required this.count,
    required this.pressed,
  });

  final Badge badge;
  final int count;
  final bool pressed;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final colors = badgeColors(badge);
    return Semantics(
      button: true,
      toggled: pressed,
      child: Material(
        color: pressed ? colors.background : AjianColors.white,
        shape: StadiumBorder(
          side: BorderSide(
            color: pressed ? colors.foreground : AjianColors.line,
            width: 1.5,
          ),
        ),
        child: InkWell(
          onTap: () => ref.read(resultsProvider.notifier).toggleBadge(badge),
          customBorder: const StadiumBorder(),
          child: Container(
            height: 40,
            padding: const EdgeInsets.symmetric(horizontal: 14),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Text(
                  context.fmt.count(count),
                  style: TextStyle(
                    fontSize: 14,
                    fontWeight: FontWeight.w700,
                    color: colors.foreground,
                  ),
                ),
                const SizedBox(width: 6),
                Text(
                  badgeWord(context.l10n, badge),
                  style: TextStyle(fontSize: 14, color: colors.foreground),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
