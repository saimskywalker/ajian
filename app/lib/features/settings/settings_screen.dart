import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../state/providers.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../report/report_dialog.dart';

/// Pengaturan. Language works; the other preferences of docs/DESIGN.md
/// are listed and switched off until they exist.
class SettingsScreen extends ConsumerWidget {
  const SettingsScreen({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l = context.l10n;
    final locale = ref.watch(localeProvider);
    return SimplePage(
      title: l.settingsTitle,
      children: [
        _Section(
          title: l.language,
          child: SegmentedButton<String>(
            showSelectedIcon: false,
            segments: [
              ButtonSegment(value: 'id', label: Text(l.languageId)),
              ButtonSegment(value: 'en', label: Text(l.languageEn)),
            ],
            selected: {locale.languageCode},
            onSelectionChanged: (choice) =>
                ref.read(localeProvider.notifier).set(Locale(choice.first)),
          ),
        ),
        _Section(
          title: l.theme,
          note: '${l.themeDark}: ${l.notInThisBuild.toLowerCase()}',
          child: SegmentedButton<bool>(
            showSelectedIcon: false,
            segments: [
              ButtonSegment(value: false, label: Text(l.themeLight)),
              ButtonSegment(
                value: true,
                enabled: false,
                label: Text(l.themeDark),
              ),
            ],
            selected: const {false},
          ),
        ),
        _Switch(title: l.expertMode, note: l.expertModeDesc),
        _Switch(title: l.updateCheck, note: l.offByDefault),
        _Switch(title: l.usageStats, note: l.offByDefault),
        _Section(
          title: l.help,
          note: l.reportDesc,
          child: OutlinedButton(
            onPressed: () => showReportDialog(context),
            child: Text(l.reportTitle),
          ),
        ),
      ],
    );
  }
}

class _Section extends StatelessWidget {
  const _Section({required this.title, required this.child, this.note});

  final String title;
  final String? note;
  final Widget child;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.only(bottom: 12),
    child: AjianCard(
      radius: 16,
      child: Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  title,
                  style: const TextStyle(
                    fontSize: 15,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                if (note != null) ...[
                  const SizedBox(height: 2),
                  Text(note!, style: AjianText.small.copyWith(fontSize: 13)),
                ],
              ],
            ),
          ),
          const SizedBox(width: 16),
          child,
        ],
      ),
    ),
  );
}

/// A preference that is planned and not there yet: shown, switched off.
class _Switch extends StatelessWidget {
  const _Switch({required this.title, required this.note});

  final String title;
  final String note;

  @override
  Widget build(BuildContext context) => _Section(
    title: title,
    note: '$note ${context.l10n.notInThisBuild}.',
    child: Semantics(
      label: title,
      child: const Switch(value: false, onChanged: null),
    ),
  );
}
