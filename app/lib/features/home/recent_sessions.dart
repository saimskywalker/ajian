import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../engine/models.dart';
import '../../router.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../scan/session_controller.dart';
import '../shared/source_text.dart';

/// The last three sessions, as cards.
class RecentSessions extends ConsumerWidget {
  const RecentSessions({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final sessions = ref.watch(sessionsProvider).value ?? const [];
    if (sessions.isEmpty) return const SizedBox.shrink();
    final shown = sessions.take(3).toList();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          mainAxisAlignment: MainAxisAlignment.spaceBetween,
          children: [
            Semantics(
              header: true,
              child: Text(
                l.recentSessions,
                style: const TextStyle(
                  fontSize: 15,
                  fontWeight: FontWeight.w600,
                  color: AjianColors.soft,
                ),
              ),
            ),
            TextButton(
              onPressed: () => context.go(Routes.sessions),
              child: Text(l.seeAll),
            ),
          ],
        ),
        const SizedBox(height: 8),
        Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            for (var i = 0; i < 3; i++) ...[
              if (i > 0) const SizedBox(width: 14),
              Expanded(
                child: i < shown.length
                    ? SessionCard(session: shown[i])
                    : const SizedBox.shrink(),
              ),
            ],
          ],
        ),
      ],
    );
  }
}

/// Opens a session and shows its results.
Future<void> openSession(
  BuildContext context,
  WidgetRef ref,
  String sessionId,
) async {
  await ref.read(sessionProvider.notifier).open(sessionId);
  if (context.mounted) context.go(Routes.results);
}

class SessionCard extends ConsumerWidget {
  const SessionCard({super.key, required this.session});

  final SessionInfo session;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    return Semantics(
      button: true,
      label: l.openSession(session.name),
      child: Material(
        color: AjianColors.white,
        clipBehavior: Clip.antiAlias,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(16),
          side: const BorderSide(color: AjianColors.line),
        ),
        child: InkWell(
          onTap: () => openSession(context, ref, session.id),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              SizedBox(
                height: 104,
                child: session.dominantKind == Kind.document
                    ? const _PagePattern()
                    : _TilePattern(warm: session.id.hashCode.isOdd),
              ),
              Padding(
                padding: const EdgeInsets.fromLTRB(14, 12, 14, 12),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      session.name,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: const TextStyle(
                        fontSize: 14.5,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    const SizedBox(height: 3),
                    Text(
                      sessionSummary(l, context.fmt, session),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: AjianText.small.copyWith(fontSize: 13),
                    ),
                    if (session.imageMissing || session.driveMissing) ...[
                      const SizedBox(height: 3),
                      Text(
                        session.driveMissing
                            ? l.sessionDriveMissingShort
                            : l.sessionImageMissingShort,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: AjianText.small.copyWith(
                          fontSize: 13,
                          color: AjianColors.warning,
                        ),
                      ),
                    ],
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Eight soft tiles: a session of photos, seen from far away.
class _TilePattern extends StatelessWidget {
  const _TilePattern({required this.warm});

  final bool warm;

  static const _cool = [
    0xFFB7CFC1, 0xFFD9C9A8, 0xFF9DB9A9, 0xFFC9B48E, //
    0xFFA9C3B4, 0xFFE2D5BA, 0xFFB7CFC1, 0xFFD9C9A8,
  ];
  static const _warm = [
    0xFFD9C9A8, 0xFFC9B48E, 0xFFE2D5BA, 0xFFB7CFC1, //
    0xFFE2D5BA, 0xFFA9C3B4, 0xFFD9C9A8, 0xFFC9B48E,
  ];

  @override
  Widget build(BuildContext context) {
    final colors = warm ? _warm : _cool;
    Widget row(int start) => Expanded(
      child: Row(
        children: [
          for (var i = 0; i < 4; i++) ...[
            if (i > 0) const SizedBox(width: 6),
            Expanded(
              child: DecoratedBox(
                decoration: BoxDecoration(
                  color: Color(colors[start + i]),
                  borderRadius: BorderRadius.circular(6),
                ),
                child: const SizedBox.expand(),
              ),
            ),
          ],
        ],
      ),
    );
    return ColoredBox(
      color: warm ? const Color(0xFFF4ECDD) : AjianColors.selected,
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(children: [row(0), const SizedBox(height: 6), row(4)]),
      ),
    );
  }
}

/// Four grey lines: a session of documents.
class _PagePattern extends StatelessWidget {
  const _PagePattern();

  @override
  Widget build(BuildContext context) => ColoredBox(
    color: AjianColors.sidebar,
    child: Padding(
      padding: const EdgeInsets.fromLTRB(18, 16, 18, 16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          for (final (i, share) in const [0.7, 0.9, 0.8, 0.55].indexed) ...[
            if (i > 0) const SizedBox(height: 7),
            FractionallySizedBox(
              widthFactor: share,
              child: Container(
                height: 8,
                decoration: BoxDecoration(
                  color: i == 0 ? const Color(0xFFD8CFBF) : AjianColors.line,
                  borderRadius: BorderRadius.circular(4),
                ),
              ),
            ),
          ],
        ],
      ),
    ),
  );
}
