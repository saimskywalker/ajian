import 'dart:ui';

import 'package:ajian/app.dart';
import 'package:ajian/engine/eraser.dart';
import 'package:ajian/engine/repairer.dart';
import 'package:ajian/features/lebur_saketi/erase_controller.dart';
import 'package:ajian/features/rawa_rontek/repair_controller.dart';
import 'package:ajian/platform/drives.dart';
import 'package:ajian/platform/pickers.dart';
import 'package:ajian/state/providers.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'support.dart';

/// A repairer that touches nothing and does what the test tells it.
class FakeRepairer implements Repairer {
  final List<({String broken, String? reference, String output})> started = [];

  /// The state of every job. The test moves the last one on.
  final Map<int, RepairStatus> jobs = {};
  int stops = 0;
  final List<int> closed = [];

  /// What the calls fail with.
  Object? startError;
  Object? pollError;

  RepairStage _stage = RepairStage.reading;
  int _done = 0;

  void _set(RepairStatus status) => jobs[started.length] = status;

  void progress(RepairStage stage, int done) {
    _stage = stage;
    _done = done;
    _set(
      RepairStatus(
        phase: RepairPhase.running,
        stage: stage,
        done: done,
        total: 200,
        stopping: stops > 0,
      ),
    );
  }

  void finish([RepairReport report = aReport]) =>
      _set(RepairStatus(phase: RepairPhase.done, report: report));

  void fail(String code) =>
      _set(RepairStatus(phase: RepairPhase.failed, failure: code));

  @override
  bool get isSimulated => false;

  @override
  String shown(String path) => path.replaceAll('\u200b', '<zero width>');

  @override
  int start({
    required String broken,
    String? reference,
    required String output,
  }) {
    if (startError case final error?) throw error;
    started.add((broken: broken, reference: reference, output: output));
    stops = 0;
    progress(RepairStage.reading, 0);
    return started.length;
  }

  @override
  RepairStatus poll(int job) {
    if (pollError case final error?) throw error;
    return jobs[job]!;
  }

  @override
  void stop(int job) {
    stops++;
    progress(_stage, _done);
  }

  @override
  void close(int job) => closed.add(job);
}

const aReport = RepairReport(
  rebuilt: true,
  video: (length: Duration(minutes: 3, seconds: 5), width: 1920, height: 1080),
  sound: RepairSound.found,
  soundLength: Duration(minutes: 3, seconds: 4),
  mediaBytes: 200000000,
  usedBytes: 199999999,
  damagedPlaces: 3,
  lastFrameCut: true,
  guesses: ['constant_frame_rate'],
  outputBytes: 201000000,
);

/// Answers the dialogs with [videos], one after the other, and [folder].
class RepairPickers extends FakePickers {
  RepairPickers({List<String?> videos = const [], super.folder = '/t/out'})
    : videos = [...videos];

  final List<String?> videos;
  Object? error;

  @override
  Future<String?> pickVideoFile() async {
    if (error case final error?) throw error;
    return videos.isEmpty ? null : videos.removeAt(0);
  }
}

ProviderContainer containerOf(WidgetTester tester) =>
    ProviderScope.containerOf(tester.element(find.byType(AjianApp)));

RepairFlow flowOf(WidgetTester tester) =>
    containerOf(tester).read(repairProvider);

/// Starts the app on [repairer] and opens Rawa Rontek.
Future<void> pumpRepair(
  WidgetTester tester,
  Repairer? repairer, {
  Locale locale = const Locale('id'),
  Size size = const Size(1440, 900),
  double textScale = 1,
  Pickers? pickers,
  DriveService? drives,
  Eraser? eraser,
  Future<bool> Function(String path)? taken,
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  tester.platformDispatcher.textScaleFactorTestValue = textScale;
  addTearDown(tester.view.reset);
  addTearDown(tester.platformDispatcher.clearAllTestValues);
  final engine = StandInEngine();
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        demoProvider.overrideWithValue(false),
        engineProvider.overrideWith((ref) {
          ref.onDispose(engine.dispose);
          return engine;
        }),
        driveServiceProvider.overrideWithValue(drives ?? FakeDrives()),
        repairerProvider.overrideWithValue(repairer),
        eraserProvider.overrideWithValue(eraser),
        nameTakenProvider.overrideWithValue(taken ?? (_) async => false),
        pickersProvider.overrideWithValue(
          pickers ?? RepairPickers(videos: ['/t/in/broken.mp4']),
        ),
      ],
      child: const AjianApp(),
    ),
  );
  containerOf(tester).read(localeProvider.notifier).set(locale);
  await settle(tester);
  await press(tester, 'Rawa Rontek');
}

/// Taps the button named [label], wherever it is on the page.
Future<void> press(WidgetTester tester, String label) async {
  final button = find.text(label).last;
  await tester.ensureVisible(button);
  await settle(tester);
  await tester.tap(button);
  await settle(tester);
}

/// Lets the next look at the engine happen.
Future<void> nextPoll(WidgetTester tester) async {
  await tester.pump(RepairController.pollEvery);
  await settle(tester);
}
