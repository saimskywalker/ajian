// Drives on Windows: the engine's list, and the row on Beranda with the
// words for the question Windows asks. Nothing here runs on Windows; the
// engine and the drives are stand-ins.
import 'package:ajian/engine/native_bridge.dart';
import 'package:ajian/platform/drives.dart';
import 'package:ajian/platform/windows_drives.dart';
import 'package:flutter_test/flutter_test.dart';

import 'support.dart';

/// An answer of the engine to `drives`.
Map<String, Object?> answer({
  String device = r'\\.\PhysicalDrive2',
  Object? name = 'Generic- SD/MMC',
  Object? size = 31914983424,
  Object? registryId = 7,
}) => {
  'device': device,
  'name': name,
  'size': size,
  'kind': 'sd_card',
  'solid_state': null,
  'filesystem': 'exFAT',
  'volume': 'KARTU',
  'mounts': [r'E:\', r'C:\kartu\'],
  'registry_id': registryId,
};

const windowsCard = ExternalDrive(
  id: 'PhysicalDrive2',
  node: r'\\.\PhysicalDrive2',
  name: 'Generic- SD/MMC',
  sizeBytes: 32 * 1000 * 1000 * 1000,
  kind: DriveKind.sdCard,
  mountPoints: [r'E:\'],
  registryId: 7,
);

void main() {
  setUpAll(loadAppFonts);

  test('the switch is off until a person has tried it on Windows', () {
    expect(windowsDrivesOn, isFalse);
  });

  test('a card is read from the answer of the engine', () {
    final card = parseWindowsDrives([answer()]).single;
    expect(card.id, 'PhysicalDrive2');
    expect(card.rawNode, r'\\.\PhysicalDrive2');
    expect(card.name, 'Generic- SD/MMC');
    expect(card.sizeBytes, 31914983424);
    expect(card.kind, DriveKind.sdCard);
    expect(card.solidState, isNull);
    expect(card.filesystem, 'exFAT');
    expect(card.volumeName, 'KARTU');
    expect(card.mountPoints, [r'E:\', r'C:\kartu\']);
    expect(card.registryId, 7);
    // A drive without a name is still one to choose.
    expect(parseWindowsDrives([answer(name: ' ')]).single.name, 'Drive 2');
  });

  test('what is no whole drive, or cannot be told apart, is left out', () {
    expect(parseWindowsDrives(null), isEmpty);
    expect(parseWindowsDrives('x'), isEmpty);
    expect(
      parseWindowsDrives([
        1,
        answer(device: r'\\.\C:'),
        answer(device: r'\\.\PhysicalDrive2\x'),
        answer(device: r'\\.\PhysicalDrive12345'),
        answer(device: '/dev/rdisk4'),
        answer(size: 0),
        answer(size: '1'),
        answer(registryId: null),
      ]),
      isEmpty,
    );
  });

  test('the list asks the engine, and an error is an empty list', () async {
    final asked = <Map<String, Object?>>[];
    final service = WindowsDriveService((request) async {
      asked.add(request);
      return [answer()];
    });
    expect(await service.list(), hasLength(1));
    expect(asked.single, {'method': 'drives'});
    final broken = WindowsDriveService(
      (_) async => throw const EngineFailure('no'),
    );
    expect(await broken.list(), isEmpty);
  });

  testWidgets('the question of Windows is explained before it comes', (
    tester,
  ) async {
    final engine = StandInEngine();
    await pumpRealApp(
      tester,
      engine: engine,
      drives: FakeDrives(drives: [windowsCard], prompt: AdminPrompt.windows),
    );
    // Nothing was pressed yet.
    expect(find.textContaining('Windows bertanya apakah'), findsOneWidget);
    expect(find.textContaining('ajian-broker.exe'), findsOneWidget);
    expect(find.textContaining('macOS'), findsNothing);
    expect(find.text('Uji coba'), findsOneWidget);
    expect(find.text('Pindai kartu ini'), findsOneWidget);
    expect(find.text('Salin dulu ke file image'), findsNothing);
  });

  testWidgets('on macOS nothing is marked as a trial', (tester) async {
    await pumpRealApp(tester, drives: FakeDrives(drives: [fakeCard]));
    expect(find.text('Uji coba'), findsNothing);
    expect(find.textContaining('Windows'), findsNothing);
  });
}
