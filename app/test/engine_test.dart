import 'package:ajian/engine/engine.dart';
import 'package:ajian/engine/mock_engine.dart';
import 'package:ajian/features/restore/destination_rule.dart';
import 'package:ajian/features/restore/layout_tree.dart';
import 'package:fake_async/fake_async.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('MockEngine', () {
    test('gives the same items for the same seed', () async {
      final a = MockEngine();
      final b = MockEngine();
      final pageA = await a.items(
        's-sony',
        const ItemQuery(),
        offset: 0,
        limit: 50,
      );
      final pageB = await b.items(
        's-sony',
        const ItemQuery(),
        offset: 0,
        limit: 50,
      );
      expect(pageA.total, 2418);
      expect(
        pageA.items.map((i) => '${i.name?.value} ${i.size} ${i.health}'),
        pageB.items.map((i) => '${i.name?.value} ${i.size} ${i.health}'),
      );
      await a.dispose();
      await b.dispose();
    });

    test('pages do not overlap and filters combine', () async {
      final engine = MockEngine();
      const query = ItemQuery(kinds: {Kind.photo}, badges: {Badge.intact});
      final first = await engine.items('s-sony', query, offset: 0, limit: 100);
      final second = await engine.items(
        's-sony',
        query,
        offset: 100,
        limit: 100,
      );
      expect(first.items, hasLength(100));
      expect(
        first.items
            .map((i) => i.id)
            .toSet()
            .intersection(second.items.map((i) => i.id).toSet()),
        isEmpty,
      );
      for (final item in [...first.items, ...second.items]) {
        expect(item.kind, Kind.photo);
        expect(item.health, Health.intact);
      }
      final past = await engine.items(
        's-sony',
        query,
        offset: first.total + 10,
        limit: 10,
      );
      expect(past.items, isEmpty);
      await engine.dispose();
    });

    test('holds carved items without a name or folder', () async {
      final engine = MockEngine();
      final page = await engine.items(
        's-sony',
        const ItemQuery(withoutFolder: true),
        offset: 0,
        limit: 2000,
      );
      expect(page.items, isNotEmpty);
      expect(page.items.every((i) => i.origin == Origin.carved), isTrue);
      expect(page.items.any((i) => i.name == null), isTrue);
      expect(page.items.any((i) => i.name?.from == Provenance.derived), isTrue);
      await engine.dispose();
    });

    test('a scan shows first results early and ends finished', () {
      fakeAsync((async) {
        final engine = MockEngine(
          tick: const Duration(milliseconds: 100),
          scanTicks: 20,
        );
        final seen = <ScanProgress>[];
        engine.startScan(const ScanRequest(sourceId: 'sd')).then((session) {
          engine.watchScan(session.id).listen(seen.add);
        });
        async.elapse(const Duration(milliseconds: 250));
        expect(seen.last.stage, ScanStage.filesystem);
        expect(seen.last.foundTotal, greaterThan(0));
        expect(seen.last.status, ScanStatus.running);

        async.elapse(const Duration(seconds: 3));
        expect(seen.last.status, ScanStatus.finished);
        expect(seen.last.foundTotal, 2418);
        expect(seen.last.checked, 2418);
        expect(seen.last.fraction, 1);
        engine.dispose();
      });
    });

    test('a paused scan does not advance until resumed', () {
      fakeAsync((async) {
        final engine = MockEngine(
          tick: const Duration(milliseconds: 100),
          scanTicks: 20,
        );
        late String id;
        ScanProgress? last;
        engine.startScan(const ScanRequest(sourceId: 'sd')).then((session) {
          id = session.id;
          engine.watchScan(id).listen((p) => last = p);
        });
        async.elapse(const Duration(milliseconds: 350));
        engine.pauseScan(id);
        async.flushMicrotasks();
        final paused = last!.bytesDone;
        async.elapse(const Duration(seconds: 1));
        expect(last!.status, ScanStatus.paused);
        expect(last!.bytesDone, paused);

        engine.resumeScan(id);
        async.elapse(const Duration(milliseconds: 250));
        expect(last!.bytesDone, greaterThan(paused));
        engine.dispose();
      });
    });

    test('the restore plan takes intact files only, unless asked', () async {
      final engine = MockEngine();
      const request = RestoreRequest(
        sessionId: 's-sony',
        query: ItemQuery(),
        selection: Selection(),
      );
      final plan = await engine.planRestore(request);
      expect(plan.count, greaterThan(0));
      expect(plan.allIntact, isTrue);
      expect(plan.partialAvailable, greaterThan(0));

      // A partial file the user ticked comes along only with the option.
      final partial = (await engine.items(
        's-sony',
        const ItemQuery(badges: {Badge.partial}),
        offset: 0,
        limit: 1,
      )).items.single;
      final asked = RestoreRequest(
        sessionId: 's-sony',
        query: const ItemQuery(),
        selection: Selection(added: {partial.id}),
        includePartial: true,
      );
      expect((await engine.planRestore(asked)).partialCount, 1);

      await engine.dispose();
    });

    test('a restore reports progress and ends with a summary', () {
      fakeAsync((async) {
        final engine = MockEngine(
          tick: const Duration(milliseconds: 10),
          restoreTicks: 5,
        );
        final seen = <RestoreProgress>[];
        engine
            .restore(
              const RestoreRequest(
                sessionId: 's-skripsi',
                query: ItemQuery(),
                selection: Selection(),
              ),
              '/Volumes/Backup',
            )
            .listen(seen.add);
        async.elapse(const Duration(seconds: 1));
        final summary = seen.last.summary!;
        expect(summary.saved, seen.last.filesTotal);
        expect(summary.verified, summary.saved);
        expect(summary.folder, startsWith('/Volumes/Backup/Ajian '));
        expect(seen.first.filesDone, 0);
        engine.dispose();
      });
    });
  });

  group('isOnSource', () {
    const card = Source(
      id: 'sd',
      kind: SourceKind.sdCard,
      medium: Medium.flash,
      model: 'Card',
      sizeBytes: 1,
      chance: Chance.good,
      mountPoints: ['/Volumes/SONY_A7', 'E:\\'],
    );

    test('refuses the mount point and anything below it', () {
      expect(isOnSource('/Volumes/SONY_A7', card), isTrue);
      expect(isOnSource('/Volumes/SONY_A7/', card), isTrue);
      expect(isOnSource('/Volumes/SONY_A7/Pemulihan/a', card), isTrue);
      expect(isOnSource('E:\\', card), isTrue);
      expect(isOnSource('e:\\Pemulihan', card), isTrue);
      expect(isOnSource('E:/Pemulihan', card), isTrue);
    });

    test('accepts other disks, also with a similar name', () {
      expect(isOnSource('/Volumes/SONY_A7_BACKUP', card), isFalse);
      expect(isOnSource('/Volumes/Backup/SONY_A7', card), isFalse);
      expect(isOnSource('/Volumes/sony_a7', card), isFalse);
      expect(isOnSource('D:\\Pemulihan', card), isFalse);
      expect(isOnSource('', card), isFalse);
    });
  });

  test('the layout tree follows the chosen layout', () {
    String tree(RestoreLayout layout, {bool partial = false}) => layoutTreeText(
      layout: layout,
      sessionFolder: 'Ajian 2026-12-08 Kartu SD Sony A7',
      topFolders: const ['DCIM', 'PRIVATE'],
      hasCarved: true,
      includePartial: partial,
      kinds: const {Kind.photo, Kind.video},
    );
    expect(tree(RestoreLayout.original), contains('├─ DCIM/'));
    expect(tree(RestoreLayout.original), contains('_Tanpa folder/'));
    expect(tree(RestoreLayout.original), isNot(contains('_Sebagian/')));
    expect(tree(RestoreLayout.original, partial: true), contains('_Sebagian/'));
    expect(tree(RestoreLayout.byKindAndDate), contains('Foto/2024-08/'));
    expect(tree(RestoreLayout.byKindAndDate), isNot(contains('Dokumen')));
    expect(tree(RestoreLayout.flat), endsWith('└─ laporan-pemulihan.csv'));
  });
}
