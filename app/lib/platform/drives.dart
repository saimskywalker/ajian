import 'dart:async';
import 'dart:io';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../engine/native_bridge.dart';
import 'plist.dart';
import 'windows_drives.dart';

/// What a drive is, as far as the system says.
enum DriveKind { sdCard, usbStick, external }

/// An external drive that is connected now.
class ExternalDrive {
  const ExternalDrive({
    required this.id,
    required this.name,
    required this.sizeBytes,
    required this.kind,
    this.solidState,
    this.filesystem,
    this.volumeName,
    this.mountPoints = const [],
    this.registryId,
    this.node,
  });

  /// The system's name of the whole disk, such as `disk4`.
  final String id;

  /// The maker's name of the device.
  final String name;
  final int sizeBytes;
  final DriveKind kind;

  /// `true` for flash, `false` for a spinning disk, `null` when the system
  /// does not say.
  final bool? solidState;

  /// The filesystem of the first volume, as the system names it.
  final String? filesystem;

  /// The name of the first volume.
  final String? volumeName;

  /// Where its volumes are mounted. An image of the drive must not be
  /// saved below one of these.
  final List<String> mountPoints;

  /// The number the system gave the drive when it was plugged in. [id] goes
  /// to the next drive in its place, this number does not. `null` when it is
  /// not known for certain.
  final int? registryId;

  /// The path of the device, where it does not follow from [id].
  final String? node;

  /// The device as a whole, unbuffered: what a scan and a copy read.
  String get rawNode => node ?? '/dev/r$id';
}

/// The external disks in the output of `diskutil list -plist physical`,
/// with their volumes.
///
/// [infoOf] gives the output of `diskutil info -plist <id>` for a disk or
/// a volume, or `null` when it could not be had. A disk the system calls
/// internal, virtual or a disk image is left out, whatever the list says.
/// A card in the computer's own SD slot is called internal as well, but
/// its bus gives it away. [external] names the disks the system lists as
/// external; one it says nothing more about is only taken when it is there.
/// [registryIds] are the drives' numbers, by name.
List<ExternalDrive> parseExternalDrives(
  String listPlist,
  String? Function(String id) infoOf, {
  Set<String>? external,
  Map<String, int> registryIds = const {},
}) {
  Map<String, Object?> info(String id) {
    final text = infoOf(id);
    if (text == null) return const {};
    try {
      final value = parsePlist(text);
      return value is Map<String, Object?> ? value : const {};
    } on FormatException {
      return const {};
    }
  }

  final Object? list;
  try {
    list = parsePlist(listPlist);
  } on FormatException {
    return const [];
  }
  final disks = list is Map<String, Object?>
      ? list['AllDisksAndPartitions']
      : null;
  if (disks is! List) return const [];

  final drives = <ExternalDrive>[];
  for (final disk in disks.whereType<Map<String, Object?>>()) {
    final id = disk['DeviceIdentifier'];
    if (id is! String || !RegExp(r'^disk\d+$').hasMatch(id)) continue;
    final whole = info(id);
    if (whole.isEmpty && external != null && !external.contains(id)) continue;
    final card =
        whole['BusProtocol'] == 'Secure Digital' &&
        whole['RemovableMedia'] == true;
    if ((!card &&
            (whole['Internal'] == true || whole['OSInternalMedia'] == true)) ||
        whole['VirtualOrPhysical'] == 'Virtual' ||
        whole['BusProtocol'] == 'Disk Image') {
      continue;
    }
    // The volumes: the partitions, or the disk itself when it has no
    // partition table.
    final parts = disk['Partitions'];
    final volumes = [
      if (parts is List) ...parts.whereType<Map<String, Object?>>(),
      if (parts is! List || parts.isEmpty) disk,
    ];
    final mounts = [
      for (final volume in volumes)
        if (volume['MountPoint'] case final String mount when mount.isNotEmpty)
          mount,
    ];
    String? filesystem, volumeName;
    for (final volume in volumes) {
      final volumeId = volume['DeviceIdentifier'];
      if (volumeId is! String) continue;
      final details = volumeId == id ? whole : info(volumeId);
      final shown =
          details['FilesystemUserVisibleName'] ?? details['FilesystemName'];
      if (shown is String && shown.isNotEmpty) {
        filesystem = shown;
        final name = volume['VolumeName'] ?? details['VolumeName'];
        if (name is String && name.isNotEmpty) volumeName = name;
        break;
      }
    }
    final media = whole['MediaName'];
    final registry = whole['IORegistryEntryName'];
    final name = media is String && media.trim().isNotEmpty
        ? media.trim()
        : registry is String && registry.trim().isNotEmpty
        ? registry.trim().replaceFirst(RegExp(r'\s+Media$'), '')
        : id;
    final size = whole['Size'] ?? whole['IOKitSize'] ?? disk['Size'];
    final protocol = whole['BusProtocol'];
    final solid = whole['SolidState'];
    drives.add(
      ExternalDrive(
        id: id,
        name: name,
        sizeBytes: size is int ? size : 0,
        kind:
            protocol == 'Secure Digital' ||
                RegExp(r'\bSD\b|SDXC|SDHC|Card Reader').hasMatch(name)
            ? DriveKind.sdCard
            : protocol == 'USB' && whole['RemovableMedia'] == true
            ? DriveKind.usbStick
            : DriveKind.external,
        solidState: solid is bool ? solid : null,
        filesystem: filesystem,
        volumeName: volumeName,
        mountPoints: mounts,
        registryId: registryIds[id],
      ),
    );
  }
  return drives;
}

/// The numbers the system gave the whole disks, by name, from the output of
/// `ioreg -a -r -c IOMedia -d 1`.
Map<String, int> parseRegistryIds(String ioregPlist) {
  final Object? media;
  try {
    media = parsePlist(ioregPlist);
  } on FormatException {
    return const {};
  }
  return {
    if (media is List)
      for (final medium in media.whereType<Map<String, Object?>>())
        if (medium
            case {
              'Whole': true,
              'BSD Name': final String name,
              'IORegistryEntryID': final int id,
            }
            when id > 0)
          name: id,
  };
}

/// The free bytes in the last line of `df -k <folder>`, or `null` when the
/// output is not what `df` prints.
int? parseFreeBytes(String dfOutput) {
  final lines = dfOutput.trim().split('\n');
  if (lines.length < 2) return null;
  // Filesystem 1024-blocks Used Available ...; the first column can hold
  // spaces, the numbers cannot.
  final numbers = RegExp(r'\s(\d+)\s+(\d+)\s+(\d+)\s+\d+%')
      .firstMatch(lines.last);
  final blocks = numbers == null ? null : int.tryParse(numbers[3]!);
  return blocks == null ? null : blocks * 1024;
}

/// Why a copy ended without a whole image.
enum CopyFailure {
  /// The administrator prompt was cancelled or refused.
  notAllowed,

  /// The drive stopped giving data before its end. The part that was read
  /// is kept.
  incomplete,

  /// The image file could not be written.
  writeFailed,
}

/// One step of copying a drive to an image file. The last one has [done]
/// or [failure] set.
class CopyProgress {
  const CopyProgress({
    required this.bytesDone,
    required this.bytesTotal,
    this.done = false,
    this.failure,
    this.detail,
  });

  final int bytesDone;
  final int bytesTotal;
  final bool done;
  final CopyFailure? failure;

  /// What the system said, when it said anything.
  final String? detail;

  double get fraction =>
      bytesTotal == 0 ? 0 : (bytesDone / bytesTotal).clamp(0, 1).toDouble();
}

/// Whose window asks for permission before a drive is read. The texts name
/// it and say what to do there.
enum AdminPrompt { macos, windows }

/// The drives of this computer, and copying one to an image file. Nothing
/// here writes to a drive.
abstract interface class DriveService {
  /// `false` where drives cannot be read yet; then [list] is empty.
  bool get supported;

  /// Whose window asks.
  AdminPrompt get prompt;

  /// Whether [copyToImage] works here.
  bool get copies;

  /// Whether reading drives is still being tried out here, which the list
  /// then says.
  bool get trial;

  /// The external drives connected now. Never the internal disk.
  Future<List<ExternalDrive>> list();

  /// The free bytes on the disk that holds [folder], or `null` when the
  /// system does not say.
  Future<int?> freeBytes(String folder);

  /// Copies the whole of [drive] into the new file [imagePath]. The system
  /// asks for an administrator's password first. Cancelling the
  /// subscription stops the copy and removes the unfinished file.
  Stream<CopyProgress> copyToImage(ExternalDrive drive, String imagePath);
}

/// Where drives cannot be read yet: Linux, and Windows as long as
/// [windowsDrivesOn] is off.
class NoDriveService implements DriveService {
  const NoDriveService();

  @override
  bool get supported => false;

  @override
  AdminPrompt get prompt => AdminPrompt.macos;

  @override
  bool get copies => false;

  @override
  bool get trial => false;

  @override
  Future<List<ExternalDrive>> list() async => const [];

  @override
  Future<int?> freeBytes(String folder) async => null;

  @override
  Stream<CopyProgress> copyToImage(ExternalDrive drive, String imagePath) =>
      throw UnsupportedError('Drives cannot be read on this system yet');
}

/// macOS: `diskutil` lists the drives, and `/usr/libexec/authopen` reads
/// one after the system's own administrator prompt. The device is only
/// ever opened for reading, and nothing is unmounted.
class MacDriveService implements DriveService {
  /// [reader] is the program that is given the device node and writes what
  /// it reads to its standard output; [devFolder] is where device nodes
  /// are. Tests replace both to copy an ordinary file.
  const MacDriveService({
    this.reader = '/usr/libexec/authopen',
    this.devFolder = '/dev',
  });

  /// The program that reads the device, after the system's own
  /// administrator prompt.
  final String reader;

  /// The folder of device nodes.
  final String devFolder;

  @override
  bool get supported => true;

  @override
  AdminPrompt get prompt => AdminPrompt.macos;

  @override
  bool get copies => true;

  @override
  bool get trial => false;

  static Future<String?> _diskutil(List<String> arguments) async {
    try {
      final result = await Process.run('/usr/sbin/diskutil', arguments);
      return result.exitCode == 0 ? result.stdout as String : null;
    } on ProcessException {
      return null;
    }
  }

  static Set<String> _diskNames(String list) =>
      RegExp(r'<string>(disk\d+(?:s\d+)?)</string>')
          .allMatches(list)
          .map((m) => m[1]!)
          .toSet();

  static Future<Map<String, int>> _registryIds() async {
    try {
      final result = await Process.run('/usr/sbin/ioreg', const [
        '-a',
        '-r',
        '-c',
        'IOMedia',
        '-d',
        '1',
      ]);
      return result.exitCode == 0
          ? parseRegistryIds(result.stdout as String)
          : const {};
    } on ProcessException {
      return const {};
    }
  }

  @override
  Future<List<ExternalDrive>> list() async {
    final before = await _registryIds();
    final list = await _diskutil(['list', '-plist', 'physical']);
    if (list == null) return const [];
    final external = await _diskutil([
      'list',
      '-plist',
      'external',
      'physical',
    ]);
    // Every disk and volume the list names, asked about once.
    final ids = _diskNames(list);
    final infos = <String, String?>{
      for (final id in ids) id: await _diskutil(['info', '-plist', id]),
    };
    // A drive that was swapped while diskutil was asked has another number
    // now: what was read about it may be about the one before.
    final after = await _registryIds();
    return parseExternalDrives(
      list,
      (id) => infos[id],
      external: _diskNames(external ?? ''),
      registryIds: {
        for (final entry in after.entries)
          if (before[entry.key] == entry.value) entry.key: entry.value,
      },
    );
  }

  @override
  Future<int?> freeBytes(String folder) async {
    try {
      final result = await Process.run('/bin/df', ['-k', folder]);
      return result.exitCode == 0
          ? parseFreeBytes(result.stdout as String)
          : null;
    } on ProcessException {
      return null;
    }
  }

  @override
  Stream<CopyProgress> copyToImage(ExternalDrive drive, String imagePath) {
    // The id comes from diskutil, but it ends up in a command: only the
    // plain form of a whole disk is ever passed on.
    if (!RegExp(r'^disk\d+$').hasMatch(drive.id)) {
      throw ArgumentError.value(drive.id, 'drive', 'not a whole disk');
    }
    final total = drive.sizeBytes;
    late StreamController<CopyProgress> out;
    Process? process;
    Timer? timer;
    var done = 0;
    var cancelled = false;
    // Whether the image file is this copy's own, and whether the copy has
    // said its last word. A file that was there before, or one a finished
    // copy left, is never removed.
    var created = false;
    var finished = false;
    final file = File(imagePath);

    Future<void> run() async {
      final RandomAccessFile sink;
      try {
        // Never over a file that is already there.
        file.createSync(exclusive: true);
        created = true;
        sink = file.openSync(mode: FileMode.writeOnly);
      } on FileSystemException catch (error) {
        out.add(
          CopyProgress(
            bytesDone: 0,
            bytesTotal: total,
            failure: CopyFailure.writeFailed,
            detail: error.osError?.message ?? error.message,
          ),
        );
        if (created) _remove(file);
        finished = true;
        return out.close();
      }
      // Without -w, authopen opens the file for reading only and writes
      // what it reads to its standard output.
      final started = process = await Process.start(reader, [
        '$devFolder/r${drive.id}',
      ]);
      final errors = StringBuffer();
      final stderrDone = started.stderr
          .transform(systemEncoding.decoder)
          .forEach(errors.write);
      out.add(CopyProgress(bytesDone: 0, bytesTotal: total));
      timer = Timer.periodic(const Duration(milliseconds: 250), (_) {
        if (!out.isClosed) {
          out.add(CopyProgress(bytesDone: done, bytesTotal: total));
        }
      });
      Object? writeError;
      try {
        // One chunk at a time: the reader is held back while the disk
        // writes, and leaving the loop closes the pipe, which stops a
        // reader that a signal from this process cannot reach.
        await for (final chunk in started.stdout) {
          if (cancelled) break;
          await sink.writeFrom(chunk);
          done += chunk.length;
        }
        if (!cancelled) await sink.flush();
      } on Object catch (error) {
        writeError = error;
        started.kill();
      }
      try {
        await sink.close();
      } on Object catch (error) {
        writeError ??= error;
      }
      final code = await started.exitCode;
      await stderrDone;
      timer?.cancel();
      if (cancelled) return;
      final said = errors.toString().trim();
      final detail = said.isEmpty ? null : said;
      CopyProgress last;
      if (writeError != null) {
        _remove(file);
        last = CopyProgress(
          bytesDone: done,
          bytesTotal: total,
          failure: CopyFailure.writeFailed,
          detail: writeError is FileSystemException
              ? writeError.osError?.message ?? writeError.message
              : '$writeError',
        );
      } else if (done == 0) {
        // Nothing came: the prompt was cancelled, or the system refused.
        _remove(file);
        last = CopyProgress(
          bytesDone: 0,
          bytesTotal: total,
          failure: CopyFailure.notAllowed,
          detail: detail,
        );
      } else if (code != 0 || (total > 0 && done < total)) {
        // A failing drive: what was read is worth keeping.
        last = CopyProgress(
          bytesDone: done,
          bytesTotal: total,
          failure: CopyFailure.incomplete,
          detail: detail,
        );
      } else {
        last = CopyProgress(bytesDone: done, bytesTotal: done, done: true);
      }
      finished = true;
      out.add(last);
      await out.close();
    }

    out = StreamController<CopyProgress>(
      onListen: () => run().catchError((Object error) {
        timer?.cancel();
        if (created) _remove(file);
        if (cancelled || finished || out.isClosed) return;
        finished = true;
        out.add(
          CopyProgress(
            bytesDone: done,
            bytesTotal: total,
            failure: CopyFailure.notAllowed,
            detail: '$error',
          ),
        );
        unawaited(out.close());
      }),
      onCancel: () async {
        // Also called when the stream has ended by itself.
        if (finished) return;
        cancelled = true;
        timer?.cancel();
        // The reader runs with more rights than this app, so the signal
        // may not reach it; the closed pipe ends it instead. Do not wait
        // for that longer than a moment.
        process?.kill();
        await process?.exitCode.timeout(
          const Duration(seconds: 2),
          onTimeout: () => -1,
        );
        if (created) _remove(file);
      },
    );
    return out.stream;
  }

  static void _remove(File file) {
    try {
      if (file.existsSync()) file.deleteSync();
    } on FileSystemException {
      // It stays; the user sees it in the folder they chose.
    }
  }
}

final driveServiceProvider = Provider<DriveService>((ref) {
  if (Platform.isMacOS) return const MacDriveService();
  if (Platform.isWindows && windowsDrivesOn) {
    final bridge = NativeBridge.tryOpen();
    if (bridge != null) return WindowsDriveService(bridge.call);
  }
  return const NoDriveService();
});
