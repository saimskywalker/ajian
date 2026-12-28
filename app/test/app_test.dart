import 'package:ajian/engine/engine.dart';
import 'package:ajian/features/results/item_tile.dart';
import 'package:ajian/util/format.dart';
import 'package:flutter/material.dart' hide Badge;
import 'package:flutter_test/flutter_test.dart';

import 'support.dart';

void main() {
  setUpAll(loadAppFonts);

  testWidgets('the app boots to the source screen', (tester) async {
    await pumpApp(tester);

    expect(find.text('Apa yang ingin kita pulihkan?'), findsOneWidget);
    expect(find.text('SanDisk Extreme 64 GB · exFAT'), findsOneWidget);
    expect(find.text('Peluang baik'), findsNWidgets(3));
    expect(
      find.text('Peluang rendah, cari di snapshot dan Recycle Bin'),
      findsOneWidget,
    );
    expect(find.text('Mulai pindai'), findsOneWidget);
    // Version 2 is shown, marked as coming.
    expect(find.text('Lebur Saketi'), findsOneWidget);
    expect(find.text('Segera'), findsOneWidget);
  });

  testWidgets('starting a scan shows progress, then results', (tester) async {
    await pumpApp(tester);

    await tester.tap(find.text('Mulai pindai'));
    await settle(tester);

    expect(find.text('Memindai Kartu SD Sony A7'), findsOneWidget);
    expect(find.byType(LinearProgressIndicator), findsWidgets);
    expect(find.text('Jeda'), findsOneWidget);

    // Two steps of the scan: the filesystem pass has found files.
    await tester.pump(const Duration(milliseconds: 110));
    await settle(tester);
    expect(find.text('0 file ditemukan'), findsNothing);

    await tester.tap(find.text('Lihat hasil sekarang'));
    await settle(tester, 6);

    expect(find.byType(ItemTile), findsWidgets);
    expect(find.text('Rencana pemulihan'), findsOneWidget);

    // The scan runs to its end and the results stay.
    await tester.pump(const Duration(seconds: 1));
    await settle(tester, 6);
    expect(find.text('Pindai ulang'), findsOneWidget);
    expect(find.byType(ItemTile), findsWidgets);
  });

  testWidgets('filtering by kind changes the count', (tester) async {
    final engine = testEngine();
    await pumpApp(tester, engine: engine);
    await openCameraCard(tester);

    final fmt = Fmt(const Locale('id'));
    final all = await engine.counts('s-sony', const ItemQuery());
    final videos = await engine.counts(
      's-sony',
      const ItemQuery(kinds: {Kind.video}),
    );
    expect(videos.total, greaterThan(0));
    expect(videos.total, lessThan(all.total));
    expect(
      find.text('${fmt.count(all.total)} file ditampilkan'),
      findsOneWidget,
    );

    await tester.tap(find.text('Jenis: semua'));
    await settle(tester);
    await tester.tap(find.textContaining('Video · '));
    await settle(tester, 6);

    expect(
      find.text('${fmt.count(videos.total)} file ditampilkan'),
      findsOneWidget,
    );
    expect(find.text('Jenis: Video'), findsOneWidget);
  });

  testWidgets('the restore plan refuses the source as destination', (
    tester,
  ) async {
    final pickers = FakePickers(folder: '/Volumes/SONY_A7/Pemulihan');
    await pumpApp(tester, pickers: pickers);
    await openCameraCard(tester);

    FilledButton restoreButton() => tester.widget<FilledButton>(
      find.ancestor(
        of: find.textContaining(RegExp(r'^Pulihkan [\d.]+ file')),
        matching: find.byType(FilledButton),
      ),
    );

    await tester.tap(find.text('Pilih folder'));
    await settle(tester);

    expect(
      find.text('Simpan ke disk lain, bukan kartu SD ini.'),
      findsOneWidget,
    );
    expect(restoreButton().onPressed, isNull);

    // Another disk is accepted.
    pickers.folder = '/Volumes/Backup/Pemulihan';
    await tester.tap(find.text('Ganti'));
    await settle(tester);

    expect(find.text('Simpan ke disk lain, bukan kartu SD ini.'), findsNothing);
    expect(find.text('/Volumes/Backup/Pemulihan'), findsOneWidget);
    expect(restoreButton().onPressed, isNotNull);
  });

  testWidgets('switching language changes visible text', (tester) async {
    await pumpApp(tester);
    expect(find.text('Pindai baru'), findsOneWidget);

    await tester.tap(find.byTooltip('Pengaturan'));
    await settle(tester);
    await tester.tap(find.text('English'));
    await settle(tester);

    expect(find.text('Settings'), findsOneWidget);
    expect(find.text('New scan'), findsOneWidget);
    expect(find.text('Pindai baru'), findsNothing);
  });

  testWidgets('a preview shows where each detail comes from', (tester) async {
    await pumpApp(tester);
    await openCameraCard(tester);

    await tester.tap(find.text('DSC09001.JPG'));
    await settle(tester, 6);

    expect(find.text('Folder asli'), findsWidgets);
    expect(find.text('DCIM/100MSDCF'), findsOneWidget);
    expect(find.text('Tidak tercatat'), findsOneWidget);
  });
}
