import 'package:flutter/material.dart';

import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';

/// Panduan: the two things to know before a first recovery.
class GuideScreen extends StatelessWidget {
  const GuideScreen({super.key});

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final cards = [
      (Icons.visibility_outlined, l.guide1Title, l.guide1Body),
      (Icons.drive_file_move_outline, l.guide2Title, l.guide2Body),
    ];
    return SimplePage(
      title: l.navGuide,
      children: [
        for (final (icon, title, body) in cards)
          Padding(
            padding: const EdgeInsets.only(bottom: 12),
            child: AjianCard(
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  ExcludeSemantics(
                    child: Icon(icon, size: 24, color: AjianColors.primary),
                  ),
                  const SizedBox(width: 14),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          title,
                          style: const TextStyle(
                            fontSize: 16,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                        const SizedBox(height: 4),
                        Text(
                          body,
                          style: const TextStyle(
                            fontSize: 14,
                            height: 1.55,
                            color: AjianColors.soft,
                          ),
                        ),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ),
      ],
    );
  }
}
