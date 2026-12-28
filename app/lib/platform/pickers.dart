import 'dart:io';

import 'package:file_selector/file_selector.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

/// The system dialogs the app needs, behind an interface so tests can
/// answer for the user.
abstract interface class Pickers {
  /// A folder to restore into, or `null` when the user cancels.
  Future<String?> pickFolder();

  /// A disk image file.
  Future<String?> pickImageFile();

  /// A video file for Rawa Rontek.
  Future<String?> pickVideoFile();

  /// Shows [path] in Finder or Explorer.
  Future<void> reveal(String path);
}

class SystemPickers implements Pickers {
  const SystemPickers();

  @override
  Future<String?> pickFolder() => getDirectoryPath();

  @override
  Future<String?> pickImageFile() async {
    final file = await openFile(
      acceptedTypeGroups: const [
        XTypeGroup(
          label: 'Disk image',
          extensions: ['img', 'dd', 'iso', 'bin', 'dmg'],
        ),
      ],
    );
    return file?.path;
  }

  @override
  Future<String?> pickVideoFile() async {
    final file = await openFile(
      acceptedTypeGroups: const [
        XTypeGroup(label: 'Video', extensions: ['mp4', 'mov']),
      ],
    );
    return file?.path;
  }

  @override
  Future<void> reveal(String path) async {
    final command = Platform.isWindows ? 'explorer' : 'open';
    try {
      await Process.run(command, [path]);
    } on ProcessException {
      // Nothing to do: the path stays on screen for the user to open.
    }
  }
}

final pickersProvider = Provider<Pickers>((ref) => const SystemPickers());
