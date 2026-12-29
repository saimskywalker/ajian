import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../engine/models.dart';
import '../../router.dart';
import '../../state/providers.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../results/item_thumb.dart';
import '../shared/source_text.dart';
import '../shared/unreadable_notice.dart';
import '../shared/unsearched_notice.dart';
import 'session_controller.dart';

/// Pindai: progress, what was found so far, and a way to the results
/// long before the scan ends.
class ScanScreen extends ConsumerWidget {
  const ScanScreen({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final session = ref.watch(sessionProvider);
    if (session == null) {
      return SimplePage(
        title: l.navNewScan,
        children: [
          Text(l.noActiveScan),
          const SizedBox(height: 16),
          Align(
            alignment: Alignment.centerLeft,
            child: FilledButton(
              onPressed: () => context.go(Routes.home),
              child: Text(l.navNewScan),
            ),
          ),
        ],
      );
    }
    final progress = session.progress;
    final title = switch (progress.status) {
      ScanStatus.running => l.scanTitle(session.info.name),
      ScanStatus.paused => l.scanPausedTitle,
      ScanStatus.finished => l.scanDoneTitle,
      ScanStatus.stopped => l.scanStoppedTitle,
    };
    return SimplePage(
      title: title,
      subtitle: sourceModel(l, context.fmt, session.info.source),
      children: [
        _ProgressCard(progress: progress),
        if (progress.error case final error?) ...[
          const SizedBox(height: 12),
          Semantics(
            liveRegion: true,
            child: Text(
              error == driveDisconnectedFailure
                  ? l.scanDriveGone
                  : l.scanFailed,
              style: const TextStyle(
                fontSize: 14,
                height: 1.45,
                color: AjianColors.warning,
              ),
            ),
          ),
        ],
        if (progress.unsearched > 0) ...[
          const SizedBox(height: 12),
          UnsearchedNotice(bytes: progress.unsearched),
        ],
        if (progress.unreadableBytes > 0) ...[
          const SizedBox(height: 12),
          UnreadableNotice(bytes: progress.unreadableBytes),
        ],
        const SizedBox(height: 16),
        _Buttons(progress: progress),
        const SizedBox(height: 28),
        _Latest(sessionId: session.id, found: progress.foundTotal),
        const SizedBox(height: 20),
        Text(
          l.scanReadOnly(sourceRef(l, session.info.source)),
          style: AjianText.muted,
        ),
      ],
    );
  }
}

class _ProgressCard extends StatelessWidget {
  const _ProgressCard({required this.progress});

  final ScanProgress progress;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final fmt = context.fmt;
    final remaining = progress.remaining;
    // `null` where the title of the page says it already.
    final stage = switch (progress.stage) {
      ScanStage.permission => l.stagePermission,
      ScanStage.filesystem => l.stageFilesystem,
      ScanStage.deep => l.stageDeep,
      ScanStage.healthCheck => l.stageHealth,
      ScanStage.done when progress.status == ScanStatus.stopped => null,
      ScanStage.done when progress.unsearched > 0 => l.stagePartlyDone,
      ScanStage.done when !progress.deep => null,
      ScanStage.done => l.stageDone,
    };
    return AjianCard(
      radius: 22,
      shadow: true,
      padding: const EdgeInsets.all(22),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (stage != null) ...[
            Text(
              stage,
              style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600),
            ),
            const SizedBox(height: 12),
          ],
          Semantics(
            label: l.scanProgressLabel,
            value: '${(progress.fraction * 100).round()}%',
            child: ClipRRect(
              borderRadius: BorderRadius.circular(4),
              child: LinearProgressIndicator(
                value: progress.fraction,
                minHeight: 8,
              ),
            ),
          ),
          const SizedBox(height: 8),
          Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: [
              Text(
                l.scanBytes(
                  fmt.bytes(progress.bytesDone),
                  fmt.bytes(progress.bytesTotal),
                ),
                style: AjianText.muted,
              ),
              if (remaining != null)
                Text(
                  l.scanRemaining(fmt.span(remaining)),
                  style: AjianText.muted,
                ),
            ],
          ),
          const SizedBox(height: 18),
          Text(
            l.scanFound(fmt.count(progress.foundTotal)),
            style: AjianText.dialogTitle,
          ),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              for (final entry in progress.found.entries)
                _CountChip(
                  '${kindName(l, entry.key)} ${fmt.count(entry.value)}',
                ),
              _CountChip(l.scanChecked(fmt.count(progress.checked))),
            ],
          ),
        ],
      ),
    );
  }
}

class _CountChip extends StatelessWidget {
  const _CountChip(this.text);

  final String text;

  @override
  Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
    decoration: BoxDecoration(
      color: AjianColors.sidebar,
      borderRadius: BorderRadius.circular(8),
    ),
    child: Text(
      text,
      style: const TextStyle(fontSize: 13, color: AjianColors.soft),
    ),
  );
}

class _Buttons extends ConsumerWidget {
  const _Buttons({required this.progress});

  final ScanProgress progress;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final controller = ref.read(sessionProvider.notifier);
    return Wrap(
      spacing: 10,
      runSpacing: 10,
      alignment: WrapAlignment.spaceBetween,
      children: [
        if (!progress.isOver)
          Wrap(
            spacing: 10,
            children: [
              if (progress.status == ScanStatus.running)
                OutlinedButton.icon(
                  onPressed: controller.pause,
                  icon: const Icon(Icons.pause, size: 18),
                  label: Text(l.pause),
                )
              else
                OutlinedButton.icon(
                  onPressed: controller.resume,
                  icon: const Icon(Icons.play_arrow, size: 18),
                  label: Text(l.resume),
                ),
              OutlinedButton.icon(
                onPressed: controller.stop,
                icon: const Icon(Icons.stop, size: 18),
                label: Text(l.stop),
              ),
            ],
          ),
        FilledButton(
          onPressed: progress.foundTotal > 0 || progress.isOver
              ? () => context.go(Routes.results)
              : null,
          child: Text(progress.isOver ? l.viewResults : l.viewResultsNow),
        ),
      ],
    );
  }
}

/// The newest finds, so the user sees their own files within seconds.
final _latestProvider = FutureProvider.autoDispose
    .family<List<FoundItem>, (String, int)>((ref, key) async {
      final page = await ref
          .watch(engineProvider)
          .items(
            key.$1,
            const ItemQuery(kinds: {Kind.photo, Kind.video}, ascending: false),
            offset: 0,
            limit: 6,
          );
      return page.items;
    });

class _Latest extends ConsumerStatefulWidget {
  const _Latest({required this.sessionId, required this.found});

  final String sessionId;
  final int found;

  @override
  ConsumerState<_Latest> createState() => _LatestState();
}

class _LatestState extends ConsumerState<_Latest> {
  List<FoundItem> _shown = const [];

  @override
  Widget build(BuildContext context) {
    // Keep the last row on screen while the next one is fetched.
    final next = ref
        .watch(_latestProvider((widget.sessionId, widget.found)))
        .value;
    if (next != null) _shown = next;
    if (_shown.isEmpty) return const SizedBox.shrink();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(context.l10n.scanLatest, style: AjianText.label),
        const SizedBox(height: 10),
        ExcludeSemantics(
          child: Row(
            children: [
              for (var i = 0; i < 6; i++) ...[
                if (i > 0) const SizedBox(width: 10),
                Expanded(
                  child: AspectRatio(
                    aspectRatio: 1.4,
                    child: i < _shown.length
                        ? ClipRRect(
                            borderRadius: BorderRadius.circular(10),
                            child: ItemThumb(
                              sessionId: widget.sessionId,
                              item: _shown[i],
                            ),
                          )
                        : const SizedBox.shrink(),
                  ),
                ),
              ],
            ],
          ),
        ),
      ],
    );
  }
}
