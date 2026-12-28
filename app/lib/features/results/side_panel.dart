import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/models.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import 'results_controller.dart';

/// The left panel of the results: the original folder tree, or the days
/// on which the files were made.
class SidePanelView extends ConsumerWidget {
  const SidePanelView({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final panel = ref.watch(resultsProvider.select((r) => r.panel));
    final controller = ref.read(resultsProvider.notifier);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            _Tab(
              text: l.foldersTitle,
              on: panel == SidePanel.folders,
              onTap: () => controller.setPanel(SidePanel.folders),
            ),
            const SizedBox(width: 4),
            _Tab(
              text: l.timelineTitle,
              on: panel == SidePanel.timeline,
              onTap: () => controller.setPanel(SidePanel.timeline),
            ),
          ],
        ),
        const SizedBox(height: 6),
        Expanded(
          child: SingleChildScrollView(
            child: panel == SidePanel.folders
                ? const _Folders()
                : const _Timeline(),
          ),
        ),
      ],
    );
  }
}

class _Tab extends StatelessWidget {
  const _Tab({required this.text, required this.on, required this.onTap});

  final String text;
  final bool on;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) => Semantics(
    button: true,
    selected: on,
    child: InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(8),
      child: Container(
        height: 32,
        padding: const EdgeInsets.symmetric(horizontal: 8),
        alignment: Alignment.center,
        decoration: BoxDecoration(
          color: on ? AjianColors.navActive : null,
          borderRadius: BorderRadius.circular(8),
        ),
        child: Text(
          text,
          style: TextStyle(
            fontSize: 12.5,
            fontWeight: FontWeight.w600,
            color: on ? AjianColors.ink : AjianColors.muted,
          ),
        ),
      ),
    ),
  );
}

class _Row extends StatelessWidget {
  const _Row({
    required this.label,
    required this.count,
    required this.on,
    required this.onTap,
    this.depth = 0,
  });

  final String label;
  final int count;
  final bool on;
  final VoidCallback onTap;
  final int depth;

  @override
  Widget build(BuildContext context) => Semantics(
    button: true,
    selected: on,
    child: InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(8),
      child: Container(
        constraints: const BoxConstraints(minHeight: 34),
        padding: EdgeInsets.fromLTRB(8 + depth * 14, 6, 8, 6),
        decoration: BoxDecoration(
          color: on ? AjianColors.selected : null,
          borderRadius: BorderRadius.circular(8),
        ),
        child: Row(
          children: [
            Expanded(
              child: Text(
                label,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: 13.5,
                  fontWeight: on ? FontWeight.w600 : FontWeight.w400,
                ),
              ),
            ),
            const SizedBox(width: 6),
            Text(
              context.fmt.count(count),
              style: TextStyle(
                fontSize: 13.5,
                fontWeight: on ? FontWeight.w600 : FontWeight.w400,
                color: on ? AjianColors.ink : AjianColors.muted,
              ),
            ),
          ],
        ),
      ),
    ),
  );
}

class _Folders extends ConsumerWidget {
  const _Folders();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final tree = ref.watch(foldersProvider).value;
    if (tree == null) return const SizedBox.shrink();
    final query = ref.watch(resultsProvider.select((r) => r.query));
    final controller = ref.read(resultsProvider.notifier);

    List<Widget> rows(List<FolderNode> nodes, int depth) => [
      for (final node in nodes) ...[
        _Row(
          label: node.name,
          count: node.count,
          depth: depth,
          on: query.folder == node.path,
          onTap: () => controller.update(
            (q) => q.copyWith(folder: node.path, withoutFolder: false),
          ),
        ),
        ...rows(node.children, depth + 1),
      ],
    ];

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _Row(
          label: l.allItems,
          count: tree.total,
          on: query.folder == null && !query.withoutFolder,
          onTap: () => controller.update(
            (q) => q.copyWith(folder: null, withoutFolder: false),
          ),
        ),
        ...rows(tree.roots, 0),
        if (tree.withoutFolder > 0) ...[
          _Row(
            label: l.withoutFolder,
            count: tree.withoutFolder,
            on: query.withoutFolder,
            onTap: () => controller.update(
              (q) => q.copyWith(folder: null, withoutFolder: true),
            ),
          ),
          Padding(
            padding: const EdgeInsets.fromLTRB(8, 8, 8, 0),
            child: Text(
              l.withoutFolderNote,
              style: AjianText.small.copyWith(height: 1.5),
            ),
          ),
        ],
      ],
    );
  }
}

class _Timeline extends ConsumerWidget {
  const _Timeline();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final days = ref.watch(timelineProvider).value ?? const [];
    final chosen = ref.watch(resultsProvider.select((r) => r.query.day));
    final controller = ref.read(resultsProvider.notifier);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final bucket in days)
          _Row(
            label: context.fmt.date(bucket.day),
            count: bucket.count,
            on: chosen == bucket.day,
            onTap: () => controller.update(
              (q) => q.copyWith(day: chosen == bucket.day ? null : bucket.day),
            ),
          ),
      ],
    );
  }
}
