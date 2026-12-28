import 'dart:ui' as ui;

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../state/providers.dart';
import '../../widgets/rgba_image.dart';

/// A grid picture, by session, item and badge. The badge is part of the
/// key so that a picture is fetched again once the file has been checked.
final thumbnailProvider = FutureProvider.autoDispose
    .family<ui.Image?, (String, int, int)>((ref, key) async {
      final picture = await ref.watch(engineProvider).thumbnail(key.$1, key.$2);
      if (picture == null) return null;
      final image = await decodePreview(picture);
      ref.onDispose(image.dispose);
      return image;
    });

/// A preview picture, by session, item, badge and video frame.
final previewImageProvider = FutureProvider.autoDispose
    .family<ui.Image?, (String, int, int, int)>((ref, key) async {
      final picture = await ref
          .watch(engineProvider)
          .preview(key.$1, key.$2, frame: key.$4);
      if (picture == null) return null;
      final image = await decodePreview(picture);
      ref.onDispose(image.dispose);
      return image;
    });
