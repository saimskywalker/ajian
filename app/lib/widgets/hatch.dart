import 'package:flutter/widgets.dart';

/// Diagonal stripes: the look of "nothing to show here" in the mockups.
class Hatch extends StatelessWidget {
  const Hatch({
    super.key,
    this.a = const Color(0xFFCFC8BC),
    this.b = const Color(0xFFDDD7CC),
    this.stripe = 8,
    this.child,
  });

  final Color a;
  final Color b;
  final double stripe;
  final Widget? child;

  @override
  Widget build(BuildContext context) => ClipRect(
    child: CustomPaint(painter: _HatchPainter(a, b, stripe), child: child),
  );
}

class _HatchPainter extends CustomPainter {
  const _HatchPainter(this.a, this.b, this.stripe);

  final Color a;
  final Color b;
  final double stripe;

  @override
  void paint(Canvas canvas, Size size) {
    canvas.drawRect(Offset.zero & size, Paint()..color = b);
    final paint = Paint()
      ..color = a
      ..strokeWidth = stripe * 0.7071;
    final step = stripe * 2 * 1.4142;
    for (var x = -size.height; x < size.width + step; x += step) {
      canvas.drawLine(
        Offset(x, size.height),
        Offset(x + size.height, 0),
        paint,
      );
    }
  }

  @override
  bool shouldRepaint(_HatchPainter old) =>
      old.a != a || old.b != b || old.stripe != stripe;
}
