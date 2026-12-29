import 'package:flutter/material.dart' hide Badge;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/models.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/health_badge.dart';
import '../preview/preview_dialog.dart';
import '../scan/session_controller.dart';
import '../shared/source_text.dart';
import 'item_thumb.dart';
import 'results_controller.dart';

/// The date of an item and where it came from: "17 Agu 2024 14.30 ·
/// dari foto".
String itemDateLine(BuildContext context, FoundItem item, SourceKind? source) {
  final l = context.l10n;
  final modified = item.modified;
  final from = [
    if (modified != null)
      provenanceText(l, modified.from, kind: item.kind, source: source),
    if (item.name?.from == Provenance.derived) l.provDerived,
  ].join(', ');
  if (modified == null) return from;
  final date = context.fmt.dateTime(modified.value).replaceFirst(',', '');
  return from.isEmpty ? date : '$date · $from';
}

/// The name of an item, with a mark in front when Ajian built it. The mark
/// comes first, so a long name cannot push it out.
class _ItemName extends StatelessWidget {
  const _ItemName({
    required this.item,
    required this.style,
    this.readMark = true,
  });

  final FoundItem item;
  final TextStyle style;

  /// Whether a screen reader reads the mark. Not where a text says the same.
  final bool readMark;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    return Row(
      children: [
        if (item.name?.from == Provenance.derived)
          Padding(
            padding: const EdgeInsets.only(right: 4),
            child: Tooltip(
              message: l.provDerived,
              excludeFromSemantics: true,
              child: Icon(
                Icons.drive_file_rename_outline,
                size: 14,
                color: AjianColors.soft,
                semanticLabel: readMark ? l.provDerived : null,
              ),
            ),
          ),
        Expanded(
          child: Text(
            itemName(l, item),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: style,
          ),
        ),
      ],
    );
  }
}

/// The tick box of an item. Broken files cannot be chosen.
class SelectBox extends ConsumerWidget {
  const SelectBox({super.key, required this.item});

  final FoundItem item;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final chosen = ref.watch(selectionProvider.select((s) => s.contains(item)));
    final allowed = item.badge != Badge.broken;
    return Semantics(
      label: context.l10n.selectItem(itemName(context.l10n, item)),
      checked: chosen,
      enabled: allowed,
      child: InkWell(
        onTap: allowed
            ? () => ref.read(selectionProvider.notifier).toggle(item)
            : null,
        borderRadius: BorderRadius.circular(8),
        child: Padding(
          padding: const EdgeInsets.all(8),
          child: Container(
            width: 20,
            height: 20,
            decoration: BoxDecoration(
              color: chosen ? AjianColors.primary : AjianColors.white,
              borderRadius: BorderRadius.circular(6),
              border: Border.all(
                color: chosen ? AjianColors.primary : AjianColors.lineStrong,
                width: 1.5,
              ),
            ),
            child: chosen
                ? const Icon(Icons.check, size: 14, color: Colors.white)
                : null,
          ),
        ),
      ),
    );
  }
}

/// One file in the grid. A click, Enter or Space opens the preview.
class ItemTile extends ConsumerWidget {
  const ItemTile({super.key, required this.sessionId, required this.item});

  final String sessionId;

  /// `null` while the page that holds it is on the way.
  final FoundItem? item;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final item = this.item;
    if (item == null) return const _Skeleton();
    final l = context.l10n;
    final source = ref.watch(
      sessionProvider.select((s) => s?.info.source.kind),
    );
    return Material(
      color: AjianColors.white,
      clipBehavior: Clip.antiAlias,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(14),
        side: const BorderSide(color: AjianColors.line),
      ),
      child: Stack(
        children: [
          Tooltip(
            message: l.previewTip,
            waitDuration: const Duration(seconds: 1),
            child: InkWell(
              onTap: () => showPreviewDialog(context, sessionId, item),
              focusColor: AjianColors.selected,
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  SizedBox(
                    height: 92,
                    child: ItemThumb(sessionId: sessionId, item: item),
                  ),
                  Padding(
                    padding: const EdgeInsets.fromLTRB(10, 8, 10, 0),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        _ItemName(
                          item: item,
                          // The line below says it.
                          readMark: false,
                          style: TextStyle(
                            fontSize: 12.5,
                            fontWeight: FontWeight.w600,
                            fontStyle: item.name == null
                                ? FontStyle.italic
                                : FontStyle.normal,
                          ),
                        ),
                        const SizedBox(height: 4),
                        SizedBox(
                          height: 32,
                          child: Text(
                            itemDateLine(context, item, source),
                            maxLines: 2,
                            overflow: TextOverflow.ellipsis,
                            style: AjianText.small.copyWith(
                              fontSize: 11.5,
                              height: 1.35,
                            ),
                          ),
                        ),
                        const SizedBox(height: 5),
                        HealthBadge(
                          badge: item.badge,
                          text: badgeText(context, item),
                        ),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ),
          Positioned(top: 0, left: 0, child: SelectBox(item: item)),
        ],
      ),
    );
  }
}

class _Skeleton extends StatelessWidget {
  const _Skeleton();

  @override
  Widget build(BuildContext context) => DecoratedBox(
    decoration: BoxDecoration(
      color: AjianColors.panel,
      borderRadius: BorderRadius.circular(14),
      border: Border.all(color: AjianColors.line),
    ),
  );
}

class ItemListHeader extends StatelessWidget {
  const ItemListHeader({super.key});

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    const style = TextStyle(
      fontSize: 12.5,
      fontWeight: FontWeight.w600,
      color: AjianColors.muted,
    );
    return Container(
      height: 34,
      decoration: const BoxDecoration(
        border: Border(bottom: BorderSide(color: AjianColors.line)),
      ),
      child: Row(
        children: [
          const SizedBox(width: 40),
          Expanded(flex: 5, child: Text(l.listName, style: style)),
          Expanded(flex: 4, child: Text(l.listFolder, style: style)),
          Expanded(flex: 3, child: Text(l.listDate, style: style)),
          SizedBox(width: 76, child: Text(l.listSize, style: style)),
          Expanded(flex: 4, child: Text(l.listHealth, style: style)),
        ],
      ),
    );
  }
}

/// One file in the list view.
class ItemRow extends StatelessWidget {
  const ItemRow({super.key, required this.sessionId, required this.item});

  final String sessionId;
  final FoundItem? item;

  @override
  Widget build(BuildContext context) {
    final item = this.item;
    if (item == null) return const SizedBox.shrink();
    final l = context.l10n;
    final fmt = context.fmt;
    final modified = item.modified;
    Widget cell(String text, {bool mono = false}) => Padding(
      padding: const EdgeInsets.only(right: 10),
      child: Text(
        text,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: mono
            ? AjianText.mono
            : const TextStyle(fontSize: 13, fontWeight: FontWeight.w400),
      ),
    );
    return DecoratedBox(
      decoration: const BoxDecoration(
        border: Border(bottom: BorderSide(color: Color(0xFFF0EBE2))),
      ),
      child: Row(
        children: [
          SizedBox(width: 40, child: SelectBox(item: item)),
          Expanded(
            child: InkWell(
              onTap: () => showPreviewDialog(context, sessionId, item),
              child: Row(
                children: [
                  Expanded(
                    flex: 5,
                    child: Padding(
                      padding: const EdgeInsets.only(right: 10),
                      child: _ItemName(
                        item: item,
                        style: const TextStyle(
                          fontSize: 13,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                  ),
                  Expanded(
                    flex: 4,
                    child: cell(
                      item.folder?.value ?? l.withoutFolder,
                      mono: item.folder != null,
                    ),
                  ),
                  Expanded(
                    flex: 3,
                    child: cell(
                      modified == null ? '' : fmt.date(modified.value),
                    ),
                  ),
                  SizedBox(width: 76, child: cell(fmt.bytes(item.size))),
                  Expanded(
                    flex: 4,
                    child: Align(
                      alignment: Alignment.centerLeft,
                      child: HealthBadge(
                        badge: item.badge,
                        text: badgeText(context, item),
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}
