import 'dart:io';

import 'package:flutter/foundation.dart';

import '../../engine/models.dart';
import '../../platform/drives.dart';
import '../home/copy_controller.dart';
import '../restore/destination_rule.dart';

final _separator = RegExp(r'[/\\]');

String _fileName(String path) => path.split(_separator).last;

/// The folder [path] is in.
String folderOf(String path) {
  final end = path.length - _fileName(path).length;
  // The separator stays where it is all there is: `/` and `C:\`.
  return end <= 1 || path.substring(0, end - 1).endsWith(':')
      ? path.substring(0, end)
      : path.substring(0, end - 1);
}

/// Whether Ajian repairs files with this ending.
bool isVideoFile(String path) {
  final lower = path.toLowerCase();
  return lower.endsWith('.mp4') || lower.endsWith('.mov');
}

/// Whether something has the name [path], even a link that leads nowhere.
Future<bool> nameTaken(String path) async =>
    await FileSystemEntity.type(path, followLinks: false) !=
    FileSystemEntityType.notFound;

/// A path in [folder] for the repaired [video] that is not [taken], named
/// after it. The name only says where it comes from, not that it plays.
Future<String> newVideoPath(
  String folder,
  String video, {
  Future<bool> Function(String path) taken = nameTaken,
}) async {
  final name = _fileName(video);
  final dot = name.lastIndexOf('.');
  // Safe on every filesystem, never hidden, and short enough everywhere.
  final stem = String.fromCharCodes(
    name
        .substring(0, dot)
        .replaceAll(
          RegExp(
            r'[<>:"|?*\x00-\x1f\x7f-\x9f\u061c\u200b-\u200f\u2028-\u202e'
            r'\u2060-\u206f\ufeff]',
          ),
          '_',
        )
        .replaceFirst(RegExp(r'^\.+'), '_')
        .runes
        .take(50),
  );
  final windows = !folder.startsWith('/');
  final start = folder.endsWith('/') || folder.endsWith(r'\')
      ? folder
      : '$folder${windows ? r'\' : '/'}';
  String path(int number) =>
      '$start$stem-ajian${number == 1 ? '' : '-$number'}${name.substring(dot)}';
  var number = 1;
  // The engine refuses a name that is taken, so this may give up.
  try {
    while (number < 1000 && await taken(path(number))) {
      number++;
    }
  } on Object catch (error) {
    // Without the error's own words, which may hold the path.
    debugPrint('Ajian: the name of the new file: ${error.runtimeType}');
  }
  return path(number);
}

/// Whether [folder] is known to be on the drive that holds [video]. `false`
/// also when nobody knows.
bool onSameDrive(
  String video,
  String folder, {
  Iterable<Source> sources = const [],
  Iterable<ExternalDrive> drives = const [],
}) {
  String? letter(String path) =>
      RegExp('^[A-Za-z]:').stringMatch(path)?.toUpperCase();
  return folderOf(video) == folder ||
      (letter(video) != null && letter(video) == letter(folder)) ||
      sources.any((s) => isOnSource(video, s) && isOnSource(folder, s)) ||
      drives.any(
        (d) =>
            isBelowAny(video, d.mountPoints) &&
            isBelowAny(folder, d.mountPoints),
      );
}
