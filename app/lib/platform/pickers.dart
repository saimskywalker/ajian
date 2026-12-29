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

  /// Shows [path] in Finder, Explorer or the file manager.
  Future<void> reveal(String path);
}

/// The program that shows a folder on [os], a [Platform.operatingSystem].
String fileManagerCommand(String os) => switch (os) {
  'windows' => 'explorer',
  'macos' => 'open',
  // The desktop's own choice of file manager.
  _ => 'xdg-open',
};

/// The endings to filter a file dialog by on [os]. GTK, on Linux, tells
/// `.MP4` from `.mp4`, and cameras write the first.
List<String> dialogExtensions(String os, List<String> extensions) => [
  ...extensions,
  if (os == 'linux')
    for (final extension in extensions) extension.toUpperCase(),
];

class SystemPickers implements Pickers {
  const SystemPickers();

  @override
  Future<String?> pickFolder() => getDirectoryPath();

  @override
  Future<String?> pickImageFile() async {
    final file = await openFile(
      acceptedTypeGroups: [
        XTypeGroup(
          label: 'Disk image',
          extensions: dialogExtensions(Platform.operatingSystem, const [
            'img',
            'dd',
            'iso',
            'bin',
            'dmg',
          ]),
        ),
      ],
    );
    return file?.path;
  }

  @override
  Future<String?> pickVideoFile() async {
    final file = await openFile(
      acceptedTypeGroups: [
        XTypeGroup(
          label: 'Video',
          extensions: dialogExtensions(Platform.operatingSystem, const [
            'mp4',
            'mov',
          ]),
        ),
      ],
    );
    return file?.path;
  }

  @override
  Future<void> reveal(String path) async {
    try {
      await Process.run(fileManagerCommand(Platform.operatingSystem), [path]);
    } on ProcessException {
      // Nothing to do: the path stays on screen for the user to open.
    }
  }
}

final pickersProvider = Provider<Pickers>((ref) => const SystemPickers());
