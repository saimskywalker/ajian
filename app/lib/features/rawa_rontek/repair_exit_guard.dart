import 'dart:async';
import 'dart:ui';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../router.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../util/log.dart';
import '../lebur_saketi/erase_controller.dart';
import 'repair_controller.dart';
import 'repair_text.dart';

/// Keeps the app open while a repair runs, and asks whether to stop it. When
/// the repair does not come to its stop, or the app lost sight of it, there is
/// only a warning.
///
/// Belongs inside the guard of an erase, which is asked first. That one also
/// tells the system that the app wants to be asked.
class RepairExitGuard extends ConsumerStatefulWidget {
  const RepairExitGuard({super.key, required this.child});

  final Widget child;

  @override
  ConsumerState<RepairExitGuard> createState() => _RepairExitGuardState();
}

class _RepairExitGuardState extends ConsumerState<RepairExitGuard> {
  late final AppLifecycleListener _listener;

  /// The question on screen.
  Route<bool>? _question;

  /// The job of the repair that the person wants to leave behind. Says
  /// nothing about any other repair.
  int? _leaving;

  @override
  void initState() {
    super.initState();
    _listener = AppLifecycleListener(onExitRequested: _exitRequested);
    // Once the repair is over there is nothing left to ask.
    ref.listenManual(
      repairProvider.select((flow) => flow.step == RepairStep.running),
      (_, running) {
        final question = _question;
        if (!running && question != null) {
          // Only this one: the guard of an erase may have asked on top.
          Navigator.of(context, rootNavigator: true).removeRoute(question);
        }
      },
    );
  }

  @override
  void dispose() {
    _listener.dispose();
    super.dispose();
  }

  Future<AppExitResponse> _exitRequested() async {
    final running = ref.read(repairProvider).step == RepairStep.running;
    final unattended = ref.read(repairProvider.notifier).unattended;
    if (unattended == null ? !running : unattended == _leaving) {
      return AppExitResponse.exit;
    }
    // The system gets its answer at once; the person decides in the dialog.
    if (_question == null && !_eraseAsks) {
      unawaited(unattended == null ? _askToStop() : _askToLeave(unattended));
    }
    return AppExitResponse.cancel;
  }

  /// Whether the question about an erase is on screen. One at a time.
  bool get _eraseAsks {
    final erase = ref.read(eraseProvider.notifier);
    final open =
        ref.read(eraseProvider).step == EraseStep.erasing ||
        erase.unattended != null;
    return open && ModalRoute.of(context)?.isCurrent == false;
  }

  Future<void> _askToStop() async {
    final l = context.l10n;
    final stop = await _ask(
      title: l.rrCloseTitle,
      body: l.rrCloseBody,
      yes: l.rrCloseStop,
      no: l.rrCloseKeep,
    );
    if (!stop || !mounted) return;
    ref.read(repairProvider.notifier).stop();
    ref.read(routerProvider).go(Routes.rawaRontek);
  }

  Future<void> _askToLeave(int job) async {
    final l = context.l10n;
    final leave = await _ask(
      title: l.rrLeaveTitle,
      body: withHiddenHint(l, l.rrLeaveBody),
      yes: l.lsLeaveAnyway,
      no: l.lsLeaveWait,
    );
    if (!leave) return;
    _leaving = job;
    try {
      // Comes back to [_exitRequested], which now says yes.
      await WidgetsBinding.instance.exitApplication(AppExitType.cancelable);
    } on Object catch (error) {
      logError('the exit', error);
    }
  }

  Future<bool> _ask({
    required String title,
    required String body,
    required String yes,
    required String no,
  }) async {
    final question = DialogRoute<bool>(
      context: context,
      builder: (context) => AlertDialog(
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
      ),
    );
    _question = question;
    final answer = await Navigator.of(
      context,
      rootNavigator: true,
    ).push(question);
    _question = null;
    return answer ?? false;
  }

  @override
  Widget build(BuildContext context) => widget.child;
}
