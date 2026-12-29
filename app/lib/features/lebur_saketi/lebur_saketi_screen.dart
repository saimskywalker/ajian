import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../state/providers.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../util/log.dart';
import '../../widgets/controls.dart';
import 'erase_confirm.dart';
import 'erase_controller.dart';
import 'erase_picker.dart';
import 'erase_review.dart';
import 'erase_run.dart';
import 'erase_text.dart';
import 'erase_widgets.dart';

/// Lebur Saketi: erases chosen files and folders for good. Choose, see the
/// engine's plan, confirm, watch, and read what became of each item.
class LeburSaketiScreen extends ConsumerWidget {
  const LeburSaketiScreen({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    if (ref.watch(eraserProvider) == null) {
      return ErasePage(
        subtitle: l.leburSaketiSub,
        children: [
          EraseCard(
            children: [
              Text(
                ref.watch(demoProvider) ? l.lsDemo : l.lsNoEngine,
                style: const TextStyle(fontSize: 15, height: 1.55),
              ),
            ],
          ),
        ],
      );
    }
    final flow = ref.watch(eraseProvider);
    final control = ref.read(eraseProvider.notifier);
    // A new key for every step: each starts at its top, with fresh state.
    final key = ValueKey(flow.step);
    return switch (flow.step) {
      EraseStep.choose => _Choose(key: key, flow: flow),
      EraseStep.planning => ErasePage(
        key: key,
        children: [
          EraseCard(
            children: [
              EraseNotice(l.lsPlanning, color: AjianColors.ink),
              const SizedBox(height: 12),
              const LinearProgressIndicator(minHeight: 8),
              const SizedBox(height: 12),
              Text(l.lsPlanningNote, style: AjianText.muted),
              const SizedBox(height: 16),
              OutlinedButton(
                onPressed: control.changeChoice,
                child: Text(l.cancel),
              ),
            ],
          ),
        ],
      ),
      EraseStep.review => EraseReview(
        key: key,
        job: flow.job!,
        plan: flow.plan!,
        seen: flow.seen,
      ),
      EraseStep.confirm => EraseConfirm(key: key, flow: flow),
      EraseStep.erasing => EraseRunning(key: key, flow: flow),
      EraseStep.result => EraseFinished(
        key: key,
        flow: flow,
        result: flow.status!.result!,
      ),
      EraseStep.failed => ErasePage(
        key: key,
        title: l.lsFailTitle,
        children: [
          EraseCard(
            children: [
              EraseNotice(failureText(l, flow.status?.failure)),
              const SizedBox(height: 16),
              OutlinedButton(
                onPressed: control.changeChoice,
                child: Text(l.lsChangeChoice),
              ),
            ],
          ),
        ],
      ),
    };
  }
}

class _Choose extends ConsumerStatefulWidget {
  const _Choose({super.key, required this.flow});

  final EraseFlow flow;

  @override
  ConsumerState<_Choose> createState() => _ChooseState();
}

class _ChooseState extends ConsumerState<_Choose> {
  bool _pickFailed = false;

  Future<void> _pick(Future<List<String>> Function() ask) async {
    try {
      final paths = await ask();
      if (!mounted) return;
      setState(() => _pickFailed = false);
      ref.read(eraseProvider.notifier).add(paths);
    } on Object catch (error) {
      logError('the file dialog', error);
      if (mounted) setState(() => _pickFailed = true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final picker = ref.watch(erasePickerProvider);
    final control = ref.read(eraseProvider.notifier);
    final chosen = widget.flow.chosen;
    final shown = widget.flow.shown;
    final more = chosen.length - shown.length;
    final error = _pickFailed
        ? l.lsPickFailed
        : widget.flow.failed
        ? l.lsCheckFailed
        : null;
    return ErasePage(
      subtitle: l.leburSaketiSub,
      children: [
        EraseCard(
          children: [
            Text(l.lsLead, style: const TextStyle(fontSize: 15, height: 1.55)),
            const SizedBox(height: 16),
            Wrap(
              spacing: 10,
              runSpacing: 10,
              children: [
                OutlinedButton(
                  onPressed: () => _pick(picker.pickFiles),
                  child: Text(l.lsAddFiles),
                ),
                OutlinedButton(
                  onPressed: () => _pick(picker.pickFolders),
                  child: Text(l.lsAddFolder),
                ),
              ],
            ),
            const SizedBox(height: 14),
            // The dialogs of macOS and Windows follow them; on Linux a link
            // comes back as it is, and the engine refuses it.
            if (defaultTargetPlatform != TargetPlatform.linux) ...[
              Text(
                l.lsAliasNote,
                style: AjianText.muted.copyWith(height: 1.45),
              ),
              const SizedBox(height: 14),
            ],
            if (chosen.isEmpty)
              Text(l.lsNothingChosen, style: AjianText.muted)
            else
              Text(
                l.lsChosenCount(context.fmt.count(chosen.length)),
                style: AjianText.label,
              ),
            for (final (index, path) in shown.indexed)
              Row(
                children: [
                  Expanded(child: Text(path, style: AjianText.mono)),
                  const SizedBox(width: 10),
                  SquareIconButton(
                    icon: Icons.close,
                    label: l.lsRemove(path),
                    outlined: false,
                    onPressed: () => control.remove(chosen[index]),
                  ),
                ],
              ),
            if (more > 0)
              Text(
                l.lsChosenMore(context.fmt.count(more)),
                style: AjianText.muted,
              ),
            if (chosen.length > 1)
              TextButton(onPressed: control.reset, child: Text(l.lsClear)),
            if (error != null) ...[
              const SizedBox(height: 12),
              EraseNotice(error),
            ],
            const SizedBox(height: 16),
            FilledButton(
              onPressed: chosen.isEmpty ? null : control.check,
              child: Text(l.lsCheck),
            ),
          ],
        ),
      ],
    );
  }
}
