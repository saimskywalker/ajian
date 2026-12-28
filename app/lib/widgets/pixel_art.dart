import 'package:flutter/widgets.dart';

/// A small picture stored as rows of palette letters, `.` for nothing.
class PixelSprite {
  const PixelSprite(this.rows);

  final List<String> rows;

  int get width => rows.first.length;
  int get height => rows.length;

  /// The logo: a gunungan (kayon), 19 by 22 pixels.
  static const gunungan = PixelSprite([
    '.........a.........',
    '........aba........',
    '........aba........',
    '.......abcba.......',
    '.......abcba.......',
    '......abdefba......',
    '.....abefgfeba.....',
    '....abfefgfefba....',
    '...abffeegeeffba...',
    '...abedffgfffeba...',
    '..abfefffgfffefba..',
    '.abffeeeegeeeeffba.',
    '.abfefffdgffffedba.',
    '.abfeffffgfdffefba.',
    '.abfeeeeegeeeeefba.',
    '.abdfffffgdfffffba.',
    '..abffdffgfffdfba..',
    '.abbbbbbbbbbbbbbba.',
    '..ahhhhbbbbbhhhha..',
    '..ahhhhbaaabhhhha..',
    '..ahhhhbaaabhhhha..',
    'aaaaaaaaaaaaaaaaaaa',
  ]);

  /// Pancasona: a sprout rising from the earth.
  static const sprout = PixelSprite([
    '....f....',
    '...fff...',
    '..f.f.f..',
    '....f....',
    '.dd.f.dd.',
    '..ddfdd..',
    '....f....',
    'ggggggggg',
    'ggggggggg',
  ]);

  /// Rawa Rontek: two pieces that lock together again.
  static const pieces = PixelSprite([
    'bbbb..bbbb',
    'bbbb..bbbb',
    'bbbbb..bbb',
    'bbbbb..bbb',
    'bbbb..bbbb',
    'bbbb..bbbb',
  ]);

  /// Lebur Saketi: a flame.
  static const flame = PixelSprite([
    '....h....',
    '....hh...',
    '...hhh...',
    '..hhihh..',
    '..hiiih..',
    '.hhieihh.',
    '.hiieeih.',
    '.hieeeih.',
    '..hhhhh..',
  ]);
}

const _palette = <String, Color>{
  'a': Color(0xFF3B2A1A),
  'b': Color(0xFFD9A441),
  'c': Color(0xFFF6EAD0),
  'd': Color(0xFF2C6B4D),
  'e': Color(0xFFF3C55A),
  'f': Color(0xFF3F8F68),
  'g': Color(0xFF7A5534),
  'h': Color(0xFFC9472F),
  'i': Color(0xFFE8833A),
};

/// Draws a [PixelSprite] with hard edges at the given height.
class PixelArt extends StatelessWidget {
  const PixelArt(this.sprite, {super.key, required this.height, this.label});

  final PixelSprite sprite;
  final double height;

  /// What a screen reader says. Without it the picture is decoration.
  final String? label;

  @override
  Widget build(BuildContext context) {
    final picture = CustomPaint(
      size: Size(height * sprite.width / sprite.height, height),
      painter: _PixelPainter(sprite),
    );
    return label == null
        ? ExcludeSemantics(child: picture)
        : Semantics(label: label, image: true, child: picture);
  }
}

class _PixelPainter extends CustomPainter {
  const _PixelPainter(this.sprite);

  final PixelSprite sprite;

  @override
  void paint(Canvas canvas, Size size) {
    final cell = size.height / sprite.height;
    final paint = Paint()..isAntiAlias = false;
    for (var y = 0; y < sprite.height; y++) {
      final row = sprite.rows[y];
      for (var x = 0; x < row.length; x++) {
        final color = _palette[row[x]];
        if (color == null) continue;
        paint.color = color;
        // A hair of overlap hides seams at sizes that are not a multiple
        // of the grid.
        canvas.drawRect(
          Rect.fromLTWH(x * cell, y * cell, cell + 0.4, cell + 0.4),
          paint,
        );
      }
    }
  }

  @override
  bool shouldRepaint(_PixelPainter oldDelegate) => oldDelegate.sprite != sprite;
}
