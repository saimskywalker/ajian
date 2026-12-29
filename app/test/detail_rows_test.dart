// What the preview says about a file whose name and dates come from inside
// it: that Ajian built the name, and which clock a date is from.
import 'package:ajian/engine/models.dart';
import 'package:ajian/features/preview/detail_rows.dart';
import 'package:ajian/features/results/item_tile.dart';
import 'package:ajian/l10n/gen/app_localizations.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

final _taken = DateTime.utc(2024, 8, 17, 14, 3, 22);

ItemDetail _photo({int? offsetMinutes}) {
  final taken = Sourced(
    _taken,
    Provenance.content,
    offsetMinutes: offsetMinutes,
  );
  return ItemDetail(
    item: FoundItem(
      id: 1,
      size: 1000,
      kind: Kind.photo,
      state: ItemState.deleted,
      origin: Origin.carved,
      name: const Sourced(
        '2024-08-17 14.03.22 Canon EOS R6.jpg',
        Provenance.derived,
      ),
      modified: taken,
    ),
    checkDepth: CheckDepth.none,
    takenAt: taken,
    device: const Sourced('Canon EOS R6', Provenance.content),
  );
}

Future<void> _show(WidgetTester tester, ItemDetail detail, String language) =>
    tester.pumpWidget(
      ProviderScope(
        child: MaterialApp(
          locale: Locale(language),
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: SingleChildScrollView(child: DetailRows(detail: detail)),
          ),
        ),
      ),
    );

void main() {
  testWidgets('a built name and a photo date say so in both languages', (
    tester,
  ) async {
    for (final (language, texts) in [
      (
        'id',
        [
          'nama buatan Ajian',
          'Diambil',
          'dari foto, zona waktu tidak tercatat',
        ],
      ),
      (
        'en',
        [
          'name built by Ajian',
          'Taken',
          'from the photo, time zone not recorded',
        ],
      ),
    ]) {
      await _show(tester, _photo(), language);
      await tester.pumpAndSettle();
      for (final text in [
        '2024-08-17 14.03.22 Canon EOS R6.jpg',
        'Canon EOS R6',
        ...texts,
      ]) {
        expect(find.text(text), findsOneWidget, reason: '$language: $text');
      }
    }
  });

  testWidgets('a narrow panel with large text keeps value and source whole', (
    tester,
  ) async {
    tester.view
      ..physicalSize = const Size(260, 1600)
      ..devicePixelRatio = 1;
    tester.platformDispatcher.textScaleFactorTestValue = 2;
    addTearDown(tester.view.reset);
    addTearDown(tester.platformDispatcher.clearAllTestValues);
    for (final language in ['id', 'en']) {
      await _show(tester, _photo(), language);
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);
      final value = tester.getRect(find.text('Canon EOS R6'));
      final source = tester.getRect(
        find.text(language == 'id' ? 'dari foto' : 'from the photo'),
      );
      expect(source.top, greaterThanOrEqualTo(value.bottom));
      expect(source.right, lessThanOrEqualTo(260));
    }
  });

  testWidgets('the grid and the list mark a built name, however long', (
    tester,
  ) async {
    Widget app(Widget child) => ProviderScope(
      child: MaterialApp(
        locale: const Locale('en'),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: Align(alignment: Alignment.topLeft, child: child),
        ),
      ),
    );
    FoundItem named(Provenance from) => FoundItem(
      id: 1,
      size: 1000,
      kind: Kind.document,
      state: ItemState.deleted,
      origin: Origin.carved,
      name: Sourced('${'A long title ' * 8}.pdf', from),
    );
    for (final (from, marks) in [
      (Provenance.derived, 1),
      (Provenance.filesystem, 0),
    ]) {
      for (final view in [
        SizedBox(
          width: 170,
          height: 210,
          child: ItemTile(sessionId: 's', item: named(from)),
        ),
        SizedBox(
          width: 700,
          height: 60,
          child: ItemRow(sessionId: 's', item: named(from)),
        ),
      ]) {
        await tester.pumpWidget(app(view));
        await tester.pump();
        final mark = find.bySemanticsLabel(RegExp('name built by Ajian'));
        final icon = find.byIcon(Icons.drive_file_rename_outline);
        expect(icon, findsNWidgets(marks));
        if (marks == 0) continue;
        // Once, not for the mark and again for the line below.
        final said = tester
            .getSemantics(find.text(named(from).name!.value))
            .label;
        expect('name built by Ajian'.allMatches(said), hasLength(1));
        expect(mark, findsOneWidget);
        final box = tester.getRect(find.byWidget(view));
        expect(box.contains(tester.getCenter(icon)), isTrue);
      }
    }
  });

  testWidgets('a recorded offset is shown with the time', (tester) async {
    for (final (minutes, zone) in [
      (420, 'UTC+7'),
      (0, 'UTC'),
      (-210, 'UTC-3:30'),
      (-30, 'UTC-0:30'),
    ]) {
      await _show(tester, _photo(offsetMinutes: minutes), 'en');
      await tester.pumpAndSettle();
      expect(find.text('from the photo, $zone'), findsOneWidget);
    }
  });

  testWidgets('a document was created, not taken', (tester) async {
    await _show(
      tester,
      ItemDetail(
        item: const FoundItem(
          id: 1,
          size: 1000,
          kind: Kind.document,
          state: ItemState.deleted,
          origin: Origin.carved,
        ),
        checkDepth: CheckDepth.none,
        createdAt: Sourced(_taken, Provenance.content, offsetMinutes: 420),
      ),
      'en',
    );
    await tester.pumpAndSettle();
    expect(find.text('Created'), findsOneWidget);
    expect(find.text('from inside the file, UTC+7'), findsOneWidget);
    expect(find.text('Taken'), findsNothing);
    expect(find.text('Name'), findsNothing);
  });
}
