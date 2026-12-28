import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/models.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/hatch.dart';
import '../../widgets/rgba_image.dart';
import '../results/thumbnails.dart';

/// The large picture of the preview, with everything drawn over it: the
/// damaged part, the play mark.
class PreviewStage extends ConsumerWidget {
  const PreviewStage({
    super.key,
    required this.sessionId,
    required this.item,
    required this.position,
  });

  final String sessionId;
  final FoundItem item;

  /// Where the playhead is, or `null` when nothing plays.
  final Duration? position;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final damaged = item.health == Health.damaged;
    final video = item.kind == Kind.video;
    final image = damaged
        ? null
        : ref
              .watch(
                previewImageProvider((sessionId, item.id, item.badge.index, 0)),
              )
              .value;
    final lost = 1 - (item.intactFraction ?? 1);
    final playing = position;
    return ClipRRect(
      borderRadius: BorderRadius.circular(14),
      child: SizedBox(
        height: 300,
        child: Stack(
          fit: StackFit.expand,
          children: [
            if (damaged)
              Hatch(
                child: Center(
                  child: _Label(
                    item.repairable ? l.notOpenableYet : l.cannotOpen,
                  ),
                ),
              )
            else
              DecodedImage(
                image: image,
                placeholder: const ColoredBox(color: Color(0xFFE9E3D6)),
              ),
            if (!damaged && !video && item.health == Health.partial)
              Align(
                alignment: Alignment.bottomCenter,
                child: FractionallySizedBox(
                  heightFactor: lost.clamp(0.08, 1.0).toDouble(),
                  widthFactor: 1,
                  child: Hatch(
                    child: Center(
                      child: _Label(l.damagedPart('${(lost * 100).round()}')),
                    ),
                  ),
                ),
              ),
            if (!damaged && video && playing == null)
              Center(
                child: Container(
                  width: 64,
                  height: 64,
                  decoration: const BoxDecoration(
                    color: Color(0x991F1D1A),
                    shape: BoxShape.circle,
                  ),
                  child: const Icon(
                    Icons.play_arrow,
                    size: 34,
                    color: Colors.white,
                  ),
                ),
              ),
            if (playing != null)
              Align(
                alignment: Alignment.bottomLeft,
                child: Padding(
                  padding: const EdgeInsets.all(10),
                  child: _Pill(
                    '${l.playingAt(context.fmt.clock(playing))} · '
                    '${l.mockPlayback}',
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }
}

class _Label extends StatelessWidget {
  const _Label(this.text);

  final String text;

  @override
  Widget build(BuildContext context) => Text(
    text,
    style: const TextStyle(
      fontSize: 13,
      fontWeight: FontWeight.w600,
      color: AjianColors.soft,
    ),
  );
}

class _Pill extends StatelessWidget {
  const _Pill(this.text);

  final String text;

  @override
  Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 4),
    decoration: BoxDecoration(
      color: const Color(0xB31F1D1A),
      borderRadius: BorderRadius.circular(7),
    ),
    child: Text(
      text,
      style: const TextStyle(
        fontSize: 12,
        fontWeight: FontWeight.w600,
        color: Colors.white,
      ),
    ),
  );
}
