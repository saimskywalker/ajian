import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/models.dart';
import '../../widgets/hatch.dart';
import '../../widgets/rgba_image.dart';
import 'thumbnails.dart';

/// The picture of an item in the grid: its thumbnail, stripes when the
/// file cannot be decoded, and a play mark on videos.
class ItemThumb extends ConsumerWidget {
  const ItemThumb({super.key, required this.sessionId, required this.item});

  final String sessionId;
  final FoundItem item;

  static const _resting = Color(0xFFE9E3D6);

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    if (item.health == Health.damaged) return const Hatch();
    final image = ref
        .watch(thumbnailProvider((sessionId, item.id, item.badge.index)))
        .value;
    return Stack(
      fit: StackFit.expand,
      children: [
        DecodedImage(
          image: image,
          placeholder: const ColoredBox(color: _resting),
        ),
        if (item.kind == Kind.video)
          Center(
            child: Container(
              width: 34,
              height: 34,
              decoration: const BoxDecoration(
                color: Color(0x8C1F1D1A),
                shape: BoxShape.circle,
              ),
              child: const Icon(
                Icons.play_arrow,
                size: 20,
                color: Colors.white,
              ),
            ),
          ),
      ],
    );
  }
}
