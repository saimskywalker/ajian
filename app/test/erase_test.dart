// Lebur Saketi on an eraser that touches nothing: what each step shows, and
// that only the typed phrase and the button lead to an erase.
import 'dart:async';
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

class _BrokenPicker extends FakeErasePicker {
  const _BrokenPicker();

  @override
  Future<List<String>> pickFiles() async => throw StateError('no dialog');
}

EraseStep _step(WidgetTester tester) =>
    containerOf(tester).read(eraseProvider).step;

/// Closing gives the warning. The person waits.
Future<void> _expectWarning(WidgetTester tester, AppLocalizations l) async {
  expect(await tester.binding.handleRequestAppExit(), AppExitResponse.cancel);
  await tester.pumpAndSettle();
  expect(find.text(l.lsLeaveBody), findsOneWidget);
  await tester.tap(find.text(l.lsLeaveWait));
  await tester.pumpAndSettle();
}

/// Asks the app before an exit, as the systems do, and then does not end it.
class _ExitBinding extends AutomatedTestWidgetsFlutterBinding {
  final List<AppExitResponse> answers = [];
  AppExitResponse Function(AppExitResponse answer)? after;

  @override
  Future<AppExitResponse> exitApplication(
    AppExitType exitType, [
    int exitCode = 0,
  ]) async {
    final answer = await handleRequestAppExit();
    answers.add(answer);
    return after?.call(answer) ?? answer;
  }
}

final _exit = _ExitBinding();

typedef _Happening = Future<void> Function(WidgetTester tester);

void _lifecycle(WidgetTester tester, AppLifecycleState state) =>
    tester.binding.handleAppLifecycleStateChanged(state);

/// Fails when the app is asked whether it may end.
class _NoAnswer with WidgetsBindingObserver {
  @override
  Future<AppExitResponse> didRequestAppExit() async => throw StateError('no');
}

void main() {
  // Before anything else sets up another one.
  _exit;
  setUp(() {
    _exit.answers.clear();
    _exit.after = null;
  });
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
      // In the summary, and above their list.
      expect(find.text(l.lsSkippedTitle('1')), findsNWidgets(2));
      expect(
        tester.getTopLeft(find.text('/t/b.txt')).dy,
        lessThan(tester.getTopLeft(find.text('/t/twin')).dy),
      );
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
      expect(find.text(l.lsResultSome('2')), findsOneWidget);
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
    // Not only the engine's own failures.
    final eraser = FakeEraser()..startError = StateError('no isolate');
    await pumpErase(tester, eraser);
    await _start(tester, eraser, id);
    expect(find.text(id.lsStartFailed), findsOneWidget);
    expect(_step(tester), EraseStep.confirm);

    eraser.startError = null;
    final control = containerOf(tester).read(eraseProvider.notifier);
    await control.erase('wrong');
    await settle(tester);
    expect(find.text(id.lsRefused), findsOneWidget);
    expect(_step(tester), EraseStep.confirm);
  });

  testWidgets('an erase that began in spite of an error is followed', (
    tester,
  ) async {
    final eraser = FakeEraser()
      ..startError = StateError('answer lost')
      ..began = true;
    await pumpErase(tester, eraser);
    await _start(tester, eraser, id);
    expect(_step(tester), EraseStep.erasing);
    expect(find.text(id.lsStartFailed), findsNothing);
    eraser.finish();
    await nextPoll(tester);
    expect(_step(tester), EraseStep.result);
  });

  testWidgets('an engine that no longer answers does not block closing', (
    tester,
  ) async {
    final eraser = FakeEraser();
    await pumpErase(tester, eraser);
    await _start(tester, eraser, id);
    eraser.pollError = const FormatException('garbage');
    await nextPoll(tester);
    // Once is not enough to give up.
    expect(_step(tester), EraseStep.erasing);
    for (var i = 0; i < 5; i++) {
      await nextPoll(tester);
    }
    expect(find.text(id.lsFailUnanswered), findsOneWidget);
    expect(eraser.stops, 1);
    expect(eraser.closed, [1]);

    // It may still be ending: a warning, and then the person decides.
    Future<AppExitResponse> close() => tester.binding.handleRequestAppExit();
    expect(await close(), AppExitResponse.cancel);
    await tester.pumpAndSettle();
    expect(find.text(id.lsLeaveBody), findsOneWidget);
    await tester.tap(find.text(id.lsLeaveWait));
    await tester.pumpAndSettle();
    expect(await close(), AppExitResponse.cancel);
    await tester.pumpAndSettle();
    await tester.tap(find.text(id.lsLeaveAnyway));
    await tester.pumpAndSettle();
    expect(_exit.answers, [AppExitResponse.exit]);
  });

  testWidgets('the warning stays after a lost erase', (tester) async {
    final eraser = FakeEraser();
    await pumpErase(tester, eraser);
    await _start(tester, eraser, id);
    eraser.pollError = StateError('gone');
    await tester.pump(const Duration(seconds: 2));
    await settle(tester);
    eraser.pollError = null;
    await press(tester, id.lsChangeChoice);
    await _expectWarning(tester, id);
    await press(tester, id.lsClear);
    expect(find.text(id.lsNothingChosen), findsOneWidget);
    await _expectWarning(tester, id);
  });

  for (final (what, ends, happen) in <(String, bool, _Happening)>[
    (
      'a dialog that opens and closes between two ticks',
      true,
      (tester) async {
        final context = tester.element(find.byType(TextField));
        unawaited(
          showDialog<void>(
            context: context,
            builder: (_) => const Text('dialog'),
          ),
        );
        await tester.pump();
        Navigator.of(context, rootNavigator: true).pop();
        await tester.pump();
      },
    ),
    (
      'a hidden window',
      true,
      (tester) async {
        // In the order in which the systems tell it.
        for (final state in const [
          AppLifecycleState.inactive,
          AppLifecycleState.hidden,
          AppLifecycleState.inactive,
          AppLifecycleState.resumed,
        ]) {
          _lifecycle(tester, state);
        }
        await tester.pump();
      },
    ),
    (
      'a request to close',
      true,
      (tester) async {
        final answer = await tester.binding.handleRequestAppExit();
        expect(answer, AppExitResponse.exit);
        await tester.pump();
      },
    ),
    (
      'a request to close that ends in an error',
      true,
      (tester) async {
        await expectLater(
          tester.binding.handleRequestAppExit(),
          throwsStateError,
        );
        await tester.pump();
      },
    ),
    (
      'a window without the focus',
      false,
      (tester) async {
        _lifecycle(tester, AppLifecycleState.inactive);
        await tester.pump();
        _lifecycle(tester, AppLifecycleState.resumed);
      },
    ),
  ]) {
    testWidgets('$what ${ends ? 'ends' : 'does not end'} the countdown', (
      tester,
    ) async {
      final eraser = FakeEraser();
      await pumpErase(tester, eraser);
      if (what.endsWith('error')) {
        // Asked before the page that counts, which is not there yet.
        final broken = _NoAnswer();
        tester.binding.addObserver(broken);
        addTearDown(() => tester.binding.removeObserver(broken));
      }
      await _toConfirm(tester, eraser, id);
      await tester.enterText(find.byType(TextField), phrase);
      await settle(tester);
      await press(tester, id.lsErase('2'));
      expect(find.text(id.lsCountdownEnded), findsNothing);
      await happen(tester);
      expect(
        find.text(id.lsCountdownEnded),
        ends ? findsOneWidget : findsNothing,
      );
      await tester.pump(_countdown);
      await settle(tester);
      expect(eraser.confirmations, hasLength(ends ? 0 : 1));
      if (!ends) return;
      await press(tester, id.lsErase('2'));
      expect(find.text(id.lsCountdownEnded), findsNothing);
      await tester.pump(_countdown);
      await nextPoll(tester);
      expect(eraser.confirmations, hasLength(1));
    });
  }

  testWidgets('no countdown runs on behind the warning', (tester) async {
    final eraser = FakeEraser();
    await pumpErase(tester, eraser);
    await _start(tester, eraser, id);
    eraser.pollError = StateError('gone');
    await tester.pump(const Duration(seconds: 2));
    await settle(tester);
    eraser.pollError = null;
    await press(tester, id.lsChangeChoice);
    await press(tester, id.lsClear);
    await _toConfirm(tester, eraser, id);
    await tester.enterText(find.byType(TextField), phrase);
    await settle(tester);
    final asked = eraser.confirmations.length;
    await press(tester, id.lsErase('2'));
    await tester.binding.handleRequestAppExit();
    await settle(tester);
    expect(find.text(id.lsLeaveBody), findsOneWidget);
    await tester.pump(_countdown);
    await tester.pump(_countdown);
    expect(eraser.confirmations, hasLength(asked));
    await tester.tap(find.text(id.lsLeaveWait));
    await tester.pumpAndSettle();
    // It stays ended until the person starts it again.
    await tester.pump(_countdown);
    await settle(tester);
    expect(eraser.confirmations, hasLength(asked));
    expect(_step(tester), EraseStep.confirm);
    await press(tester, id.lsErase('2'));
    await tester.pump(_countdown);
    await nextPoll(tester);
    expect(eraser.confirmations, hasLength(asked + 1));
  });

  testWidgets('an erase that does not stop can be left', (tester) async {
    final eraser = FakeEraser();
    await pumpErase(tester, eraser);
    await _start(tester, eraser, id);
    // Without a stop, time alone changes nothing.
    await tester.pump(const Duration(seconds: 20));
    await tester.binding.handleRequestAppExit();
    await tester.pumpAndSettle();
    await tester.tap(find.text(id.lsCloseStop));
    // A stop that has just been asked for may still come.
    await tester.pump(const Duration(seconds: 1));
    await tester.binding.handleRequestAppExit();
    await tester.pumpAndSettle();
    expect(find.text(id.lsLeaveBody), findsNothing);
    await tester.tap(find.text(id.lsCloseKeep));
    await tester.pumpAndSettle();

    await tester.pump(const Duration(seconds: 6));
    await _expectWarning(tester, id);
    expect(_exit.answers, isEmpty);
    await tester.binding.handleRequestAppExit();
    await tester.pumpAndSettle();
    await tester.tap(find.text(id.lsLeaveAnyway));
    await tester.pumpAndSettle();
    expect(_exit.answers, [AppExitResponse.exit]);
    expect(_step(tester), EraseStep.erasing);
  });

  testWidgets('the warning goes when the erase stops after all', (
    tester,
  ) async {
    final eraser = FakeEraser();
    await pumpErase(tester, eraser);
    await _start(tester, eraser, id);
    await press(tester, id.stop);
    await tester.pump(const Duration(seconds: 6));
    await tester.binding.handleRequestAppExit();
    await tester.pumpAndSettle();
    expect(find.text(id.lsLeaveBody), findsOneWidget);
    eraser.finish();
    await nextPoll(tester);
    await tester.pumpAndSettle();
    expect(find.text(id.lsLeaveBody), findsNothing);
    expect(_step(tester), EraseStep.result);
    expect(await tester.binding.handleRequestAppExit(), AppExitResponse.exit);
  });

  for (final (how, after) in [
    ('fails', (AppExitResponse _) => throw StateError('no exit')),
    ('is refused', (AppExitResponse _) => AppExitResponse.cancel),
    ('does not end the app', (AppExitResponse answer) => answer),
  ]) {
    testWidgets('leave for one erase is no leave for the next: exit $how', (
      tester,
    ) async {
      final eraser = FakeEraser();
      await pumpErase(tester, eraser);
      await _start(tester, eraser, id);
      eraser.pollError = StateError('gone');
      await tester.pump(const Duration(seconds: 2));
      await settle(tester);
      _exit.after = after;
      await tester.binding.handleRequestAppExit();
      await tester.pumpAndSettle();
      await tester.tap(find.text(id.lsLeaveAnyway));
      await tester.pumpAndSettle();
      expect(_exit.answers, [AppExitResponse.exit]);

      eraser.pollError = null;
      await press(tester, id.lsChangeChoice);
      await press(tester, id.lsClear);
      await _start(tester, eraser, id);
      expect(_step(tester), EraseStep.erasing);
      expect(
        await tester.binding.handleRequestAppExit(),
        AppExitResponse.cancel,
      );
      await tester.pumpAndSettle();
      expect(find.text(id.lsCloseBody), findsOneWidget);
    });
  }

  testWidgets('a check that does not start says so and can be repeated', (
    tester,
  ) async {
    final eraser = FakeEraser()..planError = StateError('no isolate');
    await pumpErase(tester, eraser);
    await press(tester, id.lsAddFiles);
    await press(tester, id.lsCheck);
    expect(find.text(id.lsCheckFailed), findsOneWidget);
    expect(find.text('/t/a.txt'), findsOneWidget);
    eraser.planError = null;
    await press(tester, id.lsCheck);
    expect(_step(tester), EraseStep.planning);
    expect(find.text(id.lsCheckFailed), findsNothing);
  });

  testWidgets('nobody goes on before the list was on screen', (tester) async {
    final eraser = FakeEraser()..pageError = StateError('no isolate');
    await pumpErase(tester, eraser);
    await _toReview(tester, eraser, id);
    FilledButton button() =>
        tester.widget(find.widgetWithText(FilledButton, id.lsContinue));
    expect(button().onPressed, isNull);
    // The list of what is left alone fails too.
    expect(find.text(id.lsListFailed), findsNWidgets(2));
    containerOf(tester).read(eraseProvider.notifier).toConfirm();
    expect(_step(tester), EraseStep.review);

    eraser.pageError = null;
    final retry = find.text(id.lsRetry).first;
    await tester.ensureVisible(retry);
    await tester.tap(retry);
    await settle(tester);
    expect(find.text('/t/a.txt'), findsOneWidget);
    expect(button().onPressed, isNotNull);
  });

  testWidgets('a very large choice stays light and readable', (tester) async {
    final eraser = FakeEraser();
    await pumpErase(
      tester,
      eraser,
      picker: FakeErasePicker([
        '/t/a\u200bb',
        for (var i = 1; i < 20000; i++) '/t/$i',
      ]),
    );
    await press(tester, id.lsAddFiles);
    expect(find.text(id.lsChosenCount('20.000')), findsOneWidget);
    expect(find.text('/t/a<zero width>b'), findsOneWidget);
    expect(find.text('/t/99'), findsOneWidget);
    expect(find.text('/t/100'), findsNothing);
    expect(find.text(id.lsChosenMore('19.900')), findsOneWidget);
    // The button takes away the real path, not the one on screen.
    await tester.tap(find.byTooltip(id.lsRemove('/t/a<zero width>b')));
    await settle(tester);
    expect(find.text('/t/100'), findsOneWidget);
    await press(tester, id.lsCheck);
    expect(eraser.planned.single, hasLength(19999));
    await press(tester, id.cancel);
    await press(tester, id.lsClear);
    expect(find.text(id.lsNothingChosen), findsOneWidget);
  });

  testWidgets('a stop before anything changed says so', (tester) async {
    final eraser = FakeEraser(
      result: const EraseResult(kept: 2, stopped: true, untouched: true),
    );
    await pumpErase(tester, eraser);
    await _start(tester, eraser, id);
    await press(tester, id.stop);
    eraser.finish();
    await nextPoll(tester);
    expect(find.text(id.lsResultUntouched), findsOneWidget);
    expect(find.text(id.lsNoProof), findsNothing);
  });

  testWidgets('nothing erased without a stop has a heading of its own', (
    tester,
  ) async {
    final eraser = FakeEraser(
      result: const EraseResult(kept: 2, untouched: true),
    );
    await pumpErase(tester, eraser);
    await _start(tester, eraser, id);
    eraser.finish();
    await nextPoll(tester);
    expect(find.text(id.lsResultNothing('3')), findsOneWidget);
    expect(find.text(id.lsNoProof), findsNothing);
  });

  testWidgets('the reasons of the system go to the log', (tester) async {
    final log = <String?>[];
    final before = debugPrint;
    debugPrint = (text, {wrapWidth}) => log.add(text);
    try {
      final eraser = FakeEraser();
      await pumpErase(tester, eraser, picker: const _BrokenPicker());
      await press(tester, id.lsAddFiles);
      expect(find.text(id.lsPickFailed), findsOneWidget);
      expect(log.single, contains('no dialog'));

      await press(tester, id.lsAddFolder);
      await press(tester, id.lsCheck);
      eraser.fail(
        const EraseFailure(
          'unprotected',
          path: '/t/app',
          detail: 'os error 13',
        ),
      );
      await nextPoll(tester);
      expect(find.text(id.lsFailUnprotected('/t/app')), findsOneWidget);
      expect(find.textContaining('os error 13'), findsNothing);
      expect(log.last, contains('os error 13'));
    } finally {
      debugPrint = before;
    }
  });

  testWidgets('macOS learns when to ask, and in which language', (
    tester,
  ) async {
    final sent = <MethodCall>[];
    const channel = MethodChannel('ajian/exit');
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(channel, (call) async {
      sent.add(call);
      return null;
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    await pumpErase(tester, FakeEraser(), locale: const Locale('en'));
    final en = lookupAppLocalizations(const Locale('en'));
    expect(sent.last.method, 'ready');
    expect(sent.last.arguments, {
      'title': en.quitTitle,
      'body': en.quitBody,
      'wait': en.quitWait,
      'quit': en.quitAnyway,
    });
  });

  testWidgets('something left out of the plan is not "finished"', (
    tester,
  ) async {
    final eraser = FakeEraser();
    await pumpErase(tester, eraser);
    await _start(tester, eraser, id);
    eraser.finish();
    await nextPoll(tester);
    expect(find.text(id.lsResultSome('1')), findsOneWidget);
    expect(find.text(id.lsResultAll), findsNothing);
  });

  testWidgets('the keyboard alone, and a key that repeats', (tester) async {
    final eraser = FakeEraser();
    await pumpErase(tester, eraser);
    await _toReview(tester, eraser, id);

    /// Presses Tab until the button named [label] has the focus.
    Future<void> tabTo(String label) async {
      for (var i = 0; i < 30; i++) {
        final button = FocusManager.instance.primaryFocus!.context!
            .findAncestorWidgetOfExactType<FilledButton>();
        final child = button?.child;
        if (child is Text && child.data == label) return;
        await tester.sendKeyEvent(LogicalKeyboardKey.tab);
        await settle(tester);
      }
      fail('$label cannot be reached');
    }

    Future<void> hold() async {
      await tester.sendKeyDownEvent(LogicalKeyboardKey.enter);
      await settle(tester);
      for (var i = 0; i < 5; i++) {
        await tester.sendKeyRepeatEvent(LogicalKeyboardKey.enter);
        await settle(tester);
      }
      await tester.sendKeyUpEvent(LogicalKeyboardKey.enter);
      await settle(tester);
    }

    await tabTo(id.lsContinue);
    await hold();
    expect(_step(tester), EraseStep.confirm);
    // The field has the focus without a click.
    final field = tester.widget<TextField>(find.byType(TextField));
    expect(field.focusNode!.hasFocus, isTrue);
    await tester.enterText(find.byType(TextField), phrase);
    await settle(tester);
    await tabTo(id.lsErase('2'));
    await hold();
    await tester.pump(_countdown * 2);
    expect(eraser.confirmations, isEmpty);
  });

  testWidgets('the question about closing goes when the erase ends', (
    tester,
  ) async {
    final eraser = FakeEraser();
    await pumpErase(tester, eraser);
    await _start(tester, eraser, id);
    await tester.binding.handleRequestAppExit();
    await tester.pumpAndSettle();
    // Progress leaves the focus in the dialog.
    eraser.progress(1, 1000000);
    await nextPoll(tester);
    final focus = FocusManager.instance.primaryFocus!.context!;
    expect(focus.findAncestorWidgetOfExactType<AlertDialog>(), isNotNull);
    eraser.finish();
    await nextPoll(tester);
    await tester.pumpAndSettle();
    expect(find.text(id.lsCloseBody), findsNothing);
    expect(_step(tester), EraseStep.result);
    expect(eraser.stops, 0);
    // The keyboard goes on in the page.
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await settle(tester);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await settle(tester);
    expect(_step(tester), EraseStep.choose);
  });

  testWidgets('a plan that answers after Cancel is dropped', (tester) async {
    final late = Completer<void>();
    final eraser = FakeEraser()..answer = late;
    await pumpErase(tester, eraser);
    await press(tester, id.lsAddFiles);
    await press(tester, id.lsCheck);
    await press(tester, id.cancel);
    // A second check is under way when the first one answers.
    eraser.answer = null;
    await press(tester, id.lsCheck);
    late.complete();
    await settle(tester);
    expect(eraser.closed, [1]);
    expect(containerOf(tester).read(eraseProvider).job, 2);
    eraser.finishPlan();
    await nextPoll(tester);
    expect(_step(tester), EraseStep.review);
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
