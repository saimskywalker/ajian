import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../theme/tokens.dart';
import '../../util/format.dart';
import 'item_tile.dart';
import 'results_controller.dart';

/// The found files, as a grid or a list. Both build only what is on
/// screen and ask the controller for items by index, so the number of
/// results does not matter.
class ItemsView extends ConsumerWidget {
  const ItemsView({super.key, required this.sessionId});

  final String sessionId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final results = ref.watch(resultsProvider);
    final controller = ref.read(resultsProvider.notifier);
    final total = results.counts.total;
    if (!results.loaded) return const SizedBox.shrink();
    if (total == 0) {
      final nothingAtAll = results.overall.total == 0;
      return Center(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(
              nothingAtAll ? l.emptyNothing : l.emptyFilter,
              style: AjianText.muted.copyWith(fontSize: 15),
            ),
            if (!nothingAtAll) ...[
              const SizedBox(height: 12),
              OutlinedButton(
                onPressed: controller.clearFilters,
                child: Text(l.clearFilters),
              ),
            ],
          ],
        ),
      );
    }
    if (results.view == ResultsView.list) {
      return Column(
        children: [
          const ItemListHeader(),
          Expanded(
            child: ListView.builder(
              // A new key per query starts the scroll at the top again.
              key: ValueKey('list ${results.query.key}'),
              itemCount: total,
              itemExtent: 48,
              itemBuilder: (context, index) =>
                  ItemRow(sessionId: sessionId, item: controller.itemAt(index)),
            ),
          ),
        ],
      );
    }
    return GridView.builder(
      key: ValueKey('grid ${results.query.key}'),
      padding: const EdgeInsets.only(bottom: 12),
      gridDelegate: const SliverGridDelegateWithMaxCrossAxisExtent(
        maxCrossAxisExtent: 176,
        mainAxisExtent: 196,
        crossAxisSpacing: 12,
        mainAxisSpacing: 12,
      ),
      itemCount: total,
      itemBuilder: (context, index) =>
          ItemTile(sessionId: sessionId, item: controller.itemAt(index)),
    );
  }
}
