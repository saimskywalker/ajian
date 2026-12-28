import 'dart:async';

import 'package:desktop_drop/desktop_drop.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/models.dart';
import '../../platform/pickers.dart';
import '../../state/providers.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../../widgets/pixel_art.dart';

/// Rawa Rontek: repair one video that will not play. Drop it, add a
/// healthy video from the same device when there is one, and see what
/// plays afterwards.
class RawaRontekScreen extends ConsumerStatefulWidget {
  const RawaRontekScreen({super.key});

  @override
  ConsumerState<RawaRontekScreen> createState() => _RawaRontekScreenState();
}

class _RawaRontekScreenState extends ConsumerState<RawaRontekScreen> {
  String? _video;
  String? _reference;
  bool _unsupported = false;
  bool _hovering = false;
  RepairProgress? _progress;
  StreamSubscription<RepairProgress>? _watch;

  @override
  void dispose() {
    _watch?.cancel();
    super.dispose();
  }

  static bool _isVideo(String path) {
    final lower = path.toLowerCase();
    return lower.endsWith('.mp4') || lower.endsWith('.mov');
  }

  void _accept(String path) => setState(() {
    _unsupported = !_isVideo(path);
    if (!_unsupported) _video = path;
    _progress = null;
  });

  Future<void> _choose() async {
    final path = await ref.read(pickersProvider).pickVideoFile();
    if (path != null && mounted) _accept(path);
  }

  Future<void> _chooseReference() async {
    final path = await ref.read(pickersProvider).pickVideoFile();
    if (path != null && mounted) setState(() => _reference = path);
  }

  void _repair() {
    final video = _video;
    if (video == null) return;
    unawaited(_watch?.cancel());
    _watch = ref
        .read(engineProvider)
        .repairVideo(video, referencePath: _reference)
        .listen((progress) => setState(() => _progress = progress));
  }

  void _reset() {
    unawaited(_watch?.cancel());
    setState(() {
      _video = null;
      _reference = null;
      _progress = null;
      _unsupported = false;
    });
  }

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final video = _video;
    final progress = _progress;
    if (!ref.watch(demoProvider)) {
      return SimplePage(
        title: 'Rawa Rontek',
        subtitle: l.rawaRontekSub,
        leading: const PixelArt(PixelSprite.pieces, height: 24),
        children: [
          AjianCard(
            radius: 22,
            padding: const EdgeInsets.all(22),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Tag(l.lsSoon),
                const SizedBox(height: 12),
                Text(
                  l.rrSoonBody,
                  style: const TextStyle(fontSize: 15, height: 1.55),
                ),
              ],
            ),
          ),
        ],
      );
    }
    return SimplePage(
      title: 'Rawa Rontek',
      subtitle: l.rrSubtitle,
      leading: const PixelArt(PixelSprite.pieces, height: 24),
      children: [
        if (video == null)
          DropTarget(
            onDragEntered: (_) => setState(() => _hovering = true),
            onDragExited: (_) => setState(() => _hovering = false),
            onDragDone: (details) {
              setState(() => _hovering = false);
              if (details.files.isNotEmpty) _accept(details.files.first.path);
            },
            child: _DropZone(hovering: _hovering, onChoose: _choose),
          )
        else if (progress == null)
          _Chosen(
            video: video,
            reference: _reference,
            onChooseReference: _chooseReference,
            onRepair: _repair,
            onReset: _reset,
          )
        else
          _Result(video: video, progress: progress, onReset: _reset),
        if (_unsupported) ...[
          const SizedBox(height: 12),
          Semantics(
            liveRegion: true,
            child: Text(
              l.rrUnsupported,
              style: const TextStyle(
                fontSize: 13.5,
                fontWeight: FontWeight.w600,
                color: AjianColors.warning,
              ),
            ),
          ),
        ],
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
          Text(l.rrDrop, style: AjianText.dialogTitle),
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

class _Chosen extends StatelessWidget {
  const _Chosen({
    required this.video,
    required this.reference,
    required this.onChooseReference,
    required this.onRepair,
    required this.onReset,
  });

  final String video;
  final String? reference;
  final VoidCallback onChooseReference;
  final VoidCallback onRepair;
  final VoidCallback onReset;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    return AjianCard(
      radius: 22,
      padding: const EdgeInsets.all(22),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(video, style: AjianText.mono),
          const SizedBox(height: 18),
          Text(l.rrReference, style: AjianText.label),
          const SizedBox(height: 4),
          Text(l.rrReferenceHint, style: AjianText.small.copyWith(height: 1.5)),
          const SizedBox(height: 8),
          if (reference != null) ...[
            Text(reference!, style: AjianText.mono),
            const SizedBox(height: 8),
          ],
          OutlinedButton(
            onPressed: onChooseReference,
            child: Text(l.rrChooseReference),
          ),
          const Divider(height: 36),
          Wrap(
            spacing: 10,
            children: [
              FilledButton(onPressed: onRepair, child: Text(l.rrStart)),
              OutlinedButton(onPressed: onReset, child: Text(l.cancel)),
            ],
          ),
        ],
      ),
    );
  }
}

class _Result extends ConsumerWidget {
  const _Result({
    required this.video,
    required this.progress,
    required this.onReset,
  });

  final String video;
  final RepairProgress progress;
  final VoidCallback onReset;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final fmt = context.fmt;
    final done = progress.stage == RepairStage.done;
    final failed = progress.stage == RepairStage.failed;
    return AjianCard(
      radius: 22,
      padding: const EdgeInsets.all(22),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(video, style: AjianText.mono),
          const SizedBox(height: 16),
          if (!done && !failed) ...[
            Text(
              switch (progress.stage) {
                RepairStage.reading => l.rrStageReading,
                RepairStage.rebuilding => l.rrStageRebuilding,
                _ => l.rrStageChecking,
              },
              style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600),
            ),
            const SizedBox(height: 10),
            Semantics(
              label: l.rrProgressLabel,
              value: '${(progress.fraction * 100).round()}%',
              child: ClipRRect(
                borderRadius: BorderRadius.circular(4),
                child: LinearProgressIndicator(
                  value: progress.fraction,
                  minHeight: 8,
                ),
              ),
            ),
          ] else if (failed)
            Text(
              l.rrFailed,
              style: const TextStyle(
                fontSize: 15,
                fontWeight: FontWeight.w600,
                color: AjianColors.warning,
              ),
            )
          else ...[
            Row(
              children: [
                Expanded(
                  child: _Side(
                    title: l.rrBefore,
                    text: l.rrBeforeText,
                    good: false,
                  ),
                ),
                const SizedBox(width: 12),
                Expanded(
                  child: _Side(
                    title: l.rrAfter,
                    text: l.rrAfterText(
                      fmt.clock(progress.playable ?? Duration.zero),
                      fmt.clock(progress.duration ?? Duration.zero),
                    ),
                    good: true,
                  ),
                ),
              ],
            ),
            if (ref.watch(engineProvider).isSimulated) ...[
              const SizedBox(height: 12),
              Text(l.simulatedWrite, style: AjianText.muted),
            ],
          ],
          if (done || failed) ...[
            const SizedBox(height: 16),
            OutlinedButton(onPressed: onReset, child: Text(l.rrAnother)),
          ],
        ],
      ),
    );
  }
}

class _Side extends StatelessWidget {
  const _Side({required this.title, required this.text, required this.good});

  final String title;
  final String text;
  final bool good;

  @override
  Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.all(14),
    decoration: BoxDecoration(
      color: good ? AjianColors.intactBg : AjianColors.brokenBg,
      borderRadius: BorderRadius.circular(14),
    ),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(title, style: AjianText.small),
        const SizedBox(height: 4),
        Text(
          text,
          style: TextStyle(
            fontSize: 15,
            fontWeight: FontWeight.w600,
            color: good ? AjianColors.intactFg : AjianColors.brokenFg,
          ),
        ),
      ],
    ),
  );
}
