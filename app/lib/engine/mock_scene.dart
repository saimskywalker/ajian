import 'dart:math' as math;
import 'dart:typed_data';

import 'models.dart';

/// Draws a stand-in picture for a mock item, pixel by pixel: a sky, a sun
/// and two hills for photos and videos, a page of grey lines for
/// documents. The same [seed] always gives the same picture.
///
/// For a partial file the rows below [intactFraction] are grey stripes, as
/// a decoder shows them when the data was overwritten.
PreviewImage paintScene({
  required int seed,
  required Kind kind,
  required int width,
  required int height,
  double intactFraction = 1,
  int frame = 0,
}) {
  final rgba = Uint8List(width * height * 4);
  final random = math.Random(seed);
  if (kind == Kind.document) {
    _paintPage(rgba, width, height, random);
  } else {
    _paintLandscape(rgba, width, height, random, kind == Kind.video, frame);
  }
  if (intactFraction < 1) {
    _paintDamage(rgba, width, height, intactFraction, seed);
  }
  return PreviewImage(width: width, height: height, rgba: rgba);
}

const _skies = [
  [0xC9, 0xD8, 0xC8],
  [0xE2, 0xD2, 0xB0],
  [0xB6, 0xC4, 0xCF],
  [0xD6, 0xC3, 0xA0],
  [0xC3, 0xD3, 0xC9],
  [0xE6, 0xD7, 0xB8],
  [0xCF, 0xDC, 0xCF],
  [0xE0, 0xCF, 0xAE],
];

const _hills = [
  [0x7F, 0x9C, 0x86],
  [0x9A, 0x8B, 0x63],
  [0x6E, 0x8A, 0x7C],
  [0xA7, 0x8F, 0x62],
];

void _put(Uint8List rgba, int index, int r, int g, int b) {
  rgba[index] = r;
  rgba[index + 1] = g;
  rgba[index + 2] = b;
  rgba[index + 3] = 255;
}

void _paintLandscape(
  Uint8List rgba,
  int width,
  int height,
  math.Random random,
  bool dark,
  int frame,
) {
  final sky = _skies[random.nextInt(_skies.length)];
  final far = _hills[random.nextInt(_hills.length)];
  final near = _hills[random.nextInt(_hills.length)];
  final sunX = width * (0.2 + random.nextDouble() * 0.6 + frame * 0.04);
  final sunY = height * (0.22 + random.nextDouble() * 0.2);
  final sunR = height * (0.08 + random.nextDouble() * 0.05);
  final phaseA = random.nextDouble() * math.pi * 2 + frame * 0.5;
  final phaseB = random.nextDouble() * math.pi * 2 + frame * 0.8;
  final baseA = 0.52 + random.nextDouble() * 0.1;
  final baseB = 0.7 + random.nextDouble() * 0.08;
  final dim = dark ? 0.82 : 1.0;

  final farLine = List<double>.generate(
    width,
    (x) => height * (baseA + 0.07 * math.sin(x / width * math.pi * 2 + phaseA)),
  );
  final nearLine = List<double>.generate(
    width,
    (x) => height * (baseB + 0.05 * math.sin(x / width * math.pi * 3 + phaseB)),
  );

  for (var y = 0; y < height; y++) {
    final lift = 1 + 0.12 * (1 - y / height);
    for (var x = 0; x < width; x++) {
      List<int> c;
      var shade = dim;
      if (y >= nearLine[x]) {
        c = near;
        shade *= 0.86;
      } else if (y >= farLine[x]) {
        c = far;
      } else {
        final dx = x - sunX;
        final dy = y - sunY;
        if (dx * dx + dy * dy <= sunR * sunR) {
          c = const [0xF6, 0xEA, 0xD0];
        } else {
          c = sky;
          shade *= lift;
        }
      }
      _put(
        rgba,
        (y * width + x) * 4,
        (c[0] * shade).clamp(0, 255).toInt(),
        (c[1] * shade).clamp(0, 255).toInt(),
        (c[2] * shade).clamp(0, 255).toInt(),
      );
    }
  }
}

void _paintPage(Uint8List rgba, int width, int height, math.Random random) {
  final marginX = (width * 0.16).round();
  final marginY = (height * 0.1).round();
  final lineGap = math.max(3, (height * 0.075).round());
  final lineHeight = math.max(1, (lineGap * 0.32).round());
  final lengths = <int, double>{};
  for (var y = 0; y < height; y++) {
    for (var x = 0; x < width; x++) {
      final onPage =
          x >= marginX - 6 &&
          x < width - marginX + 6 &&
          y >= marginY - 4 &&
          y < height;
      var r = 0xE9, g = 0xE3, b = 0xD6;
      if (onPage) {
        r = 0xFD;
        g = 0xFC;
        b = 0xF9;
        final row = (y - marginY) ~/ lineGap;
        final within = (y - marginY) % lineGap;
        if (y >= marginY + 4 && row >= 0 && within < lineHeight) {
          final share = lengths.putIfAbsent(
            row,
            () => row == 0 ? 0.55 : 0.6 + random.nextDouble() * 0.4,
          );
          final end = marginX + (width - marginX * 2) * share;
          if (x >= marginX && x < end) {
            final v = row == 0 ? 0x8C : 0xC9;
            r = v;
            g = v - 4;
            b = v - 10;
          }
        }
      }
      _put(rgba, (y * width + x) * 4, r, g, b);
    }
  }
}

void _paintDamage(
  Uint8List rgba,
  int width,
  int height,
  double intactFraction,
  int seed,
) {
  final random = math.Random(seed ^ 0x5bd1e995);
  final first = (height * intactFraction.clamp(0, 1)).floor();
  for (var y = first; y < height; y++) {
    if ((y - first) % 3 == 0) random.nextInt(8);
    final base = 0xB4 + ((y - first) ~/ 3 % 2) * 0x14 + random.nextInt(10);
    for (var x = 0; x < width; x++) {
      _put(rgba, (y * width + x) * 4, base, base - 4, base - 10);
    }
  }
}
