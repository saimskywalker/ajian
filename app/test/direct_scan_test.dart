// Scanning a drive directly from its row on Beranda: the system's
// administrator prompt, then the scan. The engine is a stand-in that plays
// the prompt; nothing reads a disk.
import 'dart:async';

import 'package:ajian/app.dart';
import 'package:ajian/engine/engine.dart';
import 'package:ajian/engine/native_bridge.dart';
import 'package:ajian/features/home/direct_controller.dart';
import 'package:ajian/features/scan/session_controller.dart';
import 'package:ajian/platform/drives.dart';
import 'package:flutter/material.dart' hide Badge;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'support.dart';

const _scan = 'Pindai kartu ini';
const _copy = 'Salin dulu ke file image';
const _waiting = 'Menunggu izin…';

/// A stand-in engine whose drive scans wait for a prompt that the test
/// answers with [answer].
class PromptEngine extends StandInEngine {
  PromptEngine({this.access, this.reason});

  /// How the prompt ends; `null` when permission is given.
  AccessFailure? access;
  final String? reason;
  final List<Source> drives = [];
  final Set<String> _held = {};
  var _answer = Completer<void>();

  /// Answers the prompt that is up.
  void answer() => _answer.complete();

  @override
  Future<Source> addDrive(Source drive) {
    drives.add(drive);
    return super.addDrive(drive);
  }

  @override
  Future<SessionInfo> startScan(ScanRequest request) async {
    final info = await super.startScan(request);
    if (request.sourceId.startsWith('drive:')) {
      // The scan does not run while the prompt is up.
      await pauseScan(info.id);
      _held.add(info.id);
      if (_answer.isCompleted) _answer = Completer<void>();
    }
    return info;
  }

  final List<String> cancelled = [];

  /// Whether another scan or restore reads the drives.
  bool inUse = false;

  @override
  Future<void> releaseDrive(String sessionId) async {
    if (inUse) throw const EngineFailure(driveInUseFailure);
    await super.releaseDrive(sessionId);
  }

  /// Giving up closes the prompt, as the real engine does.
  @override
  Future<void> cancelScan(String sessionId) async {
    cancelled.add(sessionId);
    if (_held.contains(sessionId) && !_answer.isCompleted) {
      access = AccessFailure.cancelled;
      answer();
      return;
    }
    await super.cancelScan(sessionId);
  }

  @override
  Stream<ScanProgress> watchScan(String sessionId) {
    if (!_held.contains(sessionId)) return super.watchScan(sessionId);
    late StreamController<ScanProgress> out;
    StreamSubscription<ScanProgress>? inner;
    out = StreamController<ScanProgress>(
      onListen: () async {
        final info = await session(sessionId);
        ScanProgress step(ScanStage stage, ScanStatus status) => ScanProgress(
          sessionId: sessionId,
          stage: stage,
          status: status,
          bytesDone: 0,
          bytesTotal: info.source.sizeBytes,
          found: const {},
          checked: 0,
          access: stage == ScanStage.done ? access : null,
          error: stage == ScanStage.done ? reason : null,
        );
        out.add(step(ScanStage.permission, ScanStatus.running));
        await _answer.future;
        if (out.isClosed) return;
        _held.remove(sessionId);
        if (cancelled.contains(sessionId)) {
          // Permission was given, and the scan ran for a moment.
          out.add(step(ScanStage.filesystem, ScanStatus.running));
          return;
        }
        if (access != null) {
          await stopScan(sessionId);
          out.add(step(ScanStage.done, ScanStatus.stopped));
          await out.close();
          return;
        }
        await resumeScan(sessionId);
        inner = super.watchScan(sessionId).listen(out.add);
      },
      onCancel: () => inner?.cancel(),
    );
    return out.stream;
  }
}

/// A drive that was pulled out while it was scanned.
class UnpluggedEngine extends StandInEngine {
  @override
  Future<SessionInfo> startScan(ScanRequest request) async {
    final info = await super.startScan(request);
    await stopScan(info.id);
    return info;
  }

  @override
  Stream<ScanProgress> watchScan(String sessionId) => Stream.value(
    ScanProgress(
      sessionId: sessionId,
      stage: ScanStage.done,
      status: ScanStatus.stopped,
      bytesDone: 10,
      bytesTotal: 100,
      found: const {},
      checked: 0,
      error: driveDisconnectedFailure,
      unreadableBytes: 2 * 1000 * 1000,
    ),
  );
}

bool _enabled(WidgetTester tester, String label) {
  final button = find.ancestor(
    of: find.text(label),
    matching: find.byWidgetPredicate((w) => w is ButtonStyleButton),
  );
  return tester.widget<ButtonStyleButton>(button.first).enabled;
}

void main() {
  setUpAll(loadAppFonts);

  testWidgets('a card is scanned directly once the system allows it', (
    tester,
  ) async {
    final engine = PromptEngine();
    await pumpRealApp(
      tester,
      engine: engine,
      drives: FakeDrives(drives: [fakeCard]),
    );
    expect(find.text(_scan), findsOneWidget);
    expect(find.text(_copy), findsOneWidget);
    expect(find.textContaining('meminta kata sandi administrator'), findsOne);

    await tester.tap(find.text(_scan));
    await settle(tester);
    // The system's prompt is up: the row says so and offers nothing else.
    expect(find.text(_waiting), findsOneWidget);
    expect(
      find.textContaining('kata sandi administrator di jendela'),
      findsOne,
    );
    expect(find.text(_scan), findsNothing);
    expect(find.text(_copy), findsNothing);
    expect(find.text('Jeda'), findsNothing);
    final drive = engine.drives.single;
    expect(drive.devicePath, '/dev/rdisk4');
    expect(drive.kind, SourceKind.sdCard);
    expect(drive.mountPoints, ['/Volumes/KARTU']);

    engine.answer();
    await settle(tester);
    // Permission given: the scan screen takes over.
    expect(find.text(_waiting), findsNothing);
    expect(find.text('Jeda'), findsOneWidget);

    // Back on Beranda, the row shows the scan that runs.
    await tester.tap(find.text('Pindai baru').first);
    await settle(tester);
    expect(find.text('Sedang dipindai'), findsOneWidget);
    expect(find.text('Lihat pemindaian'), findsOneWidget);
    await tester.tap(find.text('Lihat pemindaian'));
    await settle(tester);
    expect(find.text('Jeda'), findsOneWidget);
    await tester.pump(const Duration(seconds: 1));
  });

  testWidgets('on Windows the row says what to do in its window', (
    tester,
  ) async {
    final engine = PromptEngine(access: AccessFailure.refused);
    const card = ExternalDrive(
      id: 'PhysicalDrive2',
      node: r'\\.\PhysicalDrive2',
      name: 'STORAGE DEVICE',
      sizeBytes: 32 * 1000 * 1000 * 1000,
      kind: DriveKind.sdCard,
      registryId: 7,
    );
    await pumpRealApp(
      tester,
      engine: engine,
      drives: FakeDrives(drives: [card], prompt: AdminPrompt.windows),
    );
    await tester.tap(find.text(_scan));
    await settle(tester);
    expect(find.text(_waiting), findsOneWidget);
    expect(find.textContaining('Pilih “Ya” di jendela Windows'), findsOne);
    expect(engine.drives.single.devicePath, r'\\.\PhysicalDrive2');
    expect(engine.drives.single.registryId, 7);
    engine.answer();
    await settle(tester);
    expect(find.textContaining('Windows tidak memberi izin'), findsOne);
    expect(find.textContaining('macOS'), findsNothing);
  });

  testWidgets('a cancelled prompt reads nothing and can be tried again', (
    tester,
  ) async {
    final engine = PromptEngine(access: AccessFailure.cancelled);
    await pumpRealApp(
      tester,
      engine: engine,
      drives: FakeDrives(drives: [fakeCard]),
    );
    await tester.tap(find.text(_scan));
    await settle(tester);
    engine.answer();
    await settle(tester);

    expect(
      find.text('Izin dibatalkan, jadi tidak ada yang dibaca.'),
      findsOneWidget,
    );
    expect(find.text('Jeda'), findsNothing);
    expect(find.text(_copy), findsOneWidget);
    // No scan became the session on screen.
    final container = ProviderScope.containerOf(
      tester.element(find.byType(AjianApp)),
    );
    expect(container.read(sessionProvider), isNull);

    await tester.tap(find.text('Coba lagi'));
    await settle(tester);
    expect(find.text(_waiting), findsOneWidget);
    expect(engine.drives, hasLength(2));
    engine.answer();
    await settle(tester);
  });

  testWidgets('a refused prompt says an administrator is needed', (
    tester,
  ) async {
    final engine = PromptEngine(access: AccessFailure.refused);
    await pumpRealApp(
      tester,
      engine: engine,
      drives: FakeDrives(drives: [fakeCard]),
    );
    await tester.tap(find.text(_scan));
    await settle(tester);
    engine.answer();
    await settle(tester);

    expect(find.textContaining('macOS tidak memberi izin'), findsOneWidget);
    expect(find.text('Coba lagi'), findsOneWidget);
    expect(find.text('Jeda'), findsNothing);
  });

  testWidgets('each reason a drive does not open has its own words', (
    tester,
  ) async {
    for (final (access, text) in [
      (
        AccessFailure.failed,
        'Drive ini tidak bisa dibuka. Cabut, colokkan lagi, lalu tekan '
            '“Coba lagi”.',
      ),
      (AccessFailure.replaced, 'Di tempat ini sekarang ada drive lain'),
      (AccessFailure.noCard, 'Tidak ada kartu di pembaca kartu'),
      (AccessFailure.stillAsking, 'izin Windows yang tadi masih terbuka'),
      (AccessFailure.sessionPlace, 'menyimpan hasil pindai di folder akun'),
    ]) {
      final engine = PromptEngine(access: access, reason: 'Resource busy');
      final drives = FakeDrives(drives: [fakeCard]);
      await tester.pumpWidget(const SizedBox());
      await pumpRealApp(tester, engine: engine, drives: drives);
      final listed = drives.listed;
      await tester.tap(find.text(_scan));
      await settle(tester);
      engine.answer();
      await settle(tester);

      expect(find.textContaining(text), findsOneWidget);
      // The system's own words are for the log.
      expect(find.textContaining('Resource busy'), findsNothing);
      expect(_enabled(tester, 'Coba lagi'), isTrue);
      expect(_enabled(tester, _copy), isTrue);
      // Only these two say that the list on screen is out of date.
      expect(
        drives.listed > listed,
        access == AccessFailure.replaced || access == AccessFailure.noCard,
      );
    }
  });

  testWidgets('another try looks which drive is there now', (tester) async {
    ExternalDrive card(String id, int number, {int size = 32}) => ExternalDrive(
      id: id,
      name: 'STORAGE DEVICE',
      sizeBytes: size * 1000 * 1000 * 1000,
      kind: DriveKind.sdCard,
      registryId: number,
    );
    final engine = PromptEngine(access: AccessFailure.failed);
    final drives = FakeDrives(drives: [card('disk4', 1)]);
    await pumpRealApp(tester, engine: engine, drives: drives);

    Future<void> press(String label) async {
      await tester.tap(find.text(label));
      await settle(tester);
    }

    Future<void> fail(AccessFailure access) async {
      engine.access = access;
      engine.answer();
      await settle(tester);
    }

    await press(_scan);
    await fail(AccessFailure.failed);
    // Unplugged and plugged in: the same name, but a new number.
    drives.drives = [card('disk4', 2)];
    await press('Coba lagi');
    expect(engine.drives.last.registryId, 2);
    await fail(AccessFailure.failed);
    // This time it got another name as well.
    drives.drives = [card('disk7', 3)];
    await press('Coba lagi');
    expect(engine.drives.last.devicePath, '/dev/rdisk7');
    expect(engine.drives.last.registryId, 3);
    await fail(AccessFailure.failed);

    // Another drive is there: it is shown, and only then scanned.
    final asked = engine.drives.length;
    drives.drives = [card('disk7', 4, size: 64)];
    await press('Coba lagi');
    expect(engine.drives, hasLength(asked));
    expect(
      find.textContaining('Di tempat ini sekarang ada drive lain'),
      findsOneWidget,
    );
    await press('Coba lagi');
    expect(engine.drives.last.registryId, 4);
    // The reader was empty; whatever card is put in is meant.
    await fail(AccessFailure.noCard);
    drives.drives = [card('disk7', 5, size: 128)];
    await press('Coba lagi');
    expect(engine.drives.last.registryId, 5);
    await fail(AccessFailure.failed);

    // Another stick of the same model was there all the time. With the
    // first one gone, it is not taken for it.
    final twin = card('disk8', 6, size: 128);
    drives.drives = [card('disk7', 5, size: 128), twin];
    await press('Coba lagi');
    await fail(AccessFailure.failed);
    final before = engine.drives.length;
    drives.drives = [twin];
    await press('Coba lagi');
    expect(engine.drives, hasLength(before));
    // It can still be chosen itself.
    await press(_scan);
    await fail(AccessFailure.failed);
    drives.drives = [];

    // Nothing is plugged in: there is nothing to try.
    final last = engine.drives.length;
    await press('Coba lagi');
    expect(engine.drives, hasLength(last));
    expect(find.text('Coba lagi'), findsNothing);
  });

  testWidgets('an empty reader keeps its row until the list is asked for', (
    tester,
  ) async {
    const reader = ExternalDrive(
      id: 'PhysicalDrive2',
      node: r'\\.\PhysicalDrive2',
      name: 'STORAGE DEVICE',
      sizeBytes: 32 * 1000 * 1000 * 1000,
      kind: DriveKind.sdCard,
      registryId: 7,
    );
    final engine = PromptEngine(access: AccessFailure.noCard);
    final drives = FakeDrives(drives: [reader], prompt: AdminPrompt.windows);
    await pumpRealApp(tester, engine: engine, drives: drives);
    await tester.tap(find.text(_scan));
    await settle(tester);
    // Windows lists no reader without a card.
    drives.drives = [];
    engine.answer();
    await settle(tester);
    final noCard = find.textContaining('Tidak ada kartu di pembaca kartu');
    expect(noCard, findsOneWidget);

    // The window comes back to the front, and another try: still empty.
    tester.binding
      ..handleAppLifecycleStateChanged(AppLifecycleState.inactive)
      ..handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await settle(tester);
    expect(noCard, findsOneWidget);
    await tester.tap(find.text('Coba lagi'));
    await settle(tester);
    expect(noCard, findsOneWidget);
    expect(engine.drives, hasLength(1));

    await tester.tap(find.byIcon(Icons.refresh));
    await settle(tester);
    expect(noCard, findsNothing);
    expect(find.textContaining('buka file image dari drive itu'), findsOne);
  });

  testWidgets('a late answer takes nothing off the screen', (tester) async {
    final engine = PromptEngine();
    await pumpRealApp(
      tester,
      engine: engine,
      drives: FakeDrives(drives: [fakeCard]),
    );
    final container = ProviderScope.containerOf(
      tester.element(find.byType(AjianApp)),
    );
    // A session of an image, looked at while the prompt is up.
    final image = await engine.openImage('/x/lama.img');
    final old = await engine.startScan(ScanRequest(sourceId: image.id));
    await engine.stopScan(old.id);
    final sessions = container.read(sessionProvider.notifier);

    await tester.tap(find.text(_scan));
    await settle(tester);
    unawaited(sessions.open(old.id));
    await settle(tester);
    expect(container.read(sessionProvider)?.id, old.id);
    engine.answer();
    await settle(tester);
    expect(container.read(sessionProvider)?.id, old.id);
    expect(find.text('Jeda'), findsNothing);

    // The same session was open before, and the user went back to it.
    await tester.tap(find.text(_scan));
    await settle(tester);
    await tester.tap(find.text('Sesi tersimpan'));
    await settle(tester);
    engine.answer();
    await settle(tester);
    expect(container.read(sessionProvider)?.id, old.id);
    expect(container.read(directProvider), isNull);
    // The scan runs, and is found among the sessions.
    expect(await container.read(sessionsProvider.future), hasLength(3));
    await tester.pump(const Duration(seconds: 2));
  });

  testWidgets('cancelling wins over a permission given at that moment', (
    tester,
  ) async {
    final engine = PromptEngine();
    await pumpRealApp(
      tester,
      engine: engine,
      drives: FakeDrives(drives: [fakeCard]),
    );
    final container = ProviderScope.containerOf(
      tester.element(find.byType(AjianApp)),
    );
    await tester.tap(find.text(_scan));
    await settle(tester);
    engine.answer();
    final cancelled = container.read(directProvider.notifier).cancel();
    await settle(tester);
    await cancelled;

    expect(find.textContaining('Izin dibatalkan'), findsOneWidget);
    expect(find.text('Jeda'), findsNothing);
    expect(container.read(sessionProvider), isNull);
    expect(engine.cancelled, hasLength(1));
    expect(await engine.sessions(), isEmpty);
    await tester.pump(const Duration(seconds: 1));
  });

  testWidgets('a drive can be released from its results', (tester) async {
    final engine = PromptEngine();
    await pumpRealApp(
      tester,
      engine: engine,
      drives: FakeDrives(drives: [fakeCard]),
    );
    await tester.tap(find.text(_scan));
    await settle(tester);
    engine.answer();
    await settle(tester);
    // Not while it is being read.
    expect(find.text('Lepaskan drive'), findsNothing);
    for (var i = 0; i < 20; i++) {
      await tester.pump(const Duration(milliseconds: 50));
    }
    await tester.tap(find.text('Lihat hasil'));
    await settle(tester);
    // Another session's scan reads the same drive.
    engine.inUse = true;
    await tester.tap(find.text('Lepaskan drive'));
    await settle(tester);
    expect(
      find.textContaining('Masih ada pemindaian atau pemulihan'),
      findsOneWidget,
    );
    expect(find.text('Lepaskan drive'), findsOneWidget);
    engine.inUse = false;
    await tester.tap(find.text('Lepaskan drive'));
    await settle(tester);
    expect(find.text('Lepaskan drive'), findsNothing);
    expect(find.textContaining('pastikan drive tercolok'), findsOneWidget);
  });

  testWidgets('waiting for the prompt can be given up', (tester) async {
    final engine = PromptEngine();
    await pumpRealApp(
      tester,
      engine: engine,
      drives: FakeDrives(drives: [fakeCard]),
    );
    await tester.tap(find.text(_scan));
    await settle(tester);
    expect(find.text(_waiting), findsOneWidget);
    await tester.tap(find.text('Batal'));
    await settle(tester);
    expect(find.text(_waiting), findsNothing);
    expect(find.textContaining('Izin dibatalkan'), findsOneWidget);
    expect(find.text('Coba lagi'), findsOneWidget);
    expect(find.text('Jeda'), findsNothing);
  });

  testWidgets('a prompt nobody answered says so', (tester) async {
    final engine = PromptEngine(access: AccessFailure.timedOut);
    await pumpRealApp(
      tester,
      engine: engine,
      drives: FakeDrives(drives: [fakeCard]),
    );
    await tester.tap(find.text(_scan));
    await settle(tester);
    engine.answer();
    await settle(tester);
    expect(find.textContaining('tidak dijawab'), findsOneWidget);
    expect(find.text('Coba lagi'), findsOneWidget);
  });

  testWidgets('an unplugged drive and unreadable areas are explained', (
    tester,
  ) async {
    await pumpRealApp(
      tester,
      engine: UnpluggedEngine(),
      drives: FakeDrives(drives: [fakeCard]),
    );
    await tester.tap(find.text(_scan));
    await settle(tester, 8);
    expect(
      find.textContaining('Drive dicabut, kartunya diganti'),
      findsOneWidget,
    );
    expect(find.textContaining('tidak bisa dibaca'), findsOneWidget);
    expect(find.textContaining('bukan salinan file-nya'), findsOneWidget);
    // What was found stays within reach, and the notice with it.
    expect(_enabled(tester, 'Lihat hasil'), isTrue);
    await tester.tap(find.text('Lihat hasil'));
    await settle(tester);
    expect(find.textContaining('2 MB tidak bisa dibaca'), findsOneWidget);
  });

  testWidgets('one prompt at a time', (tester) async {
    final engine = PromptEngine();
    const stick = ExternalDrive(
      id: 'disk5',
      name: 'USB DISK',
      sizeBytes: 16 * 1000 * 1000 * 1000,
      kind: DriveKind.usbStick,
    );
    await pumpRealApp(
      tester,
      engine: engine,
      drives: FakeDrives(drives: [fakeCard, stick]),
    );
    expect(find.text('Pindai drive ini'), findsOneWidget);
    await tester.tap(find.text(_scan));
    await settle(tester);
    expect(_enabled(tester, 'Pindai drive ini'), isFalse);
    engine.answer();
    await settle(tester);
    await tester.pump(const Duration(seconds: 1));
  });

  test('a drive becomes a source read by its raw node', () {
    final source = driveSource(fakeCard);
    expect(source.devicePath, '/dev/rdisk4');
    expect(source.model, 'STORAGE DEVICE');
    expect(source.medium, Medium.flash);
    expect(source.filesystem, 'ExFAT');
    const disk = ExternalDrive(
      id: 'disk6',
      name: 'Disk',
      sizeBytes: 1,
      kind: DriveKind.external,
      solidState: false,
    );
    expect(driveSource(disk).medium, Medium.hdd);
    expect(driveSource(disk).kind, SourceKind.externalDrive);
  });
}
