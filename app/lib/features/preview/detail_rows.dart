import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/models.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../scan/session_controller.dart';
import '../shared/source_text.dart';

/// What is known about a file, each value with where it came from. What
/// is not recorded is said to be not recorded.
class DetailRows extends ConsumerWidget {
  const DetailRows({super.key, required this.detail});

  final ItemDetail detail;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final fmt = context.fmt;
    final item = detail.item;
    final source = ref.watch(
      sessionProvider.select((s) => s?.info.source.kind),
    );
    String from(Provenance p) =>
        provenanceText(l, p, kind: item.kind, source: source);
    String when(DateTime t) => fmt.dateTime(t).replaceFirst(',', '');
    String fromClock(Sourced<DateTime> time) =>
        timeSource(l, time, kind: item.kind, source: source);

    final name = item.name;
    final folder = item.folder;
    final taken = detail.takenAt;
    final modified = item.modified;
    final created = detail.createdAt;
    final device = detail.device;
    final deleted = detail.deletedAt;
    final width = detail.width;
    final height = detail.height;
    return Column(
      children: [
        if (name != null)
          _DetailRow(
            label: l.rowName,
            value: name.value,
            source: from(name.from),
          ),
        _DetailRow(
          label: l.rowFolder,
          value: folder?.value ?? l.withoutFolder,
          source: folder == null ? l.provUnrecorded : from(folder.from),
          mono: folder != null,
        ),
        if (taken != null)
          _DetailRow(
            label: item.kind == Kind.photo ? l.rowTaken : l.rowRecorded,
            value: when(taken.value),
            source: fromClock(taken),
          )
        else if (modified != null)
          _DetailRow(
            label: l.rowModified,
            value: when(modified.value),
            source: fromClock(modified),
          ),
        if (created != null)
          _DetailRow(
            label: l.rowCreated,
            value: when(created.value),
            source: fromClock(created),
          ),
        if (device != null)
          _DetailRow(
            label: l.rowDevice,
            value: device.value,
            source: from(device.from),
          ),
        _DetailRow(label: l.rowSize, value: fmt.bytes(item.size)),
        if (width != null && height != null)
          _DetailRow(label: l.rowResolution, value: '$width × $height'),
        _DetailRow(
          label: l.rowDeleted,
          value: deleted == null ? l.deletedUnrecorded : when(deleted.value),
          source: deleted == null ? null : from(deleted.from),
        ),
        _DetailRow(
          label: l.rowFound,
          value: item.origin == Origin.carved
              ? l.originCarved
              : l.originFilesystem,
          source: item.extentsCertain ? null : l.extentsGuess,
        ),
        _DetailRow(
          label: l.rowChecked,
          value: switch (detail.checkDepth) {
            CheckDepth.full => l.checkedFull,
            CheckDepth.structure || CheckDepth.sample => l.checkedStructure,
            CheckDepth.none => l.checkedNone,
          },
          source: detail.checkDepth == CheckDepth.full
              ? l.checkedFullSrc
              : null,
        ),
      ],
    );
  }
}

class _DetailRow extends StatelessWidget {
  const _DetailRow({
    required this.label,
    required this.value,
    this.source,
    this.mono = false,
  });

  final String label;
  final String value;
  final String? source;
  final bool mono;

  @override
  Widget build(BuildContext context) => MergeSemantics(
    child: Container(
      padding: const EdgeInsets.only(bottom: 8),
      margin: const EdgeInsets.only(bottom: 10),
      decoration: const BoxDecoration(
        border: Border(bottom: BorderSide(color: Color(0xFFF0EBE2))),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(label, style: AjianText.small.copyWith(fontSize: 12)),
          const SizedBox(height: 2),
          Row(
            crossAxisAlignment: CrossAxisAlignment.end,
            children: [
              Expanded(
                child: Text(
                  value,
                  style: mono
                      ? AjianText.mono.copyWith(fontWeight: FontWeight.w500)
                      : const TextStyle(
                          fontSize: 13.5,
                          fontWeight: FontWeight.w600,
                        ),
                ),
              ),
              if (source != null) ...[
                const SizedBox(width: 8),
                Text(source!, style: AjianText.small.copyWith(fontSize: 11.5)),
              ],
            ],
          ),
        ],
      ),
    ),
  );
}
