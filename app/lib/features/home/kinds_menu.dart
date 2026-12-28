import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/models.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../shared/source_text.dart';
import 'home_controller.dart';

/// The button that says which file kinds the scan looks for. Kinds that
/// come after version 1 are listed, switched off.
class KindsMenu extends ConsumerWidget {
  const KindsMenu({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final kinds = ref.watch(homeProvider.select((h) => h.kinds));
    final all = kinds.length == scannableKinds.length;
    return MenuAnchor(
      builder: (context, menu, child) => ChipButton(
        label: all ? l.allFileTypes : l.kindsCount('${kinds.length}'),
        tooltip: l.fileTypesMenu,
        trailing: Icons.expand_more,
        height: 44,
        onPressed: () => menu.isOpen ? menu.close() : menu.open(),
      ),
      menuChildren: [
        for (final kind in scannableKinds)
          CheckboxMenuButton(
            value: kinds.contains(kind),
            closeOnActivate: false,
            onChanged: (_) => ref.read(homeProvider.notifier).toggleKind(kind),
            child: Text(kindName(l, kind)),
          ),
        for (final kind in const [Kind.audio, Kind.archive])
          CheckboxMenuButton(
            value: false,
            onChanged: null,
            child: Text(
              '${kindName(l, kind)} · ${l.afterV1}',
              style: const TextStyle(color: AjianColors.muted),
            ),
          ),
      ],
    );
  }
}
