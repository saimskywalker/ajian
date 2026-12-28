import '../../engine/models.dart';

/// Whether [destination] lies on [source]. Restoring there would
/// overwrite the very data being recovered, so the interface refuses it.
///
/// Paths are compared by their parts: `/Volumes/SD` holds
/// `/Volumes/SD/Pemulihan` but not `/Volumes/SD2`. Windows paths ignore
/// case. The root `/` is skipped: every Unix path lies below it, and it
/// stands for the system volume only when nothing more specific is
/// mounted there, which the engine decides, not this rule.
///
/// For a disk image the rule is the engine's: the destination must not be
/// a folder that holds the image file, directly or further down.
bool isOnSource(String destination, Source source) {
  final target = _parts(destination);
  if (target.isEmpty) return false;
  final image = source.imagePath;
  if (image != null && _isWindows(image) == _isWindows(destination)) {
    final file = _parts(image);
    final windows = _isWindows(image);
    var holds = file.length > target.length;
    for (var i = 0; holds && i < target.length; i++) {
      holds = windows
          ? file[i].toLowerCase() == target[i].toLowerCase()
          : file[i] == target[i];
    }
    if (holds) return true;
  }
  for (final mount in source.mountPoints) {
    final windows = _isWindows(mount);
    if (windows != _isWindows(destination)) continue;
    final root = _parts(mount);
    if (root.isEmpty) continue;
    if (root.length > target.length) continue;
    var inside = true;
    for (var i = 0; i < root.length; i++) {
      final same = windows
          ? root[i].toLowerCase() == target[i].toLowerCase()
          : root[i] == target[i];
      if (!same) {
        inside = false;
        break;
      }
    }
    if (inside) return true;
  }
  return false;
}

bool _isWindows(String path) => RegExp(r'^[A-Za-z]:').hasMatch(path);

List<String> _parts(String path) =>
    path.split(RegExp(r'[/\\]')).where((part) => part.isNotEmpty).toList();
