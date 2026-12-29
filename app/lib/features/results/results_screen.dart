import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../router.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../restore/plan_panel.dart';
import '../scan/session_controller.dart';
import '../shared/unreadable_notice.dart';
import '../shared/unsearched_notice.dart';
import 'collections_row.dart';
import 'filter_bar.dart';
import 'health_chips.dart';
import 'items_view.dart';
import 'results_header.dart';
import 'side_panel.dart';

/// Hasil: choose what to restore. Filters on top, the original folders
/// on the left, the files in the middle, the restore plan on the right.
class ResultsScreen extends ConsumerWidget {
  const ResultsScreen({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final session = ref.watch(sessionProvider);
    if (session == null) {
      return SimplePage(
        title: l.navSessions,
        children: [
          Text(l.noActiveScan),
          const SizedBox(height: 16),
          Align(
            alignment: Alignment.centerLeft,
            child: FilledButton(
              onPressed: () => context.go(Routes.sessions),
              child: Text(l.navSessions),
            ),
          ),
        ],
      );
    }
    return Padding(
      padding: const EdgeInsets.fromLTRB(28, 22, 28, 20),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          ResultsHeader(session: session),
          if (session.progress.unsearched > 0) ...[
            const SizedBox(height: 10),
            UnsearchedNotice(bytes: session.progress.unsearched),
          ],
          if (session.progress.unreadableBytes > 0) ...[
            const SizedBox(height: 10),
            UnreadableNotice(bytes: session.progress.unreadableBytes),
          ],
          if (session.info.driveMissing) ...[
            const SizedBox(height: 10),
            Text(
              l.sessionDriveMissing,
              style: AjianText.muted.copyWith(
                height: 1.45,
                color: AjianColors.warning,
              ),
            ),
          ],
          const SizedBox(height: 14),
          const HealthChips(),
          const CollectionsRow(),
          const SizedBox(height: 12),
          FilterBar(session: session.info),
          const SizedBox(height: 14),
          Expanded(
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const SizedBox(width: 196, child: SidePanelView()),
                const SizedBox(width: 16),
                Expanded(child: ItemsView(sessionId: session.id)),
                const SizedBox(width: 16),
                const SizedBox(width: 320, child: PlanPanel()),
              ],
            ),
          ),
        ],
      ),
    );
  }
}
