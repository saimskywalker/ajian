import 'dart:convert';
import 'dart:io';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:path_provider/path_provider.dart';

import '../../engine/models.dart';

/// Where diagnostic reports are saved. Tests point it at a temporary
/// folder.
final reportDirectoryProvider = FutureProvider<Directory>((ref) async {
  final base = await getApplicationSupportDirectory();
  return Directory('${base.path}${Platform.pathSeparator}reports');
});

/// The contents of a diagnostic report. It never holds file names or
/// file contents: only what kind of drive was scanned and how it went.
Map<String, Object?> buildReport({
  required String id,
  required DateTime created,
  required String locale,
  required String note,
  SessionInfo? session,
  ScanProgress? progress,
}) => {
  'id': id,
  'created': created.toUtc().toIso8601String(),
  'app': {'name': 'Ajian', 'version': '0.1.0'},
  'system': {
    'os': Platform.operatingSystem,
    'version': Platform.operatingSystemVersion,
  },
  'locale': locale,
  if (session != null)
    'scan': {
      'source': session.source.kind.name,
      'medium': session.source.medium.name,
      'size_bytes': session.source.sizeBytes,
      'filesystem': session.source.filesystem,
      'status': (progress?.status ?? session.status).name,
      'stage': progress?.stage.name,
      'found': progress?.foundTotal ?? session.itemCount,
    },
  'note': note,
};

String reportId(DateTime now) {
  String two(int v) => v.toString().padLeft(2, '0');
  return 'AJN-R-${now.year}${two(now.month)}${two(now.day)}-'
      '${two(now.hour)}${two(now.minute)}${two(now.second)}';
}

/// Writes [report] into [directory] and returns the file.
Future<File> writeReport(
  Directory directory,
  Map<String, Object?> report,
) async {
  await directory.create(recursive: true);
  final file = File(
    '${directory.path}${Platform.pathSeparator}${report['id']}.json',
  );
  return file.writeAsString(
    const JsonEncoder.withIndent('  ').convert(report),
    flush: true,
  );
}
