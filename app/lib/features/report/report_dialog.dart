import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../widgets/controls.dart';
import '../scan/session_controller.dart';
import 'report_writer.dart';

/// Laporkan masalah: says exactly what the report holds and saves it to
/// a file. Sending comes with the account server.
Future<void> showReportDialog(BuildContext context) => showDialog<void>(
  context: context,
  barrierColor: const Color(0x611F1D1A),
  builder: (_) => const ReportDialog(),
);

class ReportDialog extends ConsumerStatefulWidget {
  const ReportDialog({super.key});

  @override
  ConsumerState<ReportDialog> createState() => _ReportDialogState();
}

class _ReportDialogState extends ConsumerState<ReportDialog> {
  final _note = TextEditingController();
  late final String _id = reportId(DateTime.now());
  String? _savedPath;
  String? _error;

  @override
  void dispose() {
    _note.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    final locale = Localizations.localeOf(context).languageCode;
    final session = ref.read(sessionProvider);
    try {
      final directory = await ref.read(reportDirectoryProvider.future);
      final file = await writeReport(
        directory,
        buildReport(
          id: _id,
          created: DateTime.now(),
          locale: locale,
          note: _note.text.trim(),
          session: session?.info,
          progress: session?.progress,
        ),
      );
      if (mounted) setState(() => _savedPath = file.path);
    } on FileSystemException catch (e) {
      if (mounted) setState(() => _error = e.message);
    }
  }

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final saved = _savedPath;
    final error = _error;
    return Dialog(
      insetPadding: const EdgeInsets.all(24),
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 560),
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(26),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Semantics(
                      header: true,
                      child: Text(l.reportTitle, style: AjianText.dialogTitle),
                    ),
                  ),
                  SquareIconButton(
                    icon: Icons.close,
                    label: l.close,
                    onPressed: () => Navigator.of(context).pop(),
                  ),
                ],
              ),
              const SizedBox(height: 6),
              Text(l.reportIntro, style: AjianText.muted.copyWith(height: 1.5)),
              const SizedBox(height: 14),
              Container(
                padding: const EdgeInsets.all(12),
                decoration: BoxDecoration(
                  color: AjianColors.panel,
                  borderRadius: BorderRadius.circular(12),
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(l.reportCode(_id), style: AjianText.mono),
                    const SizedBox(height: 4),
                    Text(
                      l.reportSentence,
                      style: const TextStyle(fontSize: 13),
                    ),
                  ],
                ),
              ),
              const SizedBox(height: 14),
              Text(l.reportIncludes, style: AjianText.label),
              const SizedBox(height: 4),
              for (final line in [
                l.reportItemVersion,
                l.reportItemSession,
                l.reportItemNote,
              ])
                Padding(
                  padding: const EdgeInsets.only(top: 3),
                  child: Text(
                    '•  $line',
                    style: const TextStyle(fontSize: 13.5),
                  ),
                ),
              const SizedBox(height: 14),
              TextField(
                controller: _note,
                minLines: 3,
                maxLines: 5,
                decoration: InputDecoration(
                  labelText: l.reportNoteLabel,
                  hintText: l.reportNoteHint,
                  alignLabelWithHint: true,
                ),
              ),
              const SizedBox(height: 10),
              Text(l.reportOffline, style: AjianText.small),
              if (saved != null) ...[
                const SizedBox(height: 12),
                Semantics(
                  liveRegion: true,
                  child: Text(
                    l.reportSaved(_id),
                    style: const TextStyle(
                      fontSize: 13.5,
                      fontWeight: FontWeight.w600,
                      color: AjianColors.intactFg,
                    ),
                  ),
                ),
                SelectableText(saved, style: AjianText.mono),
              ],
              if (error != null) ...[
                const SizedBox(height: 12),
                Text(
                  l.reportFailed(error),
                  style: const TextStyle(
                    fontSize: 13,
                    fontWeight: FontWeight.w600,
                    color: AjianColors.warning,
                  ),
                ),
              ],
              const SizedBox(height: 16),
              Wrap(
                alignment: WrapAlignment.end,
                spacing: 10,
                children: [
                  OutlinedButton(
                    onPressed: () => Navigator.of(context).pop(),
                    child: Text(l.close),
                  ),
                  if (saved == null)
                    FilledButton(onPressed: _save, child: Text(l.reportSave)),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }
}
