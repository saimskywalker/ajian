import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../engine/models.dart';
import '../../engine/native_bridge.dart';
import '../../router.dart';
import '../../state/providers.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../util/log.dart';
import '../scan/session_controller.dart';
import '../shared/source_text.dart';

class ResultsHeader extends ConsumerWidget {
  const ResultsHeader({super.key, required this.session});

  final ActiveSession session;

  Future<void> _release(BuildContext context, WidgetRef ref) async {
    final messages = ScaffoldMessenger.of(context);
    final l = context.l10n;
    final sessions = ref.read(sessionProvider.notifier);
    try {
      await ref.read(engineProvider).releaseDrive(session.id);
    } on EngineFailure catch (error) {
      logError('the drive was not released', error);
      if (error.message == driveInUseFailure) {
        messages.showSnackBar(SnackBar(content: Text(l.driveInUse)));
      }
      return;
    }
    await sessions.refresh();
    if (context.mounted) ref.invalidate(sessionsProvider);
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final fmt = context.fmt;
    final progress = session.progress;
    final model = sourceModel(l, fmt, session.info.source);
    final count = fmt.count(progress.foundTotal);
    final finished = session.info.finishedAt;
    final running = !progress.isOver;
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              InkWell(
                onTap: () => context.go(Routes.sessions),
                child: Text(
                  l.crumbPancasona,
                  style: const TextStyle(
                    fontSize: 13.5,
                    color: AjianColors.primary,
                  ),
                ),
              ),
              const SizedBox(height: 2),
              Semantics(
                header: true,
                child: Text(
                  session.info.name,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: AjianText.pageTitle,
                ),
              ),
              const SizedBox(height: 2),
              Text(
                running || finished == null
                    ? l.resultsMetaRunning(model, count)
                    : l.resultsMetaDone(model, fmt.dateTime(finished), count),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: AjianText.muted,
              ),
            ],
          ),
        ),
        const SizedBox(width: 16),
        if (running)
          _ScanStrip(progress: progress)
        else ...[
          if (session.info.source.devicePath != null &&
              !session.info.driveMissing) ...[
            Tooltip(
              message: l.driveReleaseTip,
              child: TextButton(
                onPressed: () => _release(context, ref),
                child: Text(l.driveRelease),
              ),
            ),
            const SizedBox(width: 8),
          ],
          OutlinedButton(
            onPressed: () async {
              // A drive is chosen again from the list: another one may be
              // plugged in under the same name by now.
              if (session.info.source.devicePath != null) {
                return context.go(Routes.home);
              }
              await ref.read(sessionProvider.notifier).rescan();
              if (context.mounted) context.go(Routes.scan);
            },
            child: Text(l.rescan),
          ),
        ],
      ],
    );
  }
}

/// A reminder that the scan is still running, with the way back to it.
class _ScanStrip extends StatelessWidget {
  const _ScanStrip({required this.progress});

  final ScanProgress progress;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final percent = (progress.fraction * 100).round();
    return Container(
      constraints: const BoxConstraints(maxWidth: 380),
      padding: const EdgeInsets.fromLTRB(14, 6, 6, 6),
      decoration: BoxDecoration(
        color: AjianColors.primaryTint,
        borderRadius: BorderRadius.circular(12),
        border: Border.all(color: AjianColors.line),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Flexible(
            child: Text(
              l.scanStillRunning('$percent'),
              style: const TextStyle(fontSize: 13, color: AjianColors.soft),
            ),
          ),
          TextButton(
            onPressed: () => context.go(Routes.scan),
            child: Text(l.openScan),
          ),
        ],
      ),
    );
  }
}
