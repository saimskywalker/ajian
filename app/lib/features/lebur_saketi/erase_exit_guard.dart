import 'dart:async';
import 'dart:ui';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../router.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../util/log.dart';
import 'erase_controller.dart';
import 'interruptions.dart';

/// Keeps the app open while an erase runs: closing it then would leave a
/// half overwritten file and no report. Asks whether to stop instead. When
/// the erase does not come to its stop, or the app lost sight of it, there is
/// only a warning.
class EraseExitGuard extends ConsumerStatefulWidget {
  const EraseExitGuard({super.key, required this.child});

  final Widget child;

  @override
  ConsumerState<EraseExitGuard> createState() => _EraseExitGuardState();
}

class _EraseExitGuardState extends ConsumerState<EraseExitGuard> {
  /// To the app delegate of macOS. Nobody listens on the other systems.
  static const _native = OptionalMethodChannel('ajian/exit');

  late final AppLifecycleListener _listener;
  bool _asking = false;

  /// The job of the erase that the person wants to leave behind. Says nothing
  /// about any other erase.
  int? _leaving;

  @override
  void initState() {
    super.initState();
    _listener = AppLifecycleListener(onExitRequested: _exitRequested);
    // Once the erase is over there is nothing left to ask.
    ref.listenManual(
      eraseProvider.select((flow) => flow.step == EraseStep.erasing),
      (_, erasing) {
        if (!erasing && _asking) {
          Navigator.of(context, rootNavigator: true).pop(false);
        }
      },
    );
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    unawaited(_ready());
  }

  /// From here on the system asks before it ends the app. It needs the words
  /// for the case that the app does not answer.
  Future<void> _ready() async {
    final l = context.l10n;
    try {
      await _native.invokeMethod<void>('ready', {
        'title': l.quitTitle,
        'body': l.quitBody,
        'wait': l.quitWait,
        'quit': l.quitAnyway,
      });
    } on Object catch (error) {
      logError('the exit', error);
    }
  }

  @override
  void dispose() {
    _listener.dispose();
    super.dispose();
  }

  Future<AppExitResponse> _exitRequested() async {
    // First of all: when the answer does not reach macOS, it asks with a
    // question of its own, which this app does not see.
    ref.read(interruptionsProvider).exitRequested();
    final erasing = ref.read(eraseProvider).step == EraseStep.erasing;
    final unattended = ref.read(eraseProvider.notifier).unattended;
    if (unattended == null ? !erasing : unattended == _leaving) {
      return AppExitResponse.exit;
    }
    // The system gets its answer at once; the person decides in the dialog.
    if (!_asking) {
      unawaited(unattended == null ? _askToStop() : _askToLeave(unattended));
    }
    return AppExitResponse.cancel;
  }

  Future<void> _askToStop() async {
    final l = context.l10n;
    final stop = await _ask(
      title: l.lsCloseTitle,
      body: l.lsCloseBody,
      yes: l.lsCloseStop,
      no: l.lsCloseKeep,
    );
    if (!stop || !mounted) return;
    ref.read(eraseProvider.notifier).stop();
    ref.read(routerProvider).go(Routes.leburSaketi);
  }

  Future<void> _askToLeave(int job) async {
    final l = context.l10n;
    final leave = await _ask(
      title: l.lsLeaveTitle,
      body: l.lsLeaveBody,
      yes: l.lsLeaveAnyway,
      no: l.lsLeaveWait,
    );
    if (!leave) return;
    _leaving = job;
    var answer = AppExitResponse.cancel;
    try {
      // Comes back to [_exitRequested], which now says yes.
      answer = await ServicesBinding.instance.exitApplication(
        AppExitType.cancelable,
      );
    } on Object catch (error) {
      logError('the exit', error);
    }
    // It did not come to that, so the next request asks again.
    if (answer == AppExitResponse.cancel) _leaving = null;
  }

  Future<bool> _ask({
    required String title,
    required String body,
    required String yes,
    required String no,
  }) async {
    _asking = true;
    final answer = await showDialog<bool>(
      context: context,
      builder: (context) {
        return AlertDialog(
          scrollable: true,
          title: Text(title, style: AjianText.dialogTitle),
          content: Text(body),
          actions: [
            OutlinedButton(
              onPressed: () => Navigator.pop(context, true),
              child: Text(yes),
            ),
            FilledButton(
              autofocus: true,
              onPressed: () => Navigator.pop(context, false),
              child: Text(no),
            ),
          ],
        );
      },
    );
    _asking = false;
    return answer ?? false;
  }

  @override
  Widget build(BuildContext context) => widget.child;
}
