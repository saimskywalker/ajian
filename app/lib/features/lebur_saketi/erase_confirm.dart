import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../theme/tokens.dart';
import '../../util/format.dart';
import 'erase_controller.dart';
import 'erase_widgets.dart';
import 'interruptions.dart';

/// The last step before the erase: the plan's phrase has to be typed, then
/// a countdown runs that can be cancelled. Leaving the page ends both, and the
/// countdown also ends when the person may no longer see it.
class EraseConfirm extends ConsumerStatefulWidget {
  const EraseConfirm({super.key, required this.flow});

  static const countdown = 5;

  final EraseFlow flow;

  @override
  ConsumerState<EraseConfirm> createState() => _EraseConfirmState();
}

class _EraseConfirmState extends ConsumerState<EraseConfirm> {
  final _typed = TextEditingController();
  final _field = FocusNode();
  final _cancel = FocusNode();
  Timer? _timer;
  int? _left;

  /// Whether the last countdown ended without the person cancelling it.
  bool _interrupted = false;

  late final Interruptions _interruptions = ref.read(interruptionsProvider);
  late final AppLifecycleListener _lifecycle;

  @override
  void initState() {
    super.initState();
    _typed.addListener(() => setState(() {}));
    _interruptions.addListener(_interrupt);
    _lifecycle = AppLifecycleListener(
      onStateChange: (state) {
        // Without the focus the window may still be in sight.
        final seen =
            state == AppLifecycleState.resumed ||
            state == AppLifecycleState.inactive;
        if (!seen) _interrupt();
      },
    );
  }

  @override
  void dispose() {
    _timer?.cancel();
    _interruptions.removeListener(_interrupt);
    _lifecycle.dispose();
    _typed.dispose();
    _field.dispose();
    _cancel.dispose();
    super.dispose();
  }

  void _start() {
    if (_left != null) return;
    setState(() {
      _left = EraseConfirm.countdown;
      _interrupted = false;
    });
    // A key still held down lands on the button that cancels.
    _cancel.requestFocus();
    _timer = Timer.periodic(const Duration(seconds: 1), (timer) {
      final left = _left! - 1;
      setState(() => _left = left > 0 ? left : null);
      if (left > 0) return;
      timer.cancel();
      unawaited(ref.read(eraseProvider.notifier).erase(_typed.text));
    });
  }

  void _interrupt() {
    if (_left == null) return;
    _timer?.cancel();
    setState(() {
      _left = null;
      _interrupted = true;
    });
  }

  void _back() {
    if (_left == null) {
      ref.read(eraseProvider.notifier).toReview();
      return;
    }
    _timer?.cancel();
    setState(() => _left = null);
  }

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final fmt = context.fmt;
    final plan = widget.flow.plan!;
    final left = _left;
    return ErasePage(
      title: l.lsConfirmTitle,
      focus: _field,
      children: [
        EraseCard(
          children: [
            Text(
              l.lsConfirmBody(fmt.count(plan.items), fmt.bytes(plan.bytes)),
              style: const TextStyle(
                fontSize: 16,
                height: 1.5,
                fontWeight: FontWeight.w600,
              ),
            ),
            const SizedBox(height: 14),
            EraseDoubts(plan.warnings),
            const SizedBox(height: 18),
            Text(l.lsTypeThis, style: AjianText.label),
            const SizedBox(height: 6),
            Text(
              plan.phrase,
              style: AjianText.mono.copyWith(
                fontSize: 18,
                fontWeight: FontWeight.w500,
              ),
            ),
            const SizedBox(height: 10),
            // Enter does nothing here: only the button starts.
            TextField(
              controller: _typed,
              focusNode: _field,
              readOnly: left != null,
              autocorrect: false,
              enableSuggestions: false,
              onEditingComplete: () {},
              style: AjianText.mono.copyWith(fontSize: 16),
              decoration: InputDecoration(labelText: l.lsPhraseLabel),
            ),
            if (left != null) ...[
              const SizedBox(height: 12),
              EraseNotice(l.lsCountdown('$left')),
            ] else if (_interrupted) ...[
              const SizedBox(height: 12),
              EraseNotice(l.lsCountdownEnded),
            ] else if (widget.flow.failed) ...[
              const SizedBox(height: 12),
              EraseNotice(l.lsStartFailed),
            ] else if (widget.flow.status?.refused ?? false) ...[
              const SizedBox(height: 12),
              EraseNotice(l.lsRefused),
            ],
            const SizedBox(height: 18),
            Wrap(
              spacing: 10,
              runSpacing: 10,
              children: [
                OutlinedButton(
                  focusNode: _cancel,
                  onPressed: _back,
                  child: Text(left == null ? l.back : l.cancel),
                ),
                FilledButton(
                  // The engine compares the text again and has the last word.
                  onPressed: left == null && _typed.text == plan.phrase
                      ? _start
                      : null,
                  style: FilledButton.styleFrom(
                    backgroundColor: AjianColors.warning,
                  ),
                  child: Text(l.lsErase(fmt.count(plan.items))),
                ),
              ],
            ),
          ],
        ),
      ],
    );
  }
}
