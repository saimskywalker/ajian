// Lebur Saketi on an eraser that touches nothing: what each step shows, and
// that only the typed phrase and the button lead to an erase.
import 'dart:ui';

import 'package:ajian/engine/eraser.dart';
import 'package:ajian/features/lebur_saketi/erase_confirm.dart';
import 'package:ajian/features/lebur_saketi/erase_controller.dart';
import 'package:ajian/l10n/gen/app_localizations.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

import 'erase_support.dart';
import 'support.dart';

const _countdown = Duration(seconds: EraseConfirm.countdown);

Future<void> _toReview(
  WidgetTester tester,
  FakeEraser eraser,
  AppLocalizations l,
) async {
  await press(tester, l.lsAddFiles);
  await press(tester, l.lsCheck);
  eraser.finishPlan();
  await nextPoll(tester);
}

Future<void> _toConfirm(
  WidgetTester tester,
  FakeEraser eraser,
  AppLocalizations l,
) async {
  await _toReview(tester, eraser, l);
  await press(tester, l.lsContinue);
}

Future<void> _start(
  WidgetTester tester,
  FakeEraser eraser,
  AppLocalizations l,
) async {
  await _toConfirm(tester, eraser, l);
  await tester.enterText(find.byType(TextField), phrase);
  await settle(tester);
  await press(tester, l.lsErase('2'));
  await tester.pump(_countdown);
  await nextPoll(tester);
}

EraseStep _step(WidgetTester tester) =>
    containerOf(tester).read(eraseProvider).step;

void main() {
  setUpAll(loadAppFonts);
  final id = lookupAppLocalizations(const Locale('id'));

  for (final (locale, size, scale) in [
    (const Locale('id'), const Size(1440, 900), 1.0),
    (const Locale('en'), const Size(1440, 900), 1.0),
    (const Locale('id'), const Size(1024, 700), 2.0),
    (const Locale('en'), const Size(800, 600), 2.0),
  ]) {
    final l = lookupAppLocalizations(locale);
    final size_ = '${size.width.round()} by ${size.height.round()}';
    testWidgets('every step, in $locale, $size_, text at $scale', (
      tester,
    ) async {
      final semantics = tester.ensureSemantics();
      final eraser = FakeEraser(
        result: const EraseResult(mayRemain: 1, kept: 1, contentsLost: 1),
      );
      eraser.pages[ErasePart.kept] = const [
        EraseEntry(
          path: '/t/b.txt',
          kind: EraseKind.file,
          size: 2000000,
          outcome: 'kept',
          why: EraseReason('io', detail: 'disk full'),
          contentsLost: true,
          leftAs: '/t/0123',
        ),
      ];
      await pumpErase(
        tester,
        eraser,
        locale: locale,
        size: size,
        textScale: scale,
      );
      expect(find.text(l.lsLead), findsOneWidget);
      expect(find.text(l.lsNothingChosen), findsOneWidget);

      await press(tester, l.lsAddFiles);
      await press(tester, l.lsAddFolder);
      expect(find.text('/t/folder'), findsOneWidget);
      final remove = find.byTooltip(l.lsRemove('/t/folder'));
      await tester.ensureVisible(remove);
      await tester.tap(remove);
      await settle(tester);
      expect(find.text('/t/folder'), findsNothing);

      await press(tester, l.lsCheck);
      expect(find.text(l.lsPlanning), findsOneWidget);
      expect(eraser.planned.single, ['/t/a.txt', '/t/b.txt']);

      eraser.finishPlan();
      await nextPoll(tester);
      expect(find.text(l.lsPlanSum('2', '3 MB')), findsOneWidget);
      expect(find.text('/t/a.txt'), findsOneWidget);
      expect(find.text(l.lsSkippedTitle('1')), findsOneWidget);
      expect(find.text(l.lsWhyHardLinked('3')), findsOneWidget);
      expect(
        find.text(l.lsDoubt('2', l.lsRemainDriveMayKeepOldBlocks)),
        findsOneWidget,
      );
      expect(find.text(l.lsOutside), findsOneWidget);

      await press(tester, l.lsContinue);
      expect(find.text(l.lsConfirmBody('2', '3 MB')), findsOneWidget);
      await tester.enterText(find.byType(TextField), phrase);
      await settle(tester);
      await press(tester, l.lsErase('2'));
      expect(find.text(l.lsCountdown('5')), findsOneWidget);
      expect(eraser.confirmations, isEmpty);
      await tester.pump(_countdown);
      await settle(tester);
      expect(eraser.confirmations, [phrase]);

      eraser.progress(1, 1500000);
      await nextPoll(tester);
      expect(find.text(l.lsErasing), findsOneWidget);
      final half = locale.languageCode == 'id' ? '1,5 MB' : '1.5 MB';
      expect(
        find.text(l.lsProgress('1', '2', l.scanBytes(half, '3 MB'))),
        findsOneWidget,
      );
      expect(
        tester.getSemantics(find.bySemanticsLabel(l.lsProgressLabel)).value,
        '50%',
      );
      expect(find.text(l.lsRunningTag), findsOneWidget);
      await press(tester, l.stop);
      expect(eraser.stops, 1);
      await nextPoll(tester);
      expect(find.text(l.lsStopping), findsOneWidget);

      eraser.finish();
      await nextPoll(tester);
      expect(find.text(l.lsResultSome), findsOneWidget);
      expect(find.text(l.lsSumMayRemain('1')), findsOneWidget);
      expect(find.text(l.lsSumLost('1')), findsOneWidget);
      expect(find.text(l.lsNoProof), findsOneWidget);
      expect(find.text(l.lsWhyIo('disk full')), findsOneWidget);
      expect(find.text(l.lsLeftAs('/t/0123')), findsOneWidget);
      expect(find.text(l.lsRemainCopyOnWrite), findsOneWidget);
      // Nothing claims that the contents are surely gone.
      expect(find.text(l.lsSumOverwritten('1')), findsNothing);

      await press(tester, l.lsAgain);
      expect(find.text(l.lsNothingChosen), findsOneWidget);
      expect(eraser.closed, [1]);
      semantics.dispose();
    });
  }

  testWidgets('without the phrase nothing is erased', (tester) async {
    final eraser = FakeEraser();
    await pumpErase(tester, eraser);
    await _toConfirm(tester, eraser, id);

    FilledButton button() =>
        tester.widget(find.widgetWithText(FilledButton, id.lsErase('2')));
    for (final typed in ['', 'LEBUR', phrase.toLowerCase(), '$phrase ']) {
      await tester.enterText(find.byType(TextField), typed);
      await settle(tester);
      expect(button().onPressed, isNull, reason: '"$typed"');
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.testTextInput.receiveAction(TextInputAction.done);
    }
    // With the right phrase, Enter in the field still does nothing.
    await tester.enterText(find.byType(TextField), phrase);
    await settle(tester);
    expect(button().onPressed, isNotNull);
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump(_countdown * 2);
    expect(eraser.confirmations, isEmpty);
    expect(_step(tester), EraseStep.confirm);
  });

  testWidgets('a double click or a held Enter does not get past a step', (
    tester,
  ) async {
    final eraser = FakeEraser();
    await pumpErase(tester, eraser);
    await _toReview(tester, eraser, id);
    // Enter for the step before finds no button here.
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await settle(tester);
    expect(_step(tester), EraseStep.review);

    final on = tester.getCenter(find.text(id.lsContinue));
    await tester.tapAt(on);
    await tester.tapAt(on);
    await settle(tester);
    await tester.tapAt(on);
    await tester.pump(_countdown * 2);
    expect(eraser.confirmations, isEmpty);

    // The second click on the button itself starts nothing twice, and
    // Enter then cancels.
    await tester.enterText(find.byType(TextField), phrase);
    await settle(tester);
    final erase = tester.getCenter(find.text(id.lsErase('2')));
    await tester.tapAt(erase);
    await tester.tapAt(erase);
    await settle(tester);
    expect(find.text(id.lsCountdown('5')), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump(_countdown * 2);
    expect(eraser.confirmations, isEmpty);
    expect(find.text(id.back), findsOneWidget);

    await tester.tapAt(erase);
    await tester.pump(_countdown);
    await tester.pump(_countdown);
    expect(eraser.confirmations, [phrase]);
  });

  testWidgets('leaving the page ends the countdown', (tester) async {
    final eraser = FakeEraser();
    await pumpErase(tester, eraser);
    await _toConfirm(tester, eraser, id);
    await tester.enterText(find.byType(TextField), phrase);
    await settle(tester);
    await press(tester, id.lsErase('2'));
    await press(tester, id.navGuide);
    await tester.pump(_countdown * 2);
    expect(eraser.confirmations, isEmpty);

    // Back on the page, the phrase has to be typed again.
    await press(tester, 'Lebur Saketi');
    expect(_step(tester), EraseStep.confirm);
    expect(find.widgetWithText(TextField, phrase), findsNothing);
  });

  testWidgets('a refusal and a failed start go back to the confirmation', (
    tester,
  ) async {
    final eraser = FakeEraser()..startError = 'no thread';
    await pumpErase(tester, eraser);
    await _start(tester, eraser, id);
    expect(find.text(id.lsStartFailed('no thread')), findsOneWidget);

    eraser.startError = null;
    final control = containerOf(tester).read(eraseProvider.notifier);
    await control.erase('wrong');
    await settle(tester);
    expect(find.text(id.lsRefused), findsOneWidget);
    expect(_step(tester), EraseStep.confirm);
  });

  testWidgets('an empty plan leads nowhere', (tester) async {
    final eraser = FakeEraser(
      plan: const ErasePlan(
        items: 0,
        files: 0,
        folders: 0,
        links: 0,
        bytes: 0,
        skipped: 1,
        warnings: [],
        phrase: 'LEBUR 0 000000',
      ),
    );
    await pumpErase(tester, eraser);
    await _toReview(tester, eraser, id);
    expect(find.text(id.lsPlanEmpty), findsOneWidget);
    expect(find.text(id.lsContinue), findsNothing);
    containerOf(tester).read(eraseProvider.notifier).toConfirm();
    expect(_step(tester), EraseStep.review);
    await press(tester, id.lsChangeChoice);
    expect(find.text('/t/a.txt'), findsOneWidget);
    expect(eraser.closed, [1]);
  });

  testWidgets('a check can be cancelled', (tester) async {
    final eraser = FakeEraser();
    await pumpErase(tester, eraser);
    await press(tester, id.lsAddFiles);
    await press(tester, id.lsCheck);
    await press(tester, id.cancel);
    eraser.finishPlan();
    await nextPoll(tester);
    expect(_step(tester), EraseStep.choose);
    expect(eraser.closed, [1]);
  });

  testWidgets('a failure never sounds better than it is', (tester) async {
    final eraser = FakeEraser();
    await pumpErase(tester, eraser);
    await _start(tester, eraser, id);
    eraser.fail(const EraseFailure('erasing'));
    await nextPoll(tester);
    expect(find.text(id.lsFailErasing), findsOneWidget);
  });

  testWidgets('a long list comes in pages', (tester) async {
    final eraser = FakeEraser(
      plan: const ErasePlan(
        items: 150,
        files: 150,
        folders: 0,
        links: 0,
        bytes: 150,
        skipped: 0,
        warnings: [],
        phrase: phrase,
      ),
    );
    eraser.pages[ErasePart.planned] = [
      for (var i = 0; i < 150; i++)
        EraseEntry(path: '/t/$i', kind: EraseKind.file, size: 1),
    ];
    await pumpErase(tester, eraser);
    await _toReview(tester, eraser, id);
    expect(find.text('/t/99'), findsOneWidget);
    expect(find.text('/t/100'), findsNothing);
    await press(tester, id.lsShowMore('50'));
    expect(find.text('/t/149'), findsOneWidget);
    expect(find.text(id.lsShowMore('0')), findsNothing);
  });

  testWidgets('closing the window during an erase asks first', (tester) async {
    final eraser = FakeEraser();
    await pumpErase(tester, eraser);
    Future<AppExitResponse> close() => tester.binding.handleRequestAppExit();
    expect(await close(), AppExitResponse.exit);

    await _start(tester, eraser, id);
    // Also from another page.
    await press(tester, id.navGuide);
    expect(await close(), AppExitResponse.cancel);
    expect(await close(), AppExitResponse.cancel);
    await settle(tester);
    expect(find.text(id.lsCloseBody), findsOneWidget);
    // A stray Enter keeps erasing.
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(find.text(id.lsCloseBody), findsNothing);
    expect(eraser.stops, 0);

    expect(await close(), AppExitResponse.cancel);
    await tester.pumpAndSettle();
    await press(tester, id.lsCloseStop);
    expect(eraser.stops, 1);
    eraser
      ..result = const EraseResult(mayRemain: 1, kept: 1, stopped: true)
      ..finish();
    await nextPoll(tester);
    expect(find.text(id.lsResultStopped), findsOneWidget);
    expect(await close(), AppExitResponse.exit);
  });

  testWidgets('a missing engine offers no erase', (tester) async {
    await pumpErase(tester, null);
    expect(find.text(id.lsNoEngine), findsOneWidget);
    expect(find.text(id.lsAddFiles), findsNothing);
  });

  testWidgets('the demo offers no erase', (tester) async {
    await pumpApp(tester);
    await tester.tap(find.text('Lebur Saketi'));
    await settle(tester);
    expect(find.text(id.lsDemo), findsOneWidget);
  });
}
