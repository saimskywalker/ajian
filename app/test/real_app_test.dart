// The app as people get it: no demo, nothing made up on screen. The
// engine and the drives are stand-ins that read no disk.
import 'dart:io';

import 'package:ajian/app.dart';
import 'package:ajian/engine/empty_engine.dart';
import 'package:ajian/engine/engine.dart';
import 'package:ajian/features/home/copy_controller.dart';
import 'package:ajian/features/results/results_controller.dart';
import 'package:ajian/platform/drives.dart';
import 'package:ajian/router.dart';
import 'package:flutter/material.dart' hide Badge;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'support.dart';

const _copy = 'Salin dulu ke file image';
const _noDrives =
    'Colokkan kartu SD, flashdisk atau hard disk eksternal tempat file itu dulu '
    'tersimpan. Drive akan muncul di sini. Disk internal komputer ini belum '
    'didukung.';

ProviderContainer _container(WidgetTester tester) =>
    ProviderScope.containerOf(tester.element(find.byType(AjianApp)));

bool _enabled(WidgetTester tester, String label) => tester
    .widget<FilledButton>(find.widgetWithText(FilledButton, label))
    .enabled;

/// Ends its scans with 16 GB that no known filesystem describes.
class _PartlyReadEngine extends StandInEngine {
  @override
  Stream<ScanProgress> watchScan(String sessionId) => super
      .watchScan(sessionId)
      .map(
        (last) => !last.isOver
            ? last
            : ScanProgress(
                sessionId: last.sessionId,
                stage: last.stage,
                status: last.status,
                bytesDone: last.bytesDone,
                bytesTotal: last.bytesTotal,
                found: last.found,
                checked: last.checked,
                unsearched: 16 * 1000 * 1000 * 1000,
              ),
      );
}

/// Its scans end as stopped, the way the real engine reports it.
class _StoppedEngine extends StandInEngine {
  @override
  Stream<ScanProgress> watchScan(String sessionId) => super
      .watchScan(sessionId)
      .map(
        (last) => !last.isOver
            ? last
            : ScanProgress(
                sessionId: last.sessionId,
                stage: ScanStage.done,
                status: ScanStatus.stopped,
                bytesDone: last.bytesDone,
                bytesTotal: last.bytesTotal,
                found: last.found,
                checked: last.checked,
              ),
      );
}

/// Its scans do not start, for a reason that is not an [EngineFailure].
class _NoStartEngine extends StandInEngine {
  @override
  Future<SessionInfo> startScan(ScanRequest request) async =>
      throw const FileSystemException('no folder', '/secret');
}

void main() {
  setUpAll(loadAppFonts);

  testWidgets('a first start shows nothing that is made up', (tester) async {
    await pumpRealApp(tester);

    expect(find.text('Apa yang ingin kita pulihkan?'), findsOneWidget);
    // No sample drives, sessions or label.
    expect(find.textContaining('SanDisk'), findsNothing);
    expect(find.textContaining('PC ini'), findsNothing);
    expect(find.text('Kartu SD Sony A7'), findsNothing);
    expect(find.text('Sesi terakhir'), findsNothing);
    expect(find.text('Data contoh, bukan disk Anda'), findsNothing);

    expect(find.text('Versi pengembangan'), findsOneWidget);
    expect(find.text('Buka file image'), findsOneWidget);
    expect(find.text(_noDrives), findsOneWidget);
    expect(find.text('Belum ada perangkat terhubung'), findsOneWidget);
    // Nothing to scan yet.
    expect(_enabled(tester, 'Mulai pindai'), isFalse);
    // Without the engine nobody repairs, and nothing pretends to.
    await tester.tap(find.text('Rawa Rontek'));
    await settle(tester);
    expect(find.textContaining('perbaikan video tidak bisa dipakai'), findsOne);
    expect(find.text('Pilih video'), findsNothing);

    await tester.tap(find.text('Sesi tersimpan'));
    await settle(tester);
    expect(find.textContaining('Belum ada sesi tersimpan'), findsOneWidget);

    await tester.tap(find.text('Panduan'));
    await settle(tester);
    expect(find.textContaining('1 GB'), findsNothing);
  });

  testWidgets('without the engine the app says so and invents nothing', (
    tester,
  ) async {
    await pumpRealApp(
      tester,
      engine: const EmptyEngine(),
      pickers: FakePickers(imageFile: '/x/card.img'),
    );
    expect(find.textContaining('Mesin pemulihan tidak ditemukan'), findsOne);
    expect(find.textContaining('SanDisk'), findsNothing);

    await tester.tap(find.text('Buka file image'));
    await settle(tester);
    expect(find.textContaining('File image tidak bisa dibuka'), findsOne);
    // The engine's own words are for the log.
    expect(find.textContaining('could not be loaded'), findsNothing);
  });

  testWidgets('where drives cannot be read yet, only the image choice shows', (
    tester,
  ) async {
    await pumpRealApp(tester, drives: FakeDrives(supported: false));

    expect(find.text('Buka file image'), findsOneWidget);
    expect(
      find.textContaining('belum bisa membaca drive secara langsung'),
      findsOneWidget,
    );
    expect(find.text(_noDrives), findsNothing);
    expect(find.byTooltip('Periksa lagi'), findsNothing);
  });

  testWidgets('the drive list is asked again on demand and on focus', (
    tester,
  ) async {
    final drives = FakeDrives();
    await pumpRealApp(tester, drives: drives);
    expect(find.text(_noDrives), findsOneWidget);
    final first = drives.listed;

    drives.drives = [fakeCard];
    await tester.tap(find.byTooltip('Periksa lagi'));
    await settle(tester);
    expect(drives.listed, greaterThan(first));
    expect(find.text('STORAGE DEVICE'), findsNWidgets(2));
    expect(
      find.text('Kartu SD · 32 GB · ExFAT · volume KARTU'),
      findsOneWidget,
    );
    expect(find.textContaining('Ajian hanya membaca'), findsOneWidget);

    drives.drives = [];
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await settle(tester);
    expect(find.text(_noDrives), findsOneWidget);
  });

  testWidgets('a picked image file can be scanned', (tester) async {
    final engine = StandInEngine();
    await pumpRealApp(
      tester,
      engine: engine,
      pickers: FakePickers(imageFile: '/x/kartu.img'),
    );
    await tester.tap(find.text('Buka file image'));
    await settle(tester);

    expect(find.text('kartu.img'), findsNWidgets(2));
    expect(_enabled(tester, 'Mulai pindai'), isTrue);
    await tester.tap(find.text('Mulai pindai'));
    await settle(tester);
    expect(find.text('Jeda'), findsOneWidget);
    await tester.pump(const Duration(seconds: 1));
  });

  testWidgets('a scan that left a part out does not say all was checked', (
    tester,
  ) async {
    await pumpRealApp(
      tester,
      engine: _PartlyReadEngine(),
      pickers: FakePickers(imageFile: '/x/kartu.img'),
    );
    await tester.tap(find.text('Buka file image'));
    await settle(tester);
    await tester.tap(find.text('Mulai pindai'));
    await settle(tester);
    await tester.pump(const Duration(seconds: 1));
    await settle(tester);

    expect(find.text('Pindai selesai'), findsOneWidget);
    expect(find.text('Semua sudah dicek'), findsNothing);
    expect(find.text('Belum semua dicek'), findsOneWidget);
    const notice =
        '16 GB belum ditelusuri karena daftar file di bagian itu tidak bisa '
        'dibaca Ajian. Mungkin masih ada file di sana. Buka “Pindai baru”, '
        'centang “Pindai menyeluruh”, lalu mulai pindai.';
    expect(find.text(notice), findsOneWidget);

    // The results say it as well, also when the session is opened later.
    _container(tester).read(routerProvider).go(Routes.results);
    await settle(tester);
    expect(find.text(notice), findsOneWidget);
  });

  testWidgets('without the deep scan the end is only called finished', (
    tester,
  ) async {
    await pumpRealApp(tester, pickers: FakePickers(imageFile: '/x/kartu.img'));
    await tester.tap(find.text('Buka file image'));
    await settle(tester);
    await tester.tap(find.text('Pindai menyeluruh'));
    await settle(tester);
    await tester.tap(find.text('Mulai pindai'));
    await settle(tester);
    await tester.pump(const Duration(seconds: 1));
    await settle(tester);

    expect(find.text('Semua sudah dicek'), findsNothing);
    expect(find.text('Pindai selesai'), findsOneWidget);
  });

  testWidgets('a stopped scan says so once', (tester) async {
    await pumpRealApp(
      tester,
      engine: _StoppedEngine(),
      pickers: FakePickers(imageFile: '/x/kartu.img'),
    );
    await tester.tap(find.text('Buka file image'));
    await settle(tester);
    await tester.tap(find.text('Mulai pindai'));
    await settle(tester);
    await tester.pump(const Duration(seconds: 1));
    await settle(tester);
    expect(find.text('Pindai dihentikan'), findsOneWidget);
  });

  testWidgets('a scan that does not start says so in plain words', (
    tester,
  ) async {
    await pumpRealApp(
      tester,
      engine: _NoStartEngine(),
      pickers: FakePickers(imageFile: '/x/kartu.img'),
    );
    await tester.tap(find.text('Buka file image'));
    await settle(tester);
    await tester.tap(find.text('Mulai pindai'));
    await settle(tester);
    expect(find.textContaining('Pindai tidak bisa dimulai'), findsOneWidget);
    expect(find.textContaining('/secret'), findsNothing);
  });

  testWidgets('folded, the links keep their names', (tester) async {
    final semantics = tester.ensureSemantics();
    await pumpRealApp(tester);
    await tester.tap(find.byTooltip('Ciutkan panel'));
    await settle(tester);
    expect(find.text('Pindai baru'), findsNothing);
    expect(find.byTooltip('Pindai baru'), findsOneWidget);
    expect(find.bySemanticsLabel('Pindai baru'), findsOneWidget);
    semantics.dispose();
  });

  testWidgets('a file that is no disk image is refused with the reason', (
    tester,
  ) async {
    await pumpRealApp(tester, pickers: FakePickers(imageFile: '/x/foto.jpg'));
    await tester.tap(find.text('Buka file image'));
    await settle(tester);
    expect(find.textContaining('bukan disk image yang dikenali'), findsOne);
    expect(_enabled(tester, 'Mulai pindai'), isFalse);
  });

  group('copying a drive to an image file', () {
    testWidgets('copies, then scans the copy by itself', (tester) async {
      final engine = StandInEngine();
      final drives = FakeDrives(drives: [fakeCard], free: 64000000000);
      await pumpRealApp(
        tester,
        engine: engine,
        drives: drives,
        pickers: FakePickers(folder: '/Users/x/Salinan'),
      );
      await tester.tap(find.text(_copy));
      await settle(tester);

      expect(find.text('Menyalin STORAGE DEVICE ke file image'), findsOne);
      // Until bytes arrive, the system's prompt is what the user sees.
      expect(find.textContaining('jendela administrator'), findsOneWidget);
      await tester.pump(const Duration(milliseconds: 110));
      expect(find.text('16 GB dari 32 GB'), findsOneWidget);
      await tester.pump(const Duration(milliseconds: 110));
      await settle(tester);

      final image = drives.copied.single;
      expect(image, startsWith('/Users/x/Salinan/KARTU '));
      expect(image, endsWith('.img'));
      expect(drives.cancelled, isEmpty);
      // The scan of the copy runs.
      expect(find.text('Jeda'), findsOneWidget);
      final sources = await tester.runAsync(() => engine.watchSources().first);
      expect(sources!.single.imagePath, image);
      await tester.pump(const Duration(seconds: 1));
    });

    testWidgets('refuses a folder on the drive itself', (tester) async {
      final drives = FakeDrives(drives: [fakeCard]);
      await pumpRealApp(
        tester,
        drives: drives,
        pickers: FakePickers(folder: '/Volumes/KARTU/Salinan'),
      );
      await tester.tap(find.text(_copy));
      await settle(tester);

      expect(find.textContaining('ada di drive yang akan disalin'), findsOne);
      expect(drives.copied, isEmpty);
      await tester.tap(find.text('Kembali'));
      await settle(tester);
      expect(find.text(_copy), findsOneWidget);
    });

    testWidgets('refuses a disk without room for the image', (tester) async {
      final drives = FakeDrives(drives: [fakeCard], free: 5000000000);
      await pumpRealApp(
        tester,
        drives: drives,
        pickers: FakePickers(folder: '/Users/x/Salinan'),
      );
      await tester.tap(find.text(_copy));
      await settle(tester);

      expect(
        find.textContaining('Ruang kosong di sana 5 GB, sedangkan drive ini'),
        findsOneWidget,
      );
      expect(drives.copied, isEmpty);
    });

    testWidgets('says so when the administrator prompt is cancelled', (
      tester,
    ) async {
      final drives = FakeDrives(
        drives: [fakeCard],
        failure: CopyFailure.notAllowed,
      );
      await pumpRealApp(
        tester,
        drives: drives,
        pickers: FakePickers(folder: '/Users/x/Salinan'),
      );
      await tester.tap(find.text(_copy));
      await tester.pump(const Duration(milliseconds: 250));
      await settle(tester);

      expect(find.textContaining('dibatalkan atau ditolak'), findsOneWidget);
      expect(find.textContaining('Operation canceled'), findsOneWidget);
      expect(find.text('Jeda'), findsNothing);
      expect(_container(tester).read(copyProvider)?.problem, isNotNull);
    });

    testWidgets('keeps what a failing drive gave and says where', (
      tester,
    ) async {
      final drives = FakeDrives(
        drives: [fakeCard],
        failure: CopyFailure.incomplete,
      );
      await pumpRealApp(
        tester,
        drives: drives,
        pickers: FakePickers(folder: '/Users/x/Salinan'),
      );
      await tester.tap(find.text(_copy));
      await tester.pump(const Duration(milliseconds: 250));
      await settle(tester);

      expect(find.textContaining('berhenti terbaca pada 16 GB'), findsOne);
      expect(find.textContaining(drives.copied.single), findsOneWidget);
      expect(find.text('Jeda'), findsNothing);
    });

    testWidgets('cancel stops the copy and starts no scan', (tester) async {
      final drives = FakeDrives(drives: [fakeCard]);
      await pumpRealApp(
        tester,
        drives: drives,
        pickers: FakePickers(folder: '/Users/x/Salinan'),
      );
      await tester.tap(find.text(_copy));
      await settle(tester);
      await tester.tap(find.text('Batal'));
      await tester.pump(const Duration(milliseconds: 300));
      await settle(tester);

      // The service is told, and it is what removes the unfinished image.
      expect(drives.cancelled, drives.copied);
      expect(find.text(_copy), findsOneWidget);
      expect(find.text('Jeda'), findsNothing);
    });

    testWidgets('nothing happens when no folder is chosen', (tester) async {
      final drives = FakeDrives(drives: [fakeCard]);
      await pumpRealApp(tester, drives: drives);
      await tester.tap(find.text(_copy));
      await settle(tester);
      expect(drives.copied, isEmpty);
      expect(find.text(_copy), findsOneWidget);
    });
  });

  testWidgets('a real session starts on its deleted files', (tester) async {
    final engine = StandInEngine();
    await pumpRealApp(
      tester,
      engine: engine,
      pickers: FakePickers(imageFile: '/x/kartu.img'),
    );
    await tester.tap(find.text('Buka file image'));
    await settle(tester);
    await tester.tap(find.text('Mulai pindai'));
    await settle(tester);
    await tester.pump(const Duration(seconds: 1));
    await settle(tester, 6);
    await tester.tap(find.text('Lihat hasil'));
    await settle(tester, 6);

    final container = _container(tester);
    final sessionId = container.read(resultsProvider).sessionId!;
    expect(container.read(resultsProvider).query.state, ItemState.deleted);
    final deleted = container.read(resultsProvider).counts.total;
    final all = (await tester.runAsync(
      () => engine.counts(sessionId, const ItemQuery()),
    ))!;
    expect(deleted, lessThan(all.total));
    // The default is not shown as a filter the user set.
    expect(find.text('Hapus saringan'), findsNothing);
    // What would be restored is counted from the deleted files only.
    final request = RestoreRequest(
      sessionId: sessionId,
      query: container.read(resultsProvider).query,
      selection: const Selection(),
    );
    final plan = (await tester.runAsync(() => engine.planRestore(request)))!;
    final wide = (await tester.runAsync(
      () => engine.planRestore(
        RestoreRequest(
          sessionId: sessionId,
          query: const ItemQuery(),
          selection: const Selection(),
        ),
      ),
    ))!;
    expect(plan.count, lessThan(wide.count));

    final toggle = find.widgetWithText(
      FilterChip,
      'Sertakan file yang masih ada',
    );
    expect(tester.widget<FilterChip>(toggle).selected, isFalse);
    await tester.tap(toggle);
    await settle(tester, 6);
    expect(container.read(resultsProvider).query.state, isNull);
    expect(container.read(resultsProvider).counts.total, all.total);
    expect(tester.widget<FilterChip>(toggle).selected, isTrue);

    await tester.tap(toggle);
    await settle(tester, 6);
    expect(container.read(resultsProvider).query.state, ItemState.deleted);
  });

  testWidgets('a demo session keeps showing everything', (tester) async {
    await pumpApp(tester);
    await openCameraCard(tester);
    final container = _container(tester);
    expect(container.read(resultsProvider).query.state, isNull);
    expect(
      find.widgetWithText(FilterChip, 'Sertakan file yang masih ada'),
      findsNothing,
    );
  });
}
