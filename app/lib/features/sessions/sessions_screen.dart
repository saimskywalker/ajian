import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../engine/models.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../home/recent_sessions.dart';
import '../scan/session_controller.dart';
import '../shared/source_text.dart';

/// Sesi tersimpan: every scan that can be opened again.
class SessionsScreen extends ConsumerWidget {
  const SessionsScreen({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final sessions = ref.watch(sessionsProvider).value ?? const [];
    return SimplePage(
      title: l.navSessions,
      subtitle: l.sessionsIntro,
      children: [
        if (ref.watch(sessionsProvider).hasValue && sessions.isEmpty)
          Text(l.sessionsEmpty, style: AjianText.muted),
        for (final session in sessions)
          Padding(
            padding: const EdgeInsets.only(bottom: 10),
            child: _SessionRow(session: session),
          ),
      ],
    );
  }
}

class _SessionRow extends ConsumerWidget {
  const _SessionRow({required this.session});

  final SessionInfo session;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final fmt = context.fmt;
    final at = session.finishedAt;
    final status = switch (session.status) {
      ScanStatus.running => l.sessionRunning,
      ScanStatus.paused => l.sessionPaused,
      ScanStatus.finished => l.sessionFinished(
        fmt.dateTime(at ?? session.startedAt),
      ),
      ScanStatus.stopped => l.sessionStopped(
        fmt.dateTime(at ?? session.startedAt),
      ),
    };
    return Semantics(
      button: true,
      label: l.openSession(session.name),
      child: Material(
        color: AjianColors.white,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(16),
          side: const BorderSide(color: AjianColors.line),
        ),
        child: InkWell(
          onTap: () => openSession(context, ref, session.id),
          customBorder: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(16),
          ),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 14),
            child: Row(
              children: [
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        session.name,
                        style: const TextStyle(
                          fontSize: 15,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const SizedBox(height: 3),
                      Text(
                        '${sourceModel(l, fmt, session.source)} · $status',
                        style: AjianText.small.copyWith(fontSize: 13),
                      ),
                      if (session.imageMissing || session.driveMissing) ...[
                        const SizedBox(height: 4),
                        Text(
                          session.driveMissing
                              ? l.sessionDriveMissing
                              : l.sessionImageMissing(
                                  session.source.imagePath ?? session.name,
                                ),
                          style: AjianText.small.copyWith(
                            fontSize: 13,
                            color: AjianColors.warning,
                          ),
                        ),
                      ],
                    ],
                  ),
                ),
                const SizedBox(width: 12),
                Text(sessionSummary(l, fmt, session), style: AjianText.muted),
                const SizedBox(width: 8),
                const Icon(
                  Icons.chevron_right,
                  size: 20,
                  color: AjianColors.muted,
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
