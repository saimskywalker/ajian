// What the preview says about a file whose name and dates come from inside
// it: that Ajian built the name, and which clock a date is from.
import 'package:ajian/engine/models.dart';
import 'package:ajian/features/preview/detail_rows.dart';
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
        ['nama dibuat', 'Diambil', 'dari foto, zona waktu tidak tercatat'],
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
