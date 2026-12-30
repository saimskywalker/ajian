// Files that a failing drive gave only in part: the summary tells them from
// whole and from failed ones, in words, in both languages and in the smallest
// window.
import 'dart:io';

import 'package:ajian/engine/models.dart';
import 'package:ajian/engine/native_bridge.dart';
import 'package:ajian/engine/rust_engine.dart';
import 'package:ajian/features/restore/plan_panel.dart';
import 'package:ajian/features/restore/restore_controller.dart';
import 'package:ajian/features/restore/restore_screen.dart';
import 'package:ajian/features/results/results_controller.dart';
import 'package:ajian/features/scan/session_controller.dart';
import 'package:ajian/l10n/gen/app_localizations.dart';
import 'package:ajian/state/providers.dart';
import 'package:ajian/theme/theme.dart';
import 'package:flutter/material.dart' hide Badge;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'support.dart';

const _gapped = [
  GappedFile(
    path: '/Volumes/Baru/Ajian/DCIM/DSC001 (sebagian).JPG',
    missingBytes: 4096,
  ),
  GappedFile(
    path: r'D:\Ajian\Foto keluarga di pantai waktu liburan (sebagian).JPG',
    missingBytes: 1500000,
    startMissing: true,
  ),
];

class _Run extends RestoreRunController {
  _Run(this.run);

  final RestoreRun run;

  @override
  RestoreRun? build() => run;
}

RestoreRun _run({RestoreSummary? summary, bool retrying = false}) => RestoreRun(
  destination: '/Volumes/Baru',
  progress: RestoreProgress(
    filesDone: 7,
    filesTotal: 10,
    bytesDone: 7000,
    bytesTotal: 10000,
    currentName: 'DCIM/DSC001.JPG',
    retrying: retrying,
    summary: summary,
  ),
  summary: summary,
);

RestoreSummary _summary(List<GappedFile> gapped) => RestoreSummary(
  saved: 5,
  verified: 4,
  bytes: 5000000,
  folder: '/Volumes/Baru/Ajian',
  gapped: gapped,
  skipped: const {SkipReason.unreadable: 3},
);

Future<void> _show(
  WidgetTester tester,
  RestoreRun run,
  String language, {
  double scale = 1,
}) async {
  tester.view.physicalSize = const Size(1024, 700);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(
    ProviderScope(
      key: UniqueKey(),
      overrides: [
        engineProvider.overrideWithValue(StandInEngine()),
        restoreRunProvider.overrideWith(() => _Run(run)),
      ],
      child: MaterialApp(
        theme: buildAjianTheme(),
        locale: Locale(language),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        builder: (context, child) => MediaQuery(
          data: MediaQuery.of(context)
              .copyWith(textScaler: TextScaler.linear(scale)),
          child: child!,
        ),
        home: const Scaffold(body: RestoreScreen()),
      ),
    ),
  );
  await tester.pump();
}

const _source = Source(
  id: 'drive:1',
  kind: SourceKind.sdCard,
  medium: Medium.flash,
  model: 'Kartu',
  sizeBytes: 1000,
  chance: Chance.good,
);

class _Session extends SessionController {
  _Session(this.unreadable);

  final int unreadable;

  @override
  ActiveSession? build() {
    final progress = ScanProgress(
      sessionId: 's',
      stage: ScanStage.done,
      status: ScanStatus.finished,
      bytesDone: 1000,
      bytesTotal: 1000,
      found: const {},
      checked: 0,
      unreadableBytes: unreadable,
    );
    return ActiveSession(
      info: SessionInfo(
        id: 's',
        name: 'Kartu',
        source: _source,
        startedAt: DateTime(2026),
        status: ScanStatus.finished,
        itemCount: 1,
        intactCount: 1,
      ),
      progress: progress,
      request: const ScanRequest(sourceId: 'drive:1'),
    );
  }
}

class _Results extends ResultsController {
  @override
  ResultsState build() => const ResultsState(sessionId: 's');
}

class _Options extends RestoreOptionsController {
  @override
  RestoreOptions build() => const RestoreOptions(destination: '/Volumes/Baru');
}

/// Keeps what a restore was started with, and does not start it.
class _Starts extends RestoreRunController {
  final List<RestoreRequest> requests = [];

  @override
  RestoreRun? build() => null;

  @override
  bool start(RestoreRequest request, String destination, Source source) {
    requests.add(request);
    return false;
  }
}

/// An engine library that has just ended a restore.
class _Bridge implements NativeBridge {
  final List<Map<String, Object?>> requests = [];

  @override
  Future<Object?> call(Map<String, Object?> request) async {
    requests.add(request);
    return switch (request['method']) {
      'restore_start' => {'job': 1, 'folder': '/out/Ajian'},
      _ => {
        'name': 'card.img',
        'size': 1000,
        'image': '/card.img',
        'started': 1600000000,
        'ended': 1600000900,
        'items': 0,
        'found': <String, Object?>{},
        'finished': true,
        'deep': true,
        'unsearched': 0,
      },
    };
  }

  @override
  Object? callSync(Map<String, Object?> request) =>
      request['method'] == 'restore_poll'
      ? {
          'files_done': 4,
          'files_total': 4,
          'bytes_done': 40,
          'bytes_total': 40,
          'current': null,
          'saved': 2,
          'saved_bytes': 20,
          'verified': 1,
          'partial': 1,
          'missing_bytes': 3,
          'failed': 1,
          'unreadable': 1,
          'retrying': true,
          'done': true,
          'error': null,
          'results': [
            for (final (id, path, missing) in [
              (1, '/out/Ajian/a.jpg', 0),
              (2, '/out/Ajian/b.jpg', 0),
              (4, null, 0),
              (3, '/out/Ajian/c (sebagian).jpg', 3),
            ])
              {
                'id': id,
                'path': path,
                'error': path == null ? 'read failed' : null,
                'unreadable': path == null,
                'missing': missing,
                'start_missing': missing > 0,
              },
          ],
        }
      : null;

  @override
  Object? noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  setUpAll(loadAppFonts);

  for (final (language, scale) in [('id', 1.0), ('en', 1.0), ('id', 2.0)]) {
    testWidgets('whole, partial and failed stand apart, $language at $scale', (
      tester,
    ) async {
      final handle = tester.ensureSemantics();
      final l = lookupAppLocalizations(Locale(language));
      final size = language == 'id' ? '1,5 MB' : '1.5 MB';
      await _show(
        tester,
        _run(summary: _summary(_gapped)),
        language,
        scale: scale,
      );
      expect(tester.takeException(), isNull);
      expect(find.text(l.doneSaved('5', '5 MB')), findsOne);
      expect(find.text(l.doneVerified('4')), findsOne);
      expect(find.text(l.donePartial('2')), findsOne);
      expect(find.byIcon(Icons.incomplete_circle), findsOne);
      expect(find.text(l.donePartialNote), findsOne);
      expect(find.text(l.skipUnreadable('3')), findsOne);
      expect(find.text(l.fragileDrive), findsOne);
      // A screen reader says the name and what is missing in one go.
      expect(
        find.bySemanticsLabel(
          'DSC001 (sebagian).JPG\n${l.partialMissing('4 KB')}',
        ),
        findsOne,
      );
      expect(
        find.bySemanticsLabel(
          'Foto keluarga di pantai waktu liburan (sebagian).JPG\n'
          '${l.partialMissingStart(size)}',
        ),
        findsOne,
      );
      handle.dispose();
    });
  }

  testWidgets('without gaps nothing is said of them', (tester) async {
    final l = lookupAppLocalizations(const Locale('id'));
    const summary = RestoreSummary(
      saved: 5,
      verified: 5,
      bytes: 1,
      folder: '/x',
    );
    await _show(tester, _run(summary: summary), 'id');
    expect(find.byIcon(Icons.incomplete_circle), findsNothing);
    expect(find.text(l.fragileDrive), findsNothing);
  });

  testWidgets('a long list is cut short and says so', (tester) async {
    final l = lookupAppLocalizations(const Locale('id'));
    final many = [
      for (var n = 0; n < 25; n++)
        GappedFile(path: '/x/$n (sebagian).jpg', missingBytes: 1),
    ];
    await _show(tester, _run(summary: _summary(many)), 'id');
    expect(find.text('19 (sebagian).jpg'), findsOne);
    expect(find.text('20 (sebagian).jpg'), findsNothing);
    expect(find.text(l.partialMore('5')), findsOne);
  });

  testWidgets('the running screen says when damaged files are read again', (
    tester,
  ) async {
    for (final language in ['id', 'en']) {
      final l = lookupAppLocalizations(Locale(language));
      await _show(tester, _run(), language);
      expect(find.text(l.restoreRetrying), findsNothing);
      await _show(tester, _run(retrying: true), language);
      expect(find.text(l.restoreRetrying), findsOne);
      expect(find.text(l.cancel), findsOne);
      expect(tester.takeException(), isNull);
    }
  });

  testWidgets('a failing drive: the important files first, and the mark', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(360, 1000);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    for (final (language, mark, unreadable) in [
      ('id', 'sebagian', 4096),
      ('en', 'partial', 4096),
      ('id', 'sebagian', 0),
    ]) {
      final l = lookupAppLocalizations(Locale(language));
      final starts = _Starts();
      await tester.pumpWidget(
        ProviderScope(
          key: UniqueKey(),
          overrides: [
            engineProvider.overrideWithValue(StandInEngine()),
            sessionProvider.overrideWith(() => _Session(unreadable)),
            resultsProvider.overrideWith(_Results.new),
            restoreOptionsProvider.overrideWith(_Options.new),
            restoreRunProvider.overrideWith(() => starts),
            restoreRequestProvider.overrideWithValue(
              const RestoreRequest(
                sessionId: 's',
                query: ItemQuery(),
                selection: Selection(),
              ),
            ),
            restorePlanProvider.overrideWith(
              (_) async => const RestorePlan(
                count: 3,
                bytes: 3000,
                intactCount: 3,
                partialCount: 0,
                partialAvailable: 0,
                estimate: Duration(seconds: 1),
              ),
            ),
          ],
          child: MaterialApp(
            theme: buildAjianTheme(),
            locale: Locale(language),
            localizationsDelegates: AppLocalizations.localizationsDelegates,
            supportedLocales: AppLocalizations.supportedLocales,
            home: const Scaffold(body: PlanPanel()),
          ),
        ),
      );
      await settle(tester);
      expect(
        find.text(l.fragileDrive),
        unreadable > 0 ? findsOne : findsNothing,
      );
      final button = find.text(l.restoreCountSize('3', '3 KB'));
      await tester.ensureVisible(button);
      await tester.tap(button);
      expect(starts.requests.single.partialMark, mark);
      expect(tester.takeException(), isNull);
    }
  });

  test(
    'the engine counts a file with gaps neither as saved nor verified',
    () async {
      final folder = Directory.systemTemp.createTempSync('ajian-gaps-');
      addTearDown(() => folder.deleteSync(recursive: true));
      File('${folder.path}/img-1.ajian').writeAsStringSync('');
      final bridge = _Bridge();
      final engine = RustEngine(
        bridge: bridge,
        sessionsFolder: () async => folder.path,
      );
      addTearDown(engine.dispose);
      final session = (await engine.sessions()).single;
      final request = RestoreRequest(
        sessionId: session.id,
        query: const ItemQuery(),
        selection: const Selection(intactByDefault: false),
      ).marking('sebagian');
      final last = await engine.restore(request, '/out').last;
      final started = bridge.requests.last;
      expect(started['method'], 'restore_start');
      expect(started['partial_mark'], 'sebagian');
      final summary = last.summary!;
      expect((summary.saved, summary.verified), (2, 1));
      expect(summary.skipped, {SkipReason.unreadable: 1});
      final gapped = summary.gapped.single;
      expect(gapped.name, 'c (sebagian).jpg');
      expect((gapped.missingBytes, gapped.startMissing), (3, true));
    },
  );
}
