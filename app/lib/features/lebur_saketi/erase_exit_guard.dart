import 'dart:async';
import 'dart:ui';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../router.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import 'erase_controller.dart';

/// Keeps the app open while an erase runs: closing it then would leave a
/// half overwritten file and no report. Asks whether to stop instead.
class EraseExitGuard extends ConsumerStatefulWidget {
  const EraseExitGuard({super.key, required this.child});

  final Widget child;

  @override
  ConsumerState<EraseExitGuard> createState() => _EraseExitGuardState();
}

class _EraseExitGuardState extends ConsumerState<EraseExitGuard> {
  late final AppLifecycleListener _listener;
  bool _asking = false;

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
  void dispose() {
    _listener.dispose();
    super.dispose();
  }

  Future<AppExitResponse> _exitRequested() async {
    if (ref.read(eraseProvider).step != EraseStep.erasing) {
      return AppExitResponse.exit;
    }
    // The system gets its answer at once; the person decides in the dialog.
    if (!_asking) unawaited(_ask());
    return AppExitResponse.cancel;
  }

  Future<void> _ask() async {
    _asking = true;
    final stop = await showDialog<bool>(
      context: context,
      builder: (context) {
        final l = context.l10n;
        return AlertDialog(
          scrollable: true,
          title: Text(l.lsCloseTitle, style: AjianText.dialogTitle),
          content: Text(l.lsCloseBody),
          actions: [
            OutlinedButton(
              onPressed: () => Navigator.pop(context, true),
              child: Text(l.lsCloseStop),
            ),
            FilledButton(
              autofocus: true,
              onPressed: () => Navigator.pop(context, false),
              child: Text(l.lsCloseKeep),
            ),
          ],
        );
      },
    );
    _asking = false;
    if (stop != true || !mounted) return;
    ref.read(eraseProvider.notifier).stop();
    ref.read(routerProvider).go(Routes.leburSaketi);
  }

  @override
  Widget build(BuildContext context) => widget.child;
}
