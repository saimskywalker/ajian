import 'package:flutter/material.dart';

import '../../engine/eraser.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../../widgets/pixel_art.dart';
import 'erase_text.dart';

/// One step of Lebur Saketi, or of Rawa Rontek with its own [mark]. Takes the
/// keyboard focus when it appears, on no button, so that a key pressed for the
/// step before does nothing here.
class ErasePage extends StatefulWidget {
  const ErasePage({
    super.key,
    required this.children,
    this.title = 'Lebur Saketi',
    this.subtitle,
    this.focus,
    this.mark = const PixelArt(PixelSprite.flame, height: 36),
  });

  final String title;
  final String? subtitle;
  final List<Widget> children;

  /// What takes the focus instead of the page itself.
  final FocusNode? focus;
  final Widget mark;

  @override
  State<ErasePage> createState() => _ErasePageState();
}

class _ErasePageState extends State<ErasePage> {
  final _focus = FocusNode(skipTraversal: true);

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) (widget.focus ?? _focus).requestFocus();
    });
  }

  @override
  void dispose() {
    _focus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => Focus(
    focusNode: _focus,
    includeSemantics: false,
    child: SimplePage(
      title: widget.title,
      subtitle: widget.subtitle,
      leading: widget.mark,
      children: widget.children,
    ),
  );
}

/// The large white card of a step.
class EraseCard extends StatelessWidget {
  const EraseCard({super.key, required this.children});

  final List<Widget> children;

  @override
  Widget build(BuildContext context) => SizedBox(
    width: double.infinity,
    child: AjianCard(
      radius: 22,
      padding: const EdgeInsets.all(22),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: children,
      ),
    ),
  );
}

/// A sentence a screen reader says when it appears.
class EraseNotice extends StatelessWidget {
  const EraseNotice(this.text, {super.key, this.color = AjianColors.warning});

  final String text;
  final Color color;

  @override
  Widget build(BuildContext context) => Semantics(
    liveRegion: true,
    child: Text(
      text,
      style: TextStyle(
        fontSize: 14,
        height: 1.45,
        fontWeight: FontWeight.w600,
        color: color,
      ),
    ),
  );
}

/// Why old contents may survive, and what is out of reach in every case.
class EraseDoubts extends StatelessWidget {
  const EraseDoubts(this.doubts, {super.key});

  final List<EraseDoubt> doubts;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final muted = AjianText.muted.copyWith(height: 1.45);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (doubts.isNotEmpty) ...[
          Semantics(
            header: true,
            child: Text(
              l.lsWarnTitle,
              style: AjianText.label.copyWith(color: AjianColors.warning),
            ),
          ),
          for (final doubt in doubts)
            Padding(
              padding: const EdgeInsets.only(top: 6),
              child: Text(
                l.lsDoubt(
                  context.fmt.count(doubt.files),
                  remainsText(l, doubt.remains),
                ),
                style: const TextStyle(fontSize: 14, height: 1.45),
              ),
            ),
          const SizedBox(height: 10),
        ],
        Text(l.lsOutside, style: muted),
      ],
    );
  }
}
