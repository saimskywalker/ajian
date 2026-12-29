import 'dart:async';
import 'dart:io';

import 'package:ajian/app.dart';
import 'package:ajian/engine/eraser.dart';
import 'package:ajian/engine/native_bridge.dart';
import 'package:ajian/features/lebur_saketi/erase_controller.dart';
import 'package:ajian/features/lebur_saketi/erase_picker.dart';
import 'package:ajian/platform/drives.dart';
import 'package:ajian/state/providers.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'support.dart';

const phrase = 'LEBUR 2 0A1B2C';

/// An eraser that touches nothing and does what the test tells it. The
/// phrase check is the engine's: a wrong one is refused here too.
class FakeEraser implements Eraser {
  FakeEraser({ErasePlan? plan, this.result = const EraseResult(mayRemain: 2)})
    : plan_ = plan ?? aPlan;

  static const aPlan = ErasePlan(
    items: 2,
    files: 2,
    folders: 0,
    links: 0,
    bytes: 3000000,
    skipped: 1,
    warnings: [(remains: 'drive_may_keep_old_blocks', files: 2)],
    phrase: phrase,
  );

  final ErasePlan plan_;
  EraseResult result;

  /// The state of every job. The test moves the last one on.
  final Map<int, EraseStatus> jobs = {};
  int get last => planned.length;

  /// Holds back the answer to [plan] when set.
  Completer<void>? answer;

  /// What the calls fail with.
  Object? planError;
  Object? pollError;
  Object? pageError;
  final List<List<String>> planned = [];

  /// Every text that was handed over as a confirmation.
  final List<String> confirmations = [];
  int stops = 0;
  final List<int> closed = [];

  /// What [erase] fails with, and whether the engine began all the same.
  Object? startError;
  bool began = false;

  Map<ErasePart, List<EraseEntry>> pages = {
    ErasePart.planned: const [
      EraseEntry(path: '/t/a.txt', kind: EraseKind.file, size: 1000000),
      EraseEntry(path: '/t/b.txt', kind: EraseKind.file, size: 2000000),
    ],
    ErasePart.skipped: const [
      EraseEntry(path: '/t/twin', why: EraseReason('hard_linked', names: 3)),
    ],
    ErasePart.result: const [
      EraseEntry(
        path: '/t/a.txt',
        kind: EraseKind.file,
        size: 1000000,
        outcome: 'may_remain',
        remains: ['copy_on_write'],
      ),
      EraseEntry(
        path: '/t/b.txt',
        kind: EraseKind.file,
        size: 2000000,
        outcome: 'may_remain',
        remains: ['snapshots'],
      ),
    ],
  };

  void _set(
    ErasePhase phase, {
    bool refused = false,
    int items = 0,
    int bytes = 0,
    EraseResult? result,
    EraseFailure? failure,
  }) => jobs[last] = EraseStatus(
    phase: phase,
    plan: plan_,
    refused: refused,
    itemsDone: items,
    bytesDone: bytes,
    stopping: stops > 0,
    result: result,
    failure: failure,
  );

  void finishPlan() => _set(ErasePhase.planned);
  void progress(int items, int bytes) =>
      _set(ErasePhase.erasing, items: items, bytes: bytes);
  void finish() => _set(ErasePhase.done, items: 2, result: result);
  void fail(EraseFailure failure) => _set(ErasePhase.failed, failure: failure);

  @override
  List<String> shown(List<String> paths) => [
    for (final path in paths) path.replaceAll('\u200b', '<zero width>'),
  ];

  @override
  Future<int> plan(List<String> paths) async {
    if (planError case final error?) throw error;
    planned.add(paths);
    final job = last;
    jobs[job] = const EraseStatus(phase: ErasePhase.planning);
    await answer?.future;
    return job;
  }

  @override
  EraseStatus poll(int job) {
    if (pollError case final error?) throw error;
    return jobs[job]!;
  }

  @override
  Future<List<EraseEntry>> page(
    int job,
    ErasePart part, {
    required int offset,
    required int limit,
  }) async {
    if (pageError case final error?) throw error;
    return (pages[part] ?? const []).skip(offset).take(limit).toList();
  }

  @override
  Future<void> erase(int job, String confirmation) async {
    confirmations.add(confirmation);
    if (startError case final error?) {
      if (began) progress(0, 0);
      throw error;
    }
    if (confirmation == plan_.phrase) {
      _set(ErasePhase.erasing);
    } else {
      _set(ErasePhase.planned, refused: true);
    }
  }

  @override
  void stop(int job) {
    stops++;
    final now = jobs[job]!;
    if (now.phase == ErasePhase.erasing) progress(now.itemsDone, now.bytesDone);
  }

  @override
  Future<void> close(int job) async => closed.add(job);
}

class FakeErasePicker implements ErasePicker {
  const FakeErasePicker([this.files = const ['/t/a.txt', '/t/b.txt']]);

  final List<String> files;

  @override
  Future<List<String>> pickFiles() async => files;

  @override
  Future<List<String>> pickFolders() async => ['/t/folder'];
}

ProviderContainer containerOf(WidgetTester tester) =>
    ProviderScope.containerOf(tester.element(find.byType(AjianApp)));

/// Starts the app on [eraser] and opens Lebur Saketi.
Future<void> pumpErase(
  WidgetTester tester,
  Eraser? eraser, {
  Locale locale = const Locale('id'),
  Size size = const Size(1440, 900),
  double textScale = 1,
  ErasePicker picker = const FakeErasePicker(),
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
        driveServiceProvider.overrideWithValue(FakeDrives()),
        eraserProvider.overrideWithValue(eraser),
        erasePickerProvider.overrideWithValue(picker),
      ],
      child: const AjianApp(),
    ),
  );
  containerOf(tester).read(localeProvider.notifier).set(locale);
  await settle(tester);
  await tester.tap(find.text('Lebur Saketi'));
  await settle(tester);
}

/// Taps the button named [label], wherever it is on the page.
Future<void> press(WidgetTester tester, String label) async {
  final button = find.text(label);
  await tester.ensureVisible(button);
  await settle(tester);
  await tester.tap(button);
  await settle(tester);
}

/// Lets the next look at the engine happen.
Future<void> nextPoll(WidgetTester tester) async {
  await tester.pump(EraseController.pollEvery);
  await settle(tester);
}

/// The built library, or `null` where there is none.
String? get library => Platform.environment[NativeBridge.pathVariable];
