import 'package:flutter/material.dart';

import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../../widgets/pixel_art.dart';

/// Lebur Saketi arrives in version 2. Until then: what is coming.
class LeburSaketiScreen extends StatelessWidget {
  const LeburSaketiScreen({super.key});

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    return SimplePage(
      title: 'Lebur Saketi',
      subtitle: l.leburSaketiSub,
      leading: const PixelArt(PixelSprite.flame, height: 36),
      children: [
        AjianCard(
          radius: 22,
          padding: const EdgeInsets.all(22),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Tag(l.lsSoon),
              const SizedBox(height: 12),
              Text(
                l.lsBody,
                style: const TextStyle(fontSize: 15, height: 1.55),
              ),
              const SizedBox(height: 14),
              for (final point in [l.lsPoint1, l.lsPoint2, l.lsPoint3])
                Padding(
                  padding: const EdgeInsets.only(top: 6),
                  child: Row(
                    children: [
                      const Icon(
                        Icons.check,
                        size: 18,
                        color: AjianColors.muted,
                      ),
                      const SizedBox(width: 10),
                      Expanded(
                        child: Text(
                          point,
                          style: const TextStyle(fontSize: 14),
                        ),
                      ),
                    ],
                  ),
                ),
              const SizedBox(height: 16),
              Text(l.lsVersion, style: AjianText.muted),
            ],
          ),
        ),
      ],
    );
  }
}
