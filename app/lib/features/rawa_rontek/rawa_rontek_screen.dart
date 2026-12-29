import 'package:desktop_drop/desktop_drop.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/repairer.dart';
import '../../platform/pickers.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../lebur_saketi/erase_widgets.dart';
import 'repair_controller.dart';
import 'repair_form.dart';
import 'repair_result.dart';
import 'repair_widgets.dart';

/// Rawa Rontek: gives one video that will not play a new index, in a new
/// file. Choose it, say where the new file goes, watch, and read what the
/// engine knows about the result.
class RawaRontekScreen extends ConsumerWidget {
  const RawaRontekScreen({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    if (ref.watch(repairerProvider) == null) {
      return ErasePage(
        title: 'Rawa Rontek',
        subtitle: l.rawaRontekSub,
        mark: repairMark,
        children: [
          EraseCard(
            children: [
              Text(
                l.rrNoEngine,
                style: const TextStyle(fontSize: 15, height: 1.55),
              ),
            ],
          ),
        ],
      );
    }
    final flow = ref.watch(repairProvider);
    // A new key for every step: each starts at its top, with fresh state.
    final key = ValueKey(flow.step);
    return switch (flow.step) {
      RepairStep.choose => _Choose(key: key),
      RepairStep.prepare => RepairForm(key: key, flow: flow),
      RepairStep.running => _Running(key: key, status: flow.status),
      RepairStep.done => RepairDone(
        key: key,
        flow: flow,
        report: flow.status!.report!,
      ),
      RepairStep.failed => RepairFailed(key: key, flow: flow),
    };
  }
}

class _Choose extends ConsumerStatefulWidget {
  const _Choose({super.key});

  @override
  ConsumerState<_Choose> createState() => _ChooseState();
}

class _ChooseState extends ConsumerState<_Choose> {
  bool _hovering = false;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final control = ref.read(repairProvider.notifier);
    return ErasePage(
      title: 'Rawa Rontek',
      subtitle: l.rrSubtitle,
      mark: repairMark,
      children: [
        DropTarget(
          onDragEntered: (_) => setState(() => _hovering = true),
          onDragExited: (_) => setState(() => _hovering = false),
          onDragDone: (details) {
            setState(() => _hovering = false);
            final file = details.files.firstOrNull;
            if (file != null) control.chooseVideo(file.path);
          },
          child: _DropZone(
            hovering: _hovering,
            onChoose: () => control.pick(
              ref.read(pickersProvider).pickVideoFile,
              control.chooseVideo,
            ),
          ),
        ),
        const RepairNoticeText(),
      ],
    );
  }
}

class _DropZone extends StatelessWidget {
  const _DropZone({required this.hovering, required this.onChoose});

  final bool hovering;
  final VoidCallback onChoose;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    return Container(
      width: double.infinity,
      padding: const EdgeInsets.symmetric(horizontal: 24, vertical: 48),
      decoration: BoxDecoration(
        color: hovering ? AjianColors.primaryTint : AjianColors.white,
        borderRadius: BorderRadius.circular(22),
        border: Border.all(
          color: hovering ? AjianColors.primary : AjianColors.lineStrong,
          width: hovering ? 2 : 1.5,
        ),
      ),
      child: Column(
        children: [
          const ExcludeSemantics(
            child: Icon(
              Icons.video_file_outlined,
              size: 40,
              color: AjianColors.muted,
            ),
          ),
          const SizedBox(height: 12),
          Text(
            l.rrDrop,
            textAlign: TextAlign.center,
            style: AjianText.dialogTitle,
          ),
          const SizedBox(height: 6),
          Text(
            l.rrDropHint,
            textAlign: TextAlign.center,
            style: AjianText.muted.copyWith(height: 1.5),
          ),
          const SizedBox(height: 18),
          FilledButton(onPressed: onChoose, child: Text(l.rrChoose)),
        ],
      ),
    );
  }
}

class _Running extends ConsumerWidget {
  const _Running({super.key, required this.status});

  /// `null` until the engine answered for the first time.
  final RepairStatus? status;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final status = this.status;
    final stage = status?.stage ?? RepairStage.reading;
    final stopping = status?.stopping ?? false;
    final part = status == null || status.total == 0
        ? 0.0
        : (status.done / status.total).clamp(0.0, 1.0);
    final percent = '${(part * 100).floor()}%';
    return ErasePage(
      title: stopping ? l.rrStopping : l.rrRunning,
      mark: repairMark,
      children: [
        EraseCard(
          children: [
            Semantics(
              liveRegion: true,
              child: Text(
                switch (stage) {
                  RepairStage.reading => l.rrStageReading,
                  RepairStage.writing => l.rrStageWriting,
                  RepairStage.checking => l.rrStageChecking,
                },
                style: const TextStyle(
                  fontSize: 15,
                  fontWeight: FontWeight.w600,
                ),
              ),
            ),
            const SizedBox(height: 12),
            Semantics(
              label: l.rrProgressLabel,
              value: percent,
              child: ClipRRect(
                borderRadius: BorderRadius.circular(4),
                child: LinearProgressIndicator(value: part, minHeight: 8),
              ),
            ),
            const SizedBox(height: 10),
            Text(l.rrProgress(percent)),
            if (stage == RepairStage.reading) ...[
              const SizedBox(height: 6),
              Text(l.rrReadingNote, style: AjianText.muted),
            ],
            const SizedBox(height: 14),
            Text(l.rrStopNote, style: AjianText.muted.copyWith(height: 1.45)),
            RepairActions([
              OutlinedButton(
                onPressed: stopping
                    ? null
                    : ref.read(repairProvider.notifier).stop,
                child: Text(l.stop),
              ),
            ]),
          ],
        ),
      ],
    );
  }
}
