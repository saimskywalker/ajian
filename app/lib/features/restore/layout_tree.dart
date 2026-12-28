import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/models.dart';
import '../../theme/tokens.dart';
import '../results/results_controller.dart';
import '../scan/session_controller.dart';
import 'restore_controller.dart';

/// The folder tree a restore would write, as text.
///
/// The folder names (`_Tanpa folder`, `_Sebagian`, `Foto`) and the report
/// file are part of the restore format, the same in every language.
String layoutTreeText({
  required RestoreLayout layout,
  required String sessionFolder,
  required List<String> topFolders,
  required bool hasCarved,
  required bool includePartial,
  required Set<Kind> kinds,
}) {
  final entries = <String>[
    ...switch (layout) {
      RestoreLayout.original => [
        for (final folder in topFolders.take(4)) '$folder/',
        if (hasCarved) '_Tanpa folder/',
      ],
      RestoreLayout.byKindAndDate => [
        if (kinds.contains(Kind.photo)) 'Foto/2024-08/',
        if (kinds.contains(Kind.video)) 'Video/2024-08/',
        if (kinds.contains(Kind.document)) 'Dokumen/2024-08/',
      ],
      RestoreLayout.flat => ['DSC09812.JPG', 'C0044.MP4', '…'],
    },
    if (includePartial) '_Sebagian/',
    'laporan-pemulihan.csv',
  ];
  final lines = ['$sessionFolder/'];
  for (var i = 0; i < entries.length; i++) {
    lines.add('${i == entries.length - 1 ? '└─' : '├─'} ${entries[i]}');
  }
  return lines.join('\n');
}

class LayoutTree extends ConsumerWidget {
  const LayoutTree({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final session = ref.watch(sessionProvider.select((s) => s?.info));
    if (session == null) return const SizedBox.shrink();
    final options = ref.watch(restoreOptionsProvider);
    final tree = ref.watch(foldersProvider).value;
    final kinds = ref.watch(
      resultsProvider.select((r) => r.overall.byKind.keys.toSet()),
    );
    final day = session.startedAt;
    String two(int v) => v.toString().padLeft(2, '0');
    return Container(
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: AjianColors.panel,
        borderRadius: BorderRadius.circular(12),
      ),
      child: SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: Text(
          layoutTreeText(
            layout: options.layout,
            sessionFolder:
                'Ajian ${day.year}-${two(day.month)}-${two(day.day)} '
                '${session.name}',
            topFolders: [...?tree?.roots.map((n) => n.name)],
            hasCarved: (tree?.withoutFolder ?? 0) > 0,
            includePartial: options.includePartial,
            kinds: kinds,
          ),
          style: AjianText.mono.copyWith(
            fontSize: 11.5,
            color: const Color(0xFF2E2A25),
          ),
        ),
      ),
    );
  }
}
