import 'package:flutter/material.dart';

import '../../engine/models.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../shared/source_text.dart';

/// A drive as the user knows it, with its medium and the chance of
/// recovery before any scan.
class DriveCard extends StatelessWidget {
  const DriveCard({
    super.key,
    required this.source,
    required this.selected,
    required this.onTap,
  });

  final Source source;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final good = source.chance == Chance.good;
    return Semantics(
      button: true,
      selected: selected,
      child: Material(
        color: selected ? AjianColors.primaryTint : AjianColors.white,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(14),
          side: selected
              ? const BorderSide(color: AjianColors.primary, width: 2)
              : const BorderSide(color: AjianColors.line),
        ),
        child: InkWell(
          onTap: onTap,
          customBorder: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(14),
          ),
          hoverColor: AjianColors.primaryTint,
          child: Padding(
            // One pixel less when the border is two wide, so cards do not
            // jump when the selection moves.
            padding: EdgeInsets.symmetric(
              horizontal: selected ? 15 : 16,
              vertical: selected ? 13 : 14,
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        sourceName(l, source),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(
                          fontSize: 15,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                    Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 8,
                        vertical: 3,
                      ),
                      decoration: BoxDecoration(
                        color: AjianColors.sidebar,
                        borderRadius: BorderRadius.circular(6),
                      ),
                      child: Text(
                        mediumName(l, source.medium),
                        style: const TextStyle(
                          fontSize: 12,
                          fontWeight: FontWeight.w600,
                          color: AjianColors.soft,
                        ),
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 6),
                Text(
                  sourceModel(l, context.fmt, source),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: AjianText.muted,
                ),
                const SizedBox(height: 6),
                Text(
                  chanceText(l, source.chance),
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontSize: 13,
                    fontWeight: FontWeight.w600,
                    color: good ? AjianColors.primary : AjianColors.warning,
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
