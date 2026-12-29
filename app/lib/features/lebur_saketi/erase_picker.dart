import 'package:file_selector/file_selector.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

/// The system dialogs that choose what to erase, behind an interface so
/// tests can answer for the user.
abstract interface class ErasePicker {
  /// Files, or an empty list when the user cancels.
  Future<List<String>> pickFiles();

  /// Folders, or an empty list when the user cancels.
  Future<List<String>> pickFolders();
}

class SystemErasePicker implements ErasePicker {
  const SystemErasePicker();

  @override
  Future<List<String>> pickFiles() async => [
    for (final file in await openFiles()) file.path,
  ];

  @override
  Future<List<String>> pickFolders() async =>
      (await getDirectoryPaths()).nonNulls.toList();
}

final erasePickerProvider = Provider<ErasePicker>(
  (ref) => const SystemErasePicker(),
);
