// The real engine on a real disk image. This needs the native library and
// an image made by hand, so it runs only where both are named:
//
//   AJIAN_FFI_LIB    the built library (engine/target/release/libajian_ffi.dylib)
//   AJIAN_TEST_IMAGE a FAT image with deleted pictures on it
//   AJIAN_TEST_FILES the folder with the files that were copied onto it
//   AJIAN_TEST_DEVICE (for the drive test) the raw node of that image
//                    attached without mounting, such as /dev/rdisk4 from
//                    `hdiutil attach -nomount card.img`; it is opened as
//                    this user, without the administrator prompt
//
// Everywhere else, CI included, the tests are skipped.
import 'dart:io';

import 'package:ajian/engine/engine.dart';
import 'package:ajian/engine/native_bridge.dart';
import 'package:ajian/engine/rust_engine.dart';
import 'package:ajian/features/restore/destination_rule.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  final library = Platform.environment[NativeBridge.pathVariable];
  final image = Platform.environment['AJIAN_TEST_IMAGE'];
  final originals = Platform.environment['AJIAN_TEST_FILES'];
  final skip = library == null || image == null || originals == null
      ? 'needs AJIAN_FFI_LIB, AJIAN_TEST_IMAGE and AJIAN_TEST_FILES'
      : null;
  final device = Platform.environment['AJIAN_TEST_DEVICE'];
  final deviceSkip = library == null || device == null || originals == null
      ? 'needs AJIAN_FFI_LIB, AJIAN_TEST_DEVICE and AJIAN_TEST_FILES'
      : null;

  late Directory work;
  late RustEngine engine;

  RustEngine open() => RustEngine(
    bridge: NativeBridge.open(library!),
    sessionsFolder: () async => '${work.path}/sessions',
    pollEvery: const Duration(milliseconds: 20),
    openDrivesDirectly: true,
  );

  setUp(() {
    if (skip != null && deviceSkip != null) return;
    work = Directory.systemTemp.createTempSync('ajian-app-');
    engine = open();
  });

  tearDown(() async {
    if (skip != null && deviceSkip != null) return;
    await engine.dispose();
    work.deleteSync(recursive: true);
  });

  Future<SessionInfo> scan(Source source) async {
    final info = await engine.startScan(
      ScanRequest(sourceId: source.id, kinds: Kind.values.toSet()),
    );
    final last = await engine.watchScan(info.id).firstWhere((p) => p.isOver);
    expect(last.status, ScanStatus.finished);
    expect(last.stage, ScanStage.done);
    return engine.session(info.id);
  }

  test('scans an image file, pages the results and restores a file', () async {
    final source = await engine.openImage(image!);
    expect(source.kind, SourceKind.imageFile);
    expect(source.sizeBytes, File(image).lengthSync());
    final sources = await engine.watchSources().first;
    expect(sources.single.id, source.id);

    final info = await scan(source);
    expect(engine.isSimulatedSession(info.id), isFalse);
    expect(info.imageMissing, isFalse);
    expect(info.itemCount, greaterThan(0));
    expect(info.intactCount, 0);

    // Pages cover every item once.
    final all = <FoundItem>[];
    for (var offset = 0; ; offset += 7) {
      final page = await engine.items(
        info.id,
        const ItemQuery(),
        offset: offset,
        limit: 7,
      );
      expect(page.total, info.itemCount);
      if (page.items.isEmpty) break;
      all.addAll(page.items);
    }
    expect(all.map((i) => i.id).toSet(), hasLength(info.itemCount));
    // Health is what each file's structure says; nothing is called damaged
    // without a decode.
    expect(all.any((i) => i.health == Health.intact), isTrue);
    expect(all.every((i) => i.health != Health.damaged), isTrue);

    final counts = await engine.counts(info.id, const ItemQuery());
    expect(counts.total, info.itemCount);
    expect(counts.byBadge, {Badge.unchecked: info.itemCount});
    expect(counts.bytes, all.fold<int>(0, (sum, i) => sum + i.size));
    final intact = await engine.items(
      info.id,
      const ItemQuery(badges: {Badge.intact}),
      offset: 0,
      limit: 10,
    );
    expect(intact.total, 0);

    final deleted = await engine.items(
      info.id,
      const ItemQuery(
        kinds: {Kind.photo, Kind.document},
        state: ItemState.deleted,
        sort: SortKey.size,
        ascending: false,
      ),
      offset: 0,
      limit: 100,
    );
    final sizes = deleted.items.map((i) => i.size).toList();
    expect(sizes, [...sizes]..sort((a, b) => b.compareTo(a)));

    final tree = await engine.folders(info.id);
    expect(tree.total, info.itemCount);
    expect(tree.roots.map((n) => n.path), containsAll(['DCIM', 'Dokumen']));
    final dcim = tree.roots.firstWhere((n) => n.path == 'DCIM');
    expect(dcim.children.single.path, 'DCIM/100AJIAN');
    // A folder counts what lies below it and what lies in it directly.
    expect(dcim.count, greaterThanOrEqualTo(dcim.children.single.count));
    final days = await engine.timeline(info.id);
    expect(days, isNotEmpty);
    expect(await engine.collections(info.id), isEmpty);

    // A deleted JPEG: its bytes are the ones that were copied to the image.
    final original = File('$originals/foto1.jpg').readAsBytesSync();
    final jpeg = deleted.items.firstWhere(
      (i) => i.size == original.length && i.kind == Kind.photo,
    );
    final detail = await engine.detail(info.id, jpeg.id);
    expect(detail.item.id, jpeg.id);
    expect(detail.checkDepth, CheckDepth.none);

    final thumb = await engine.thumbnail(info.id, jpeg.id);
    expect(thumb, isNotNull);
    expect(thumb!.width, 160);
    expect(thumb.rgba.length, thumb.width * thumb.height * 4);
    final preview = await engine.preview(info.id, jpeg.id);
    expect(preview!.width, greaterThan(160));
    final document = all.firstWhere((i) => i.kind == Kind.document);
    expect(await engine.thumbnail(info.id, document.id), isNull);

    // By default the files whose structure is whole are chosen.
    RestoreRequest request(Selection selection) => RestoreRequest(
      sessionId: info.id,
      query: const ItemQuery(),
      selection: selection,
    );
    final whole = all.where((i) => i.health == Health.intact).length;
    expect(whole, greaterThan(0));
    expect((await engine.planRestore(request(const Selection()))).count, whole);
    final chosen = request(Selection(intactByDefault: false, added: {jpeg.id}));
    final plan = await engine.planRestore(chosen);
    expect(plan.count, 1);
    expect(plan.bytes, original.length);
    expect(plan.intactCount, 1);

    final destination = Directory('${work.path}/out')..createSync();
    final steps = await engine.restore(chosen, destination.path).toList();
    final summary = steps.last.summary!;
    expect(summary.saved, 1);
    expect(summary.verified, 1);
    expect(summary.bytes, original.length);
    expect(summary.skipped, isEmpty);
    expect(summary.folder, startsWith(destination.path));
    final written = Directory(summary.folder)
        .listSync(recursive: true)
        .whereType<File>()
        .toList();
    expect(written, hasLength(1));
    expect(written.single.readAsBytesSync(), original);

    // A destination that holds the image is refused, on screen and by the
    // engine.
    final holder = File(image).parent.path;
    expect(isOnSource(holder, source), isTrue);
    expect(isOnSource(destination.path, source), isFalse);
    final before = Directory(holder).listSync().length;
    final refused = await engine.restore(chosen, holder).toList();
    expect(refused.last.summary!.saved, 0);
    expect(refused.last.summary!.skipped, {SkipReason.writeFailed: 1});
    expect(refused.last.summary!.failure, holdsImageFailure);
    expect(Directory(holder).listSync().length, before);

    // The session is still there for the next run of the app.
    await engine.dispose();
    engine = open();
    final saved = await engine.sessions();
    final again = saved.firstWhere((s) => s.id == info.id);
    expect(again.itemCount, info.itemCount);
    expect(again.status, ScanStatus.finished);
    final first = await engine.watchScan(info.id).first;
    expect(first.isOver, isTrue);
    final page = await engine.items(
      info.id,
      const ItemQuery(),
      offset: 0,
      limit: 5,
    );
    expect(page.total, info.itemCount);
  }, skip: skip);

  test('a scan given up after its end leaves nothing', () async {
    final info = await scan(await engine.openImage(image!));
    final file = File('${work.path}/sessions/${info.id}.ajian');
    expect(file.existsSync(), isTrue);
    await engine.cancelScan(info.id);
    expect(file.existsSync(), isFalse);
    expect(await engine.sessions(), isEmpty);
  }, skip: skip);

  test('a scan can be stopped and keeps what it found', () async {
    final source = await engine.openImage(image!);
    final info = await engine.startScan(ScanRequest(sourceId: source.id));
    await engine.pauseScan(info.id);
    await engine.resumeScan(info.id);
    await engine.stopScan(info.id);
    final last = await engine.watchScan(info.id).firstWhere((p) => p.isOver);
    expect(last.stage, ScanStage.done);
    final after = await engine.session(info.id);
    expect(after.status, last.status);
    final page = await engine.items(
      info.id,
      const ItemQuery(),
      offset: 0,
      limit: 5,
    );
    expect(page.total, after.itemCount);
  }, skip: skip);

  test(
    'scans a drive directly, restores a file, and says when it is gone',
    () async {
      final source = await engine.addDrive(
        Source(
          id: 'drive:$device',
          kind: SourceKind.sdCard,
          medium: Medium.flash,
          model: 'Kartu uji',
          sizeBytes: 0,
          chance: Chance.unknown,
          devicePath: device,
          mountPoints: const ['/Volumes/KARTU-UJI'],
        ),
      );
      final info = await engine.startScan(
        ScanRequest(sourceId: source.id, kinds: Kind.values.toSet()),
      );
      final stages = <ScanStage>[];
      final last = await engine.watchScan(info.id).firstWhere((p) {
        stages.add(p.stage);
        return p.isOver;
      });
      // The scan starts by waiting for the drive to open.
      expect(stages.first, ScanStage.permission);
      expect(last.status, ScanStatus.finished);
      expect(last.access, isNull);
      final session = await engine.session(info.id);
      expect(session.driveMissing, isFalse);
      expect(session.imageMissing, isFalse);
      expect(session.itemCount, greaterThan(0));
      expect(session.source.devicePath, device);
      // A restore onto the card itself is refused on screen.
      expect(isOnSource('/Volumes/KARTU-UJI/Pulih', session.source), isTrue);

      final original = File('$originals/foto1.jpg').readAsBytesSync();
      final page = await engine.items(
        info.id,
        const ItemQuery(kinds: {Kind.photo}),
        offset: 0,
        limit: 100,
      );
      final jpeg = page.items.firstWhere((i) => i.size == original.length);
      expect(await engine.thumbnail(info.id, jpeg.id), isNotNull);
      final chosen = RestoreRequest(
        sessionId: info.id,
        query: const ItemQuery(),
        selection: Selection(intactByDefault: false, added: {jpeg.id}),
      );
      final destination = Directory('${work.path}/out')..createSync();
      final summary = (await engine.restore(chosen, destination.path).toList())
          .last
          .summary!;
      expect(summary.saved, 1);
      final written = Directory(summary.folder)
          .listSync(recursive: true)
          .whereType<File>()
          .single;
      expect(written.readAsBytesSync(), original);

      // Released, it is not read any more; scanned again, it is.
      await engine.releaseDrive(info.id);
      expect((await engine.session(info.id)).driveMissing, isTrue);
      expect(await engine.thumbnail(info.id, jpeg.id), isNull);
      final second = await engine.startScan(
        ScanRequest(sourceId: source.id, kinds: Kind.values.toSet()),
      );
      await engine.watchScan(second.id).firstWhere((p) => p.isOver);
      expect((await engine.session(second.id)).driveMissing, isFalse);

      // After a restart the drive is not open: the session says so, and
      // previews and restores do not read anything.
      await engine.dispose();
      engine = open();
      final again = (await engine.sessions()).firstWhere(
        (s) => s.id == info.id,
      );
      expect(again.driveMissing, isTrue);
      expect(again.source.devicePath, device);
      expect(await engine.thumbnail(info.id, jpeg.id), isNull);
      final refused = (await engine.restore(chosen, destination.path).toList())
          .last
          .summary!;
      expect(refused.saved, 0);
      expect(refused.failure, driveNotOpenFailure);
      expect(refused.skipped, {SkipReason.unreadable: 1});
      // A card is still called a card.
      expect(again.source.kind, SourceKind.sdCard);
      // Nor is the old node scanned again without the drive being chosen.
      expect(
        () => engine.startScan(ScanRequest(sourceId: again.source.id)),
        throwsA(isA<EngineFailure>()),
      );
    },
    skip: deviceSkip,
  );
}
