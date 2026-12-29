import 'package:flutter/foundation.dart';

import '../engine/native_bridge.dart';
import 'drives.dart';

/// THE SWITCH for reading drives directly on Windows.
///
/// Off, Windows shows no drives and scans image files only, as before. It
/// stays off until a person has scanned a real card on a real Windows
/// computer: no part of it has run on one yet. To try it:
/// `flutter run -d windows --dart-define=AJIAN_WINDOWS_DRIVES=true`. Once it
/// has been tried, set `defaultValue: true` here, and remove the word
/// "trial" from the list with [WindowsDriveService.trial].
const windowsDrivesOn = bool.fromEnvironment('AJIAN_WINDOWS_DRIVES');

/// Asks the engine one thing, as `NativeBridge.call` does.
typedef EngineCall = Future<Object?> Function(Map<String, Object?> request);

/// Windows: the engine lists the drives with calls that need no
/// administrator rights, and opens one through `ajian-broker.exe` after the
/// system's own question. No other program runs for the list.
class WindowsDriveService implements DriveService {
  const WindowsDriveService(this._call);

  final EngineCall _call;

  @override
  bool get supported => true;

  @override
  AdminPrompt get prompt => AdminPrompt.windows;

  /// Not made yet. The scan reads around bad places, which a copy does not.
  @override
  bool get copies => false;

  @override
  bool get trial => true;

  @override
  Future<List<ExternalDrive>> list() async {
    try {
      return parseWindowsDrives(await _call(const {'method': 'drives'}));
    } on EngineFailure catch (error) {
      debugPrint('Ajian: the drives could not be listed: $error');
      return const [];
    }
  }

  @override
  Future<int?> freeBytes(String folder) async => null;

  @override
  Stream<CopyProgress> copyToImage(ExternalDrive drive, String imagePath) =>
      throw UnsupportedError('A drive is not copied on Windows yet');
}

/// The drives in the engine's answer to `drives`. One that does not have the
/// name of a whole drive, or no number to know it by, is left out.
List<ExternalDrive> parseWindowsDrives(Object? answer) => [
  if (answer is List)
    for (final drive in answer.whereType<Map<String, Object?>>())
      if (drive
          case {
            'device': final String device,
            'size': final int size,
            'registry_id': final int registryId,
          }
          when size > 0)
        if (RegExp(r'^\\\\\.\\PhysicalDrive(\d{1,4})$').firstMatch(device)
            case final match?)
          ExternalDrive(
            id: 'PhysicalDrive${match[1]}',
            node: device,
            name: switch (drive['name']) {
              final String name when name.trim().isNotEmpty => name.trim(),
              _ => 'Drive ${match[1]}',
            },
            sizeBytes: size,
            kind: switch (drive['kind']) {
              'sd_card' => DriveKind.sdCard,
              'usb_stick' => DriveKind.usbStick,
              _ => DriveKind.external,
            },
            solidState: _as<bool>(drive['solid_state']),
            filesystem: _as<String>(drive['filesystem']),
            volumeName: _as<String>(drive['volume']),
            mountPoints: [
              if (drive['mounts'] case final List<Object?> mounts)
                ...mounts.whereType<String>(),
            ],
            registryId: registryId,
          ),
];

T? _as<T>(Object? value) => value is T ? value : null;
