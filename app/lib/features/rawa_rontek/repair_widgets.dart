import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../platform/pickers.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/pixel_art.dart';
import '../lebur_saketi/erase_widgets.dart';
import 'repair_controller.dart';

const repairMark = PixelArt(PixelSprite.pieces, height: 24);

/// Asks for a healthy video, and goes to the form with it.
void pickReference(WidgetRef ref) {
  final control = ref.read(repairProvider.notifier);
  control.pick(
    ref.read(pickersProvider).pickVideoFile,
    control.chooseReference,
  );
}

/// Asks for a folder for the new file, and goes to the form with it.
void pickPlace(WidgetRef ref) {
  final control = ref.read(repairProvider.notifier);
  control.pick(ref.read(pickersProvider).pickFolder, control.chooseFolder);
}

/// A path, written so that nothing in it is hidden.
class RepairPath extends ConsumerWidget {
  const RepairPath(this.path, {super.key});

  final String path;

  @override
  Widget build(BuildContext context, WidgetRef ref) => Text(
    ref.read(repairProvider.notifier).shown(path),
    style: AjianText.mono,
  );
}

/// Why the last choice had no effect, when it had none.
class RepairNoticeText extends ConsumerWidget {
  const RepairNoticeText({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final notice = ref.watch(repairProvider.select((flow) => flow.notice));
    if (notice == null) return const SizedBox.shrink();
    return Padding(
      padding: const EdgeInsets.only(top: 14),
      child: EraseNotice(switch (notice) {
        RepairNotice.notVideo => l.rrNotVideo,
        RepairNotice.sameFile => l.rrSameFile,
        RepairNotice.notStarted => l.rrNotStarted,
        RepairNotice.pickFailed => l.rrPickFailed,
      }),
    );
  }
}

/// A warning that must not be missed: with a sign, a frame and bold text, so
/// that it does not depend on its colour.
class RepairWarning extends StatelessWidget {
  const RepairWarning(this.text, {super.key});

  final String text;

  @override
  Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.all(12),
    decoration: BoxDecoration(
      border: Border.all(color: AjianColors.warning, width: 1.5),
      borderRadius: BorderRadius.circular(8),
    ),
    child: Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const Icon(
          Icons.warning_amber_rounded,
          size: 22,
          color: AjianColors.warning,
        ),
        const SizedBox(width: 10),
        Expanded(child: EraseNotice(text)),
      ],
    ),
  );
}

/// The title of a part of a card.
class RepairLabel extends StatelessWidget {
  const RepairLabel(this.text, {super.key});

  final String text;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.only(bottom: 4),
    child: Semantics(header: true, child: Text(text, style: AjianText.label)),
  );
}

/// The buttons at the end of a card.
class RepairActions extends StatelessWidget {
  const RepairActions(this.buttons, {super.key});

  final List<Widget> buttons;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.only(top: 18),
    child: Wrap(spacing: 10, runSpacing: 10, children: buttons),
  );
}
