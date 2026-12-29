import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../theme/tokens.dart';
import '../../util/format.dart';
import 'erase_controller.dart';
import 'erase_widgets.dart';

/// The last step before the erase: the plan's phrase has to be typed, then
/// a countdown runs that can be cancelled. Leaving the page ends both, and a
/// question on top of it, such as the one before closing, ends the countdown.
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

  @override
  void initState() {
    super.initState();
    _typed.addListener(() => setState(() {}));
  }

  @override
  void dispose() {
    _timer?.cancel();
    _typed.dispose();
    _field.dispose();
    _cancel.dispose();
    super.dispose();
  }

  void _start() {
    if (_left != null) return;
    setState(() => _left = EraseConfirm.countdown);
    // A key still held down lands on the button that cancels.
    _cancel.requestFocus();
    _timer = Timer.periodic(const Duration(seconds: 1), (timer) {
      // Nobody sees the countdown there, nor the button that cancels it.
      if (Navigator.of(context, rootNavigator: true).canPop()) {
        timer.cancel();
        setState(() => _left = null);
        return;
      }
      final left = _left! - 1;
      setState(() => _left = left > 0 ? left : null);
      if (left > 0) return;
      timer.cancel();
      unawaited(ref.read(eraseProvider.notifier).erase(_typed.text));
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
