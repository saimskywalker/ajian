import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/models.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import 'results_controller.dart';

/// Smart collections: events, cameras, WhatsApp media, screenshots and
/// documents, one press each.
class CollectionsRow extends ConsumerWidget {
  const CollectionsRow({super.key});

  static String _label(BuildContext context, SmartCollection c) {
    final l = context.l10n;
    final fmt = context.fmt;
    final count = fmt.count(c.count);
    switch (c.type) {
      case CollectionType.event:
        final date = fmt.date(c.day ?? DateTime.utc(1970));
        return c.videos == 0
            ? l.collectionEventPhotos(date, fmt.count(c.photos))
            : l.collectionEvent(date, fmt.count(c.photos), fmt.count(c.videos));
      case CollectionType.camera:
        return l.collectionCamera(c.label ?? '', count);
      case CollectionType.whatsapp:
        return l.collectionWhatsapp(count);
      case CollectionType.screenshots:
        return l.collectionScreenshots(count);
      case CollectionType.documents:
        return l.collectionDocuments(count);
    }
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final collections = ref.watch(collectionsProvider).value ?? const [];
    if (collections.isEmpty) return const SizedBox.shrink();
    final chosen = ref.watch(
      resultsProvider.select((r) => r.query.collectionId),
    );
    return Padding(
      padding: const EdgeInsets.only(top: 12),
      child: SizedBox(
        height: 36,
        child: Row(
          children: [
            Text(context.l10n.collectionsTitle, style: AjianText.label),
            const SizedBox(width: 12),
            Expanded(
              child: ListView.separated(
                scrollDirection: Axis.horizontal,
                itemCount: collections.length,
                separatorBuilder: (_, _) => const SizedBox(width: 8),
                itemBuilder: (context, i) {
                  final c = collections[i];
                  final on = c.id == chosen;
                  return ChipButton(
                    label: _label(context, c),
                    selected: on,
                    onPressed: () => ref
                        .read(resultsProvider.notifier)
                        .update(
                          (q) => q.copyWith(collectionId: on ? null : c.id),
                        ),
                  );
                },
              ),
            ),
          ],
        ),
      ),
    );
  }
}
