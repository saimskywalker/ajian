import 'dart:async';
import 'dart:ui' as ui;

import 'package:flutter/widgets.dart';

import '../engine/models.dart';

/// Turns the engine's raw pixels into a picture Flutter can draw.
Future<ui.Image> decodePreview(PreviewImage picture) {
  final done = Completer<ui.Image>();
  ui.decodeImageFromPixels(
    picture.rgba,
    picture.width,
    picture.height,
    ui.PixelFormat.rgba8888,
    done.complete,
  );
  return done.future;
}

/// Shows a decoded picture, or [placeholder] while there is none.
class DecodedImage extends StatelessWidget {
  const DecodedImage({
    super.key,
    required this.image,
    required this.placeholder,
    this.fit = BoxFit.cover,
  });

  final ui.Image? image;
  final Widget placeholder;
  final BoxFit fit;

  @override
  Widget build(BuildContext context) {
    final picture = image;
    if (picture == null) return placeholder;
    return RawImage(
      image: picture,
      fit: fit,
      filterQuality: FilterQuality.medium,
    );
  }
}
