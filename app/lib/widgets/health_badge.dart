import 'package:flutter/widgets.dart';

import '../engine/models.dart';
import '../l10n/gen/app_localizations.dart';
import '../theme/tokens.dart';
import '../util/format.dart';

/// The colours of a badge. They differ in lightness, not only in hue, and
/// a badge always carries a word as well.
({Color background, Color foreground}) badgeColors(Badge badge) =>
    switch (badge) {
      Badge.intact => (
        background: AjianColors.intactBg,
        foreground: AjianColors.intactFg,
      ),
      Badge.partial => (
        background: AjianColors.partialBg,
        foreground: AjianColors.partialFg,
      ),
      Badge.repairable => (
        background: AjianColors.repairBg,
        foreground: AjianColors.repairFg,
      ),
      Badge.broken || Badge.unchecked => (
        background: AjianColors.brokenBg,
        foreground: AjianColors.brokenFg,
      ),
    };

String badgeWord(AppLocalizations l, Badge badge) => switch (badge) {
  Badge.intact => l.badgeIntact,
  Badge.partial => l.badgePartial,
  Badge.repairable => l.badgeRepairable,
  Badge.broken => l.badgeBroken,
  Badge.unchecked => l.badgeUnchecked,
};

/// The badge text of an item: the word, and for partial files and videos
/// how much of it is good.
String badgeText(BuildContext context, FoundItem item, {RepairHint? hint}) {
  final l = context.l10n;
  final fmt = context.fmt;
  final total = item.duration;
  switch (item.badge) {
    case Badge.intact:
      return total == null
          ? l.badgeIntact
          : l.badgeIntactVideo(fmt.clock(total));
    case Badge.partial:
      final playable = item.playable;
      if (total != null && playable != null) {
        return l.badgePartialVideo(fmt.clock(playable), fmt.clock(total));
      }
      final share = ((item.intactFraction ?? 0) * 100).round();
      return l.badgePartialPhoto('$share');
    case Badge.repairable:
      return switch (hint) {
        RepairHint.missingIndex => l.badgeRepairableIndex,
        RepairHint.fragmented => l.badgeRepairableFragmented,
        null => l.badgeRepairable,
      };
    case Badge.broken:
      return l.badgeBroken;
    case Badge.unchecked:
      return l.badgeUnchecked;
  }
}

class HealthBadge extends StatelessWidget {
  const HealthBadge({
    super.key,
    required this.badge,
    required this.text,
    this.large = false,
  });

  final Badge badge;
  final String text;
  final bool large;

  @override
  Widget build(BuildContext context) {
    final colors = badgeColors(badge);
    return Container(
      padding: large
          ? const EdgeInsets.symmetric(horizontal: 10, vertical: 4)
          : const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
      decoration: BoxDecoration(
        color: colors.background,
        borderRadius: BorderRadius.circular(large ? 8 : 6),
      ),
      child: Text(
        text,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: TextStyle(
          fontSize: large ? 12.5 : 11.5,
          fontWeight: FontWeight.w600,
          color: colors.foreground,
        ),
      ),
    );
  }
}
