import 'package:flutter/material.dart';

import '../theme/tokens.dart';

/// A square button with only an icon. [label] is what a screen reader
/// says and what the tooltip shows.
class SquareIconButton extends StatelessWidget {
  const SquareIconButton({
    super.key,
    required this.icon,
    required this.label,
    required this.onPressed,
    this.size = 44,
    this.outlined = true,
  });

  final IconData icon;
  final String label;
  final VoidCallback? onPressed;
  final double size;
  final bool outlined;

  @override
  Widget build(BuildContext context) => SizedBox(
    width: size,
    height: size,
    child: IconButton(
      onPressed: onPressed,
      tooltip: label,
      icon: Icon(icon, size: 20),
      padding: EdgeInsets.zero,
      style: outlined
          ? IconButton.styleFrom(
              backgroundColor: AjianColors.white,
              side: const BorderSide(color: AjianColors.line),
              shape: RoundedRectangleBorder(
                borderRadius: BorderRadius.circular(size >= 44 ? 12 : 10),
              ),
            )
          : null,
    ),
  );
}

/// The small outlined button used for filters: 36 px high.
class ChipButton extends StatelessWidget {
  const ChipButton({
    super.key,
    required this.label,
    this.onPressed,
    this.trailing,
    this.tooltip,
    this.selected = false,
    this.height = 36,
  });

  final String label;
  final VoidCallback? onPressed;
  final IconData? trailing;
  final String? tooltip;
  final bool selected;
  final double height;

  @override
  Widget build(BuildContext context) {
    final button = OutlinedButton(
      onPressed: onPressed,
      style: OutlinedButton.styleFrom(
        minimumSize: Size(0, height),
        fixedSize: Size.fromHeight(height),
        padding: const EdgeInsets.symmetric(horizontal: 12),
        backgroundColor: selected ? AjianColors.selected : null,
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
        textStyle: const TextStyle(fontFamily: AjianFonts.ui, fontSize: 13.5),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Flexible(child: Text(label, overflow: TextOverflow.ellipsis)),
          if (trailing != null) ...[
            const SizedBox(width: 6),
            Icon(trailing, size: 16),
          ],
        ],
      ),
    );
    return tooltip == null ? button : Tooltip(message: tooltip, child: button);
  }
}

/// A small grey tag, such as "Segera".
class Tag extends StatelessWidget {
  const Tag(this.text, {super.key});

  final String text;

  @override
  Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
    decoration: BoxDecoration(
      color: AjianColors.line,
      borderRadius: BorderRadius.circular(5),
    ),
    child: Text(
      text,
      style: const TextStyle(
        fontSize: 11,
        fontWeight: FontWeight.w600,
        color: AjianColors.soft,
      ),
    ),
  );
}

/// A white card with the border and radius of the mockups.
class AjianCard extends StatelessWidget {
  const AjianCard({
    super.key,
    required this.child,
    this.padding = const EdgeInsets.all(18),
    this.radius = 18,
    this.color = AjianColors.white,
    this.shadow = false,
  });

  final Widget child;
  final EdgeInsetsGeometry padding;
  final double radius;
  final Color color;
  final bool shadow;

  @override
  Widget build(BuildContext context) => Container(
    padding: padding,
    decoration: BoxDecoration(
      color: color,
      border: Border.all(color: AjianColors.line),
      borderRadius: BorderRadius.circular(radius),
      boxShadow: shadow
          ? const [
              BoxShadow(
                color: Color(0x0A1F1D1A),
                blurRadius: 2,
                offset: Offset(0, 1),
              ),
              BoxShadow(
                color: Color(0x0D1F1D1A),
                blurRadius: 24,
                offset: Offset(0, 6),
              ),
            ]
          : null,
    ),
    child: child,
  );
}

/// A page with a serif title, centred and at most [maxWidth] wide.
class SimplePage extends StatelessWidget {
  const SimplePage({
    super.key,
    required this.title,
    required this.children,
    this.subtitle,
    this.maxWidth = 760,
    this.leading,
  });

  final String title;
  final String? subtitle;
  final List<Widget> children;
  final double maxWidth;
  final Widget? leading;

  @override
  Widget build(BuildContext context) => SingleChildScrollView(
    padding: const EdgeInsets.fromLTRB(32, 40, 32, 48),
    child: Center(
      child: ConstrainedBox(
        constraints: BoxConstraints(maxWidth: maxWidth),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                if (leading != null) ...[leading!, const SizedBox(width: 14)],
                Expanded(
                  child: Semantics(
                    header: true,
                    child: Text(title, style: AjianText.pageTitle),
                  ),
                ),
              ],
            ),
            if (subtitle != null) ...[
              const SizedBox(height: 6),
              Text(subtitle!, style: AjianText.muted.copyWith(fontSize: 15)),
            ],
            const SizedBox(height: 24),
            ...children,
          ],
        ),
      ),
    ),
  );
}

/// A text with an icon before it that only repeats what the text says.
class NoteWithIcon extends StatelessWidget {
  const NoteWithIcon({
    super.key,
    required this.icon,
    required this.text,
    required this.style,
  });

  final IconData icon;
  final String text;
  final TextStyle style;

  @override
  Widget build(BuildContext context) => Row(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Icon(icon, size: 20, color: style.color),
      const SizedBox(width: 8),
      Expanded(child: Text(text, style: style)),
    ],
  );
}
