import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/eraser.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../util/log.dart';
import 'erase_controller.dart';
import 'erase_text.dart';
import 'erase_widgets.dart';

/// One of the engine's lists, a page at a time.
class EraseList extends ConsumerStatefulWidget {
  EraseList({
    required this.job,
    required this.part,
    required this.total,
    this.onShown,
  }) : super(key: ValueKey((job, part)));

  static const pageSize = 100;

  final int job;
  final ErasePart part;
  final int total;

  /// Called when the first rows are on screen.
  final VoidCallback? onShown;

  @override
  ConsumerState<EraseList> createState() => _EraseListState();
}

class _EraseListState extends ConsumerState<EraseList> {
  final List<EraseEntry> _rows = [];
  bool _loading = false;
  bool _failed = false;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    if (_loading) return;
    _loading = true;
    try {
      final rows = await ref
          .read(eraserProvider)!
          .page(
            widget.job,
            widget.part,
            offset: _rows.length,
            limit: EraseList.pageSize,
          );
      if (!mounted) return;
      final first = _rows.isEmpty;
      setState(() {
        _rows.addAll(rows);
        // Rows that were promised and do not come are missing, not few.
        _failed = rows.isEmpty && _rows.length < widget.total;
      });
      if (first && rows.isNotEmpty) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) widget.onShown?.call();
        });
      }
    } on Object catch (error) {
      logError('the list', error);
      if (mounted) setState(() => _failed = true);
    } finally {
      _loading = false;
    }
  }

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final left = widget.total - _rows.length;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        for (final row in _rows) _Row(row),
        if (_failed) ...[
          EraseNotice(l.lsListFailed),
          TextButton(onPressed: _load, child: Text(l.lsRetry)),
        ] else if (left > 0 && _rows.isNotEmpty)
          TextButton(
            onPressed: _load,
            child: Text(l.lsShowMore(context.fmt.count(left))),
          ),
      ],
    );
  }
}

class _Row extends StatelessWidget {
  const _Row(this.entry);

  final EraseEntry entry;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final (icon, kind) = switch (entry.kind) {
      EraseKind.file => (Icons.insert_drive_file_outlined, l.lsKindFile),
      EraseKind.folder => (Icons.folder_outlined, l.lsKindFolder),
      EraseKind.link => (Icons.link, l.lsKindLink),
      null => (Icons.block, l.lsKindSkipped),
    };
    final kept = entry.outcome == 'kept';
    final what = [
      if (entry.outcome != null) outcomeText(l, entry),
      if (entry.kind == EraseKind.file) context.fmt.bytes(entry.size),
      if (entry.outcome == null && entry.kind == EraseKind.link) l.lsLinkNote,
    ].join(' · ');
    final notes = [
      if (entry.why case final why?) reasonText(l, why),
      for (final remains in entry.remains) remainsText(l, remains),
      if (entry.leftAs case final path?) l.lsLeftAs(path),
    ];
    final muted = AjianText.muted.copyWith(height: 1.4);
    return MergeSemantics(
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 7),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Icon(icon, size: 18, color: AjianColors.muted, semanticLabel: kind),
            const SizedBox(width: 10),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(entry.path, style: AjianText.mono),
                  if (what.isNotEmpty)
                    Text(
                      what,
                      style: kept
                          ? muted.copyWith(
                              color: AjianColors.warning,
                              fontWeight: FontWeight.w600,
                            )
                          : muted,
                    ),
                  for (final note in notes) Text(note, style: muted),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}
