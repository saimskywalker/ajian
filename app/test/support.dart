import 'dart:async';
import 'dart:io';

import 'package:ajian/app.dart';
import 'package:ajian/engine/engine.dart';
import 'package:ajian/engine/mock_engine.dart';
import 'package:ajian/features/rawa_rontek/repair_controller.dart';
import 'package:ajian/platform/drives.dart';
import 'package:ajian/platform/pickers.dart';
import 'package:ajian/state/providers.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

/// Answers the system dialogs with fixed paths.
class FakePickers implements Pickers {
  FakePickers({this.folder, this.imageFile});

  String? folder;
  String? imageFile;
  final List<String> revealed = [];

  @override
  Future<String?> pickFolder() async => folder;

  @override
  Future<String?> pickImageFile() async => imageFile;

  @override
  Future<String?> pickVideoFile() async => null;

  @override
  Future<void> reveal(String path) async => revealed.add(path);
}

/// Loads the bundled fonts, so text takes the room it takes in the app.
Future<void> loadAppFonts() async {
  const families = {
    'Plus Jakarta Sans': ['Regular', 'Medium', 'SemiBold', 'Bold'],
    'Newsreader': ['Medium', 'SemiBold'],
    'JetBrains Mono': ['Regular', 'Medium'],
  };
  for (final entry in families.entries) {
    final loader = FontLoader(entry.key);
    for (final weight in entry.value) {
      final file = File(
        'assets/fonts/${entry.key.replaceAll(' ', '')}-$weight.ttf',
      );
      loader.addFont(
        file.readAsBytes().then((bytes) => ByteData.sublistView(bytes)),
      );
    }
    await loader.load();
  }
}

/// A mock engine fast enough for tests: a scan takes twelve short steps.
MockEngine testEngine() => MockEngine(
  tick: const Duration(milliseconds: 50),
  scanTicks: 12,
  restoreTicks: 4,
);

/// Starts the app in a 1440 by 900 window on [engine].
Future<void> pumpApp(
  WidgetTester tester, {
  MockEngine? engine,
  Pickers? pickers,
}) async {
  tester.view.physicalSize = const Size(1440, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final used = engine ?? testEngine();
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        // The sample drives and sessions exist only in the demo.
        demoProvider.overrideWithValue(true),
        engineProvider.overrideWith((ref) {
          ref.onDispose(used.dispose);
          return used;
        }),
        pickersProvider.overrideWithValue(pickers ?? FakePickers()),
        nameTakenProvider.overrideWithValue((_) async => false),
      ],
      child: const AjianApp(),
    ),
  );
  await tester.pump();
  await tester.pump();
}

/// Lets futures and the next frames run without waiting for timers.
Future<void> settle(WidgetTester tester, [int frames = 4]) async {
  for (var i = 0; i < frames; i++) {
    await tester.pump(const Duration(milliseconds: 10));
  }
}

/// Opens the saved camera card session from the home screen.
Future<void> openCameraCard(WidgetTester tester) async {
  await tester.tap(find.text('Kartu SD Sony A7'));
  await settle(tester, 6);
}

/// An engine that looks real to the interface and reads no disk: it starts
/// with nothing, and its sessions do not count as made up.
class StandInEngine extends MockEngine {
  StandInEngine()
    : super(
        samples: false,
        tick: const Duration(milliseconds: 50),
        scanTicks: 12,
        restoreTicks: 4,
      );

  @override
  bool get isSimulated => false;

  @override
  bool isSimulatedSession(String sessionId) => false;
}

/// Drives that are not there, and a copy that reads nothing.
class FakeDrives implements DriveService {
  FakeDrives({
    this.drives = const [],
    this.supported = true,
    this.free,
    this.failure,
    this.prompt = AdminPrompt.macos,
  });

  List<ExternalDrive> drives;

  @override
  final AdminPrompt prompt;

  @override
  bool get copies => prompt == AdminPrompt.macos;

  @override
  bool get trial => prompt == AdminPrompt.windows;

  @override
  final bool supported;

  /// What [freeBytes] answers.
  int? free;

  /// How the copy ends; `null` for a whole copy.
  CopyFailure? failure;
  int listed = 0;
  final List<String> copied = [];
  final List<String> cancelled = [];

  @override
  Future<List<ExternalDrive>> list() async {
    listed++;
    return drives;
  }

  @override
  Future<int?> freeBytes(String folder) async => free;

  @override
  Stream<CopyProgress> copyToImage(ExternalDrive drive, String imagePath) {
    copied.add(imagePath);
    final total = drive.sizeBytes;
    var over = false;
    late StreamController<CopyProgress> out;
    out = StreamController<CopyProgress>(
      onListen: () async {
        out.add(CopyProgress(bytesDone: 0, bytesTotal: total));
        await Future<void>.delayed(const Duration(milliseconds: 100));
        if (out.isClosed) return;
        out.add(CopyProgress(bytesDone: total ~/ 2, bytesTotal: total));
        await Future<void>.delayed(const Duration(milliseconds: 100));
        if (out.isClosed) return;
        over = true;
        out.add(
          failure == null
              ? CopyProgress(bytesDone: total, bytesTotal: total, done: true)
              : CopyProgress(
                  bytesDone: failure == CopyFailure.incomplete ? total ~/ 2 : 0,
                  bytesTotal: total,
                  failure: failure,
                  detail: 'Operation canceled',
                ),
        );
        await out.close();
      },
      onCancel: () {
        if (!over) cancelled.add(imagePath);
        unawaited(out.close());
      },
    );
    return out.stream;
  }
}

/// A card as `diskutil` would describe it.
const fakeCard = ExternalDrive(
  id: 'disk4',
  name: 'STORAGE DEVICE',
  sizeBytes: 32 * 1000 * 1000 * 1000,
  kind: DriveKind.sdCard,
  filesystem: 'ExFAT',
  volumeName: 'KARTU',
  mountPoints: ['/Volumes/KARTU'],
);

/// Starts the app as people get it: no demo, nothing made up. The
/// engine and the drives are stand-ins that touch no disk.
Future<void> pumpRealApp(
  WidgetTester tester, {
  Engine? engine,
  DriveService? drives,
  Pickers? pickers,
  Size size = const Size(1440, 900),
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final used = engine ?? StandInEngine();
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        demoProvider.overrideWithValue(false),
        engineProvider.overrideWith((ref) {
          ref.onDispose(used.dispose);
          return used;
        }),
        driveServiceProvider.overrideWithValue(drives ?? FakeDrives()),
        repairerProvider.overrideWithValue(null),
        pickersProvider.overrideWithValue(pickers ?? FakePickers()),
      ],
      child: const AjianApp(),
    ),
  );
  await tester.pump();
  await tester.pump();
}
