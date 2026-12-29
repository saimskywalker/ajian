import 'dart:async';
import 'dart:ui';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../router.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import 'erase_controller.dart';

/// Keeps the app open while an erase runs: closing it then would leave a
/// half overwritten file and no report. Asks whether to stop instead. After
/// the app lost sight of an erase it only warns.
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

  /// The person wants to close although an erase may still be ending.
  bool _leaving = false;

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
      debugPrint('Ajian: the exit: $error');
    }
  }

  @override
  void dispose() {
    _listener.dispose();
    super.dispose();
  }

  Future<AppExitResponse> _exitRequested() async {
    final flow = ref.read(eraseProvider);
    final erasing = flow.step == EraseStep.erasing;
    if (_leaving || !(erasing || flow.mayBeEnding)) {
      return AppExitResponse.exit;
    }
    // The system gets its answer at once; the person decides in the dialog.
    if (!_asking) unawaited(erasing ? _askToStop() : _askToLeave());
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

  Future<void> _askToLeave() async {
    final l = context.l10n;
    _leaving = await _ask(
      title: l.lsLeaveTitle,
      body: l.lsLeaveBody,
      yes: l.lsLeaveAnyway,
      no: l.lsLeaveWait,
    );
    if (!_leaving) return;
    // Comes back to [_exitRequested], which now says yes.
    await ServicesBinding.instance.exitApplication(AppExitType.cancelable);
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
