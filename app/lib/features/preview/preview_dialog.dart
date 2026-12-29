import 'dart:async';

import 'package:flutter/material.dart' hide Badge;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../engine/models.dart';
import '../../router.dart';
import '../../state/providers.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../../widgets/health_badge.dart';
import '../restore/restore_controller.dart';
import '../results/results_controller.dart';
import '../shared/source_text.dart';
import 'detail_rows.dart';
import 'preview_stage.dart';
import 'video_panel.dart';

final _detailProvider = FutureProvider.autoDispose
    .family<ItemDetail, (String, int, int)>(
      (ref, key) => ref.watch(engineProvider).detail(key.$1, key.$2),
    );

/// Pratinjau: look at a file before restoring it.
Future<void> showPreviewDialog(
  BuildContext context,
  String sessionId,
  FoundItem item,
) => showDialog<void>(
  context: context,
  barrierColor: const Color(0x611F1D1A),
  builder: (_) => PreviewDialog(sessionId: sessionId, item: item),
);

class PreviewDialog extends ConsumerStatefulWidget {
  const PreviewDialog({super.key, required this.sessionId, required this.item});

  final String sessionId;
  final FoundItem item;

  @override
  ConsumerState<PreviewDialog> createState() => _PreviewDialogState();
}

class _PreviewDialogState extends ConsumerState<PreviewDialog> {
  Timer? _timer;
  Duration? _position;

  FoundItem get _item => widget.item;

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  /// Moves a playhead up to [limit]. The mock engine has no moving
  /// pictures, so this shows only how long the video plays.
  void _play(Duration limit) {
    _timer?.cancel();
    setState(() => _position = Duration.zero);
    _timer = Timer.periodic(const Duration(milliseconds: 250), (timer) {
      final next =
          (_position ?? Duration.zero) + const Duration(milliseconds: 250);
      if (next >= limit) {
        timer.cancel();
        setState(() => _position = null);
      } else {
        setState(() => _position = next);
      }
    });
  }

  void _stop() {
    _timer?.cancel();
    setState(() => _position = null);
  }

  void _playVideo() {
    final playable = _item.playable;
    if (playable != null) _play(playable);
  }

  void _restore() {
    ref.read(selectionProvider.notifier).set(_item, true);
    if (_item.health == Health.partial) {
      ref.read(restoreOptionsProvider.notifier).setIncludePartial(true);
    }
    Navigator.of(context).pop();
  }

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final item = _item;
    final detail = ref
        .watch(_detailProvider((widget.sessionId, item.id, item.badge.index)))
        .value;
    final chosen = ref.watch(selectionProvider.select((s) => s.contains(item)));
    final video = item.kind == Kind.video;
    final playable = video && item.playable != null;

    return Dialog(
      insetPadding: const EdgeInsets.all(24),
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 860),
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(22),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              _TitleRow(item: item, hint: detail?.repairHint),
              const SizedBox(height: 18),
              Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Expanded(
                    flex: 5,
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        PreviewStage(
                          sessionId: widget.sessionId,
                          item: item,
                          position: _position,
                        ),
                        if (playable) ...[
                          const SizedBox(height: 10),
                          VideoPanel(
                            playing: _position != null,
                            onPlay: _playVideo,
                            onStop: _stop,
                          ),
                        ],
                        if (video) ...[
                          const SizedBox(height: 10),
                          PlayableTrack(item: item),
                        ],
                        const SizedBox(height: 10),
                        Text(
                          _explain(context, item, detail?.repairHint),
                          style: const TextStyle(
                            fontSize: 13.5,
                            height: 1.55,
                            color: AjianColors.soft,
                          ),
                        ),
                      ],
                    ),
                  ),
                  const SizedBox(width: 22),
                  Expanded(
                    flex: 3,
                    child: detail == null
                        ? const SizedBox.shrink()
                        : DetailRows(detail: detail),
                  ),
                ],
              ),
              const SizedBox(height: 18),
              Wrap(
                alignment: WrapAlignment.end,
                spacing: 10,
                runSpacing: 10,
                children: [
                  OutlinedButton(
                    onPressed: () => Navigator.of(context).pop(),
                    child: Text(l.close),
                  ),
                  if (item.badge == Badge.repairable)
                    OutlinedButton(
                      style: OutlinedButton.styleFrom(
                        backgroundColor: AjianColors.repairBg,
                        foregroundColor: AjianColors.repairFg,
                        side: const BorderSide(
                          color: AjianColors.repairFg,
                          width: 1.5,
                        ),
                      ),
                      onPressed: () {
                        Navigator.of(context).pop();
                        context.go(Routes.rawaRontek);
                      },
                      child: Text(
                        l.repairWithRawaRontek,
                        style: const TextStyle(fontWeight: FontWeight.w600),
                      ),
                    ),
                  if (item.badge == Badge.intact || item.badge == Badge.partial)
                    chosen
                        ? OutlinedButton.icon(
                            onPressed: () => ref
                                .read(selectionProvider.notifier)
                                .set(item, false),
                            icon: const Icon(Icons.check, size: 18),
                            label: Text(l.inPlan),
                          )
                        : FilledButton(
                            onPressed: _restore,
                            child: Text(l.restoreThisFile),
                          ),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }

  static String _explain(
    BuildContext context,
    FoundItem item,
    RepairHint? hint,
  ) {
    final l = context.l10n;
    final health = switch (item.badge) {
      Badge.intact => l.explainIntact,
      Badge.partial => l.explainPartial,
      Badge.repairable =>
        hint == RepairHint.fragmented
            ? l.explainRepairableFragmented
            : l.explainRepairable,
      Badge.broken => l.explainBroken,
      Badge.unchecked => l.explainUnchecked,
    };
    if (item.origin != Origin.carved) return health;
    return switch (item.name?.from) {
      null => '$health ${l.carvedNoName}',
      Provenance.derived => '$health ${l.carvedNote}',
      _ => health,
    };
  }
}

class _TitleRow extends StatelessWidget {
  const _TitleRow({required this.item, required this.hint});

  final FoundItem item;
  final RepairHint? hint;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    return Row(
      children: [
        Expanded(
          child: Row(
            children: [
              Flexible(
                child: Semantics(
                  header: true,
                  child: Text(
                    itemName(l, item),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: AjianText.dialogTitle,
                  ),
                ),
              ),
              const SizedBox(width: 12),
              HealthBadge(
                badge: item.badge,
                text: badgeText(context, item, hint: hint),
                large: true,
              ),
            ],
          ),
        ),
        const SizedBox(width: 12),
        SquareIconButton(
          icon: Icons.close,
          label: l.closePreview,
          onPressed: () => Navigator.of(context).pop(),
        ),
      ],
    );
  }
}
