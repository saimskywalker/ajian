// Rawa Rontek on a repairer that touches nothing: what each step shows, that
// every word of the engine arrives, and that no repair gets lost.
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:ui';

import 'package:ajian/engine/eraser.dart';
import 'package:ajian/engine/repairer.dart';
import 'package:ajian/engine/rust_repairer.dart';
import 'package:ajian/features/lebur_saketi/erase_controller.dart';
import 'package:ajian/features/rawa_rontek/repair_controller.dart';
import 'package:ajian/features/rawa_rontek/repair_place.dart';
import 'package:ajian/l10n/gen/app_localizations.dart';
import 'package:desktop_drop/desktop_drop.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

import 'erase_support.dart' show FakeEraser;
import 'repair_support.dart';
import 'support.dart';

/// Every doubt of the engine, with its text.
Map<String, String> _guesses(AppLocalizations l) => {
  'constant_frame_rate': l.rrGuessConstantFrameRate,
  'average_frame_rate': l.rrGuessAverageFrameRate,
  'frame_rate_from_sound': l.rrGuessFrameRateFromSound,
  'settings_not_confirmed': l.rrGuessSettingsNotConfirmed,
  'settings_disputed': l.rrGuessSettingsDisputed,
  'display_order': l.rrGuessDisplayOrder,
  'no_keyframe': l.rrGuessNoKeyframe,
  'rotation': l.rrGuessRotation,
  'other_tracks_left_out': l.rrGuessOtherTracksLeftOut,
  'sound_may_drift': l.rrGuessSoundMayDrift,
  'unusual_gaps': l.rrGuessUnusualGaps,
  'reference_uneven': l.rrGuessReferenceUneven,
  'sound_start': l.rrGuessSoundStart,
  'reference_not_used': l.rrGuessReferenceNotUsed,
  'rebuild_gives_little': l.rrGuessRebuildGivesLittle,
  'details_left_out': l.rrGuessDetailsLeftOut,
  'last_sound': l.rrGuessLastSound,
  'sound_not_checked': l.rrGuessSoundNotChecked,
  'sound_unlike_aac': l.rrGuessSoundUnlikeAac,
  'video_not_checked': l.rrGuessVideoNotChecked,
  // What the library says for one it does not know, and one that this app
  // does not know.
  'other': l.rrGuessOther,
  'from_the_future': l.rrGuessOther,
};

enum _Way { reference, place, again, end }

/// Every error of the engine, with its title, its text and the way on.
Map<String, (String, String, _Way)> _failures(AppLocalizations l) {
  final none = l.rrFailTitle;
  return {
    'nothing_to_repair': (
      l.rrFailNothingToRepairTitle,
      l.rrFailNothingToRepair,
      _Way.end,
    ),
    'reference_needed': (
      l.rrFailReferenceNeededTitle,
      l.rrFailReferenceNeeded,
      _Way.reference,
    ),
    'unusable_reference': (none, l.rrFailUnusableReference, _Way.reference),
    'reference_mismatch': (none, l.rrFailReferenceMismatch, _Way.reference),
    'no_video': (none, l.rrFailNoVideo, _Way.end),
    'unsupported': (none, l.rrFailUnsupported, _Way.end),
    'check_failed': (
      none,
      '${l.rrFailCheckFailed} ${l.rrPartLeft}',
      _Way.again,
    ),
    'cancelled': (l.rrFailCancelledTitle, l.rrFailCancelled, _Way.again),
    'output_exists': (none, l.rrFailOutputExists, _Way.place),
    'read': (none, l.rrFailRead, _Way.again),
    'write_full': (none, '${l.rrFailWriteFull} ${l.rrPartLeft}', _Way.place),
    'write_too_large': (
      none,
      '${l.rrFailWriteTooLarge} ${l.rrPartLeft}',
      _Way.place,
    ),
    'write_denied': (
      none,
      '${l.rrFailWriteDenied} ${l.rrPartLeft}',
      _Way.place,
    ),
    'write': (none, l.rrFailWrite, _Way.place),
    'unexpected': (none, l.rrFailOther, _Way.again),
    'other': (none, l.rrFailOther, _Way.again),
    'from_the_future': (none, l.rrFailOther, _Way.again),
  };
}

/// Asks the app before an exit, as the systems do, and then does not end it.
class _ExitBinding extends AutomatedTestWidgetsFlutterBinding {
  final List<AppExitResponse> answers = [];

  @override
  Future<AppExitResponse> exitApplication(
    AppExitType exitType, [
    int exitCode = 0,
  ]) async {
    final answer = await handleRequestAppExit();
    answers.add(answer);
    return answer;
  }
}

final _exit = _ExitBinding();

/// From the first page to a running repair.
Future<void> _start(WidgetTester tester, AppLocalizations l) async {
  await press(tester, l.rrChoose);
  await press(tester, l.rrChoosePlace);
  await press(tester, l.rrStart);
}

Future<AppExitResponse> _close(WidgetTester tester) async {
  final answer = await tester.binding.handleRequestAppExit();
  await tester.pumpAndSettle();
  return answer;
}

Future<void> _tap(WidgetTester tester, String label) async {
  await tester.tap(find.text(label));
  await tester.pumpAndSettle();
}

void main() {
  // Before anything else sets up another one.
  _exit;
  setUp(_exit.answers.clear);
  setUpAll(loadAppFonts);
  final id = lookupAppLocalizations(const Locale('id'));

  for (final (locale, size, scale) in [
    (const Locale('id'), const Size(1440, 900), 1.0),
    (const Locale('en'), const Size(1440, 900), 1.0),
    (const Locale('id'), const Size(1024, 700), 2.0),
    (const Locale('en'), const Size(800, 600), 2.0),
  ]) {
    final l = lookupAppLocalizations(locale);
    final where =
        '$locale, ${size.width.round()} by ${size.height.round()}, '
        'text at $scale';

    testWidgets('every step, in $where', (tester) async {
      final semantics = tester.ensureSemantics();
      final repairer = FakeRepairer();
      final pickers = RepairPickers(videos: ['/t/in/a.mp4', '/t/good.mov']);
      await pumpRepair(
        tester,
        repairer,
        locale: locale,
        size: size,
        textScale: scale,
        pickers: pickers,
      );
      expect(find.text(l.rrDropHint), findsOneWidget);
      await press(tester, l.rrChoose);
      expect(find.text('/t/in/a.mp4'), findsOneWidget);
      final start = find.widgetWithText(FilledButton, l.rrStart);
      expect(tester.widget<FilledButton>(start).onPressed, isNull);
      await press(tester, l.rrChooseReference);
      expect(find.text('/t/good.mov'), findsOneWidget);
      await press(tester, l.rrChoosePlace);
      expect(find.text('/t/out/a-ajian.mp4'), findsOneWidget);
      expect(find.text(l.rrSameDrive), findsNothing);

      await press(tester, l.rrStart);
      expect(repairer.started.single, (
        broken: '/t/in/a.mp4',
        reference: '/t/good.mov',
        output: '/t/out/a-ajian.mp4',
      ));
      expect(find.text(l.rrRunning), findsOneWidget);
      expect(find.text(l.lsRunningTag), findsOneWidget);
      for (final (stage, text) in [
        (RepairStage.reading, l.rrStageReading),
        (RepairStage.writing, l.rrStageWriting),
        (RepairStage.checking, l.rrStageChecking),
      ]) {
        repairer.progress(stage, 199);
        await nextPoll(tester);
        expect(find.text(text), findsOneWidget);
        // Not yet all of it.
        expect(find.text(l.rrProgress('99%')), findsOneWidget);
        final bar = find.bySemanticsLabel(l.rrProgressLabel);
        expect(tester.getSemantics(bar).value, '99%');
      }

      repairer.finish();
      await nextPoll(tester);
      for (final text in [
        l.rrDone,
        l.rrWatch,
        '/t/out/a-ajian.mp4',
        l.rrRebuilt,
        l.rrPicture('3:05', '1920', '1080'),
        l.rrSound('3:04'),
        l.rrShare('200 MB', '200 MB', '99%'),
        l.rrShareRest,
        l.rrDamaged('3'),
        l.rrCut,
        l.rrGuessConstantFrameRate,
      ]) {
        expect(find.text(text), findsOneWidget, reason: text);
      }
      expect(find.text(l.rrTryReference), findsNothing);
      expect(find.text(l.lsRunningTag), findsNothing);
      await press(tester, l.openFolder);
      expect(pickers.revealed, ['/t/out']);
      await press(tester, l.rrAnother);
      expect(find.text(l.rrDropHint), findsOneWidget);
      expect(repairer.closed, [1]);
      semantics.dispose();
    });

    testWidgets('every doubt has its words, in $where', (tester) async {
      final repairer = FakeRepairer();
      await pumpRepair(
        tester,
        repairer,
        locale: locale,
        size: size,
        textScale: scale,
      );
      await _start(tester, l);
      final guesses = _guesses(l);
      repairer.finish(
        RepairReport(
          rebuilt: false,
          sound: RepairSound.notFound,
          mediaBytes: 0,
          usedBytes: 0,
          outputBytes: 0,
          stoppedEarly: true,
          guesses: guesses.keys.toList(),
        ),
      );
      await nextPoll(tester);
      for (final text in guesses.values.toSet()) {
        expect(find.text(text), findsOneWidget, reason: text);
      }
      expect(find.text(l.rrKept), findsOneWidget);
      expect(find.text(l.rrNoPicture), findsOneWidget);
      expect(find.text(l.rrSoundLost), findsOneWidget);
      expect(find.text(l.rrStoppedEarly), findsOneWidget);
      // Nobody could look, so nothing is said about it.
      expect(find.text(l.rrNoDamage), findsNothing);
    });

    testWidgets('a contradiction is said at the top, in $where', (
      tester,
    ) async {
      final semantics = tester.ensureSemantics();
      final repairer = FakeRepairer();
      final pickers = RepairPickers(videos: ['/t/in/a.mp4', '/t/other.mp4']);
      await pumpRepair(
        tester,
        repairer,
        locale: locale,
        size: size,
        textScale: scale,
        pickers: pickers,
      );
      await _start(tester, l);
      repairer.finish(
        const RepairReport(
          rebuilt: true,
          video: (length: Duration(seconds: 65), width: 1920, height: 1080),
          sound: RepairSound.found,
          soundLength: Duration(seconds: 65),
          mediaBytes: 100,
          usedBytes: 100,
          outputBytes: 110,
          guesses: ['constant_frame_rate', 'settings_disputed'],
        ),
      );
      await nextPoll(tester);
      final warning = find.text(l.rrGuessSettingsDisputed);
      expect(warning, findsOneWidget);
      // Right after the title, before anything else is said.
      double top(Finder finder) => tester.getTopLeft(finder).dy;
      expect(top(find.text(l.rrDone)), lessThan(top(warning)));
      expect(top(warning), lessThan(top(find.text(l.rrWatch))));
      expect(top(warning), lessThan(top(find.text(l.rrNewFile))));
      // It has a sign beside its colour, and a screen reader says it.
      expect(find.byIcon(Icons.warning_amber_rounded), findsOneWidget);
      expect(
        tester.getSemantics(warning),
        isSemantics(label: l.rrGuessSettingsDisputed, isLiveRegion: true),
      );
      // The size is the healthy video's, so it is not stated.
      expect(find.text(l.rrPictureUnsure('1:05')), findsOneWidget);
      expect(find.textContaining('1920'), findsNothing);
      expect(find.text(l.rrNoDamage), findsNothing);
      expect(find.text(l.rrGuessConstantFrameRate), findsOneWidget);
      await press(tester, l.rrChooseReference);
      expect(flowOf(tester).reference, '/t/other.mp4');
      semantics.dispose();
    });

    testWidgets('every error has its words and a way on, in $where', (
      tester,
    ) async {
      final repairer = FakeRepairer();
      await pumpRepair(
        tester,
        repairer,
        locale: locale,
        size: size,
        textScale: scale,
      );
      await _start(tester, l);
      final control = containerOf(tester).read(repairProvider.notifier);
      for (final MapEntry(key: code, value: (title, text, way)) in _failures(
        l,
      ).entries) {
        repairer.fail(code);
        await nextPoll(tester);
        expect(find.text(title), findsOneWidget, reason: code);
        expect(find.text(text), findsOneWidget, reason: code);
        expect(find.text(l.rrFailUntouched), findsOneWidget, reason: code);
        Matcher shows(bool yes) => yes ? findsOneWidget : findsNothing;
        expect(
          find.text(l.rrChooseReference),
          shows(way == _Way.reference),
          reason: code,
        );
        expect(
          find.text(l.rrOtherPlace),
          shows(way == _Way.place),
          reason: code,
        );
        expect(find.text(l.rrAgain), shows(way != _Way.end), reason: code);
        expect(find.text(l.rrAnother), findsOneWidget);
        await control.again();
        control.start();
        await settle(tester);
        expect(flowOf(tester).step, RepairStep.running);
      }
    });
  }

  test('both languages have every text', () {
    Set<String> keys(String language) {
      final file = File('lib/l10n/app_$language.arb');
      final texts = jsonDecode(file.readAsStringSync()) as Map<String, Object?>;
      return texts.keys.where((key) => !key.startsWith('@')).toSet();
    }

    expect(keys('en'), keys('id'));
  });

  testWidgets('a needed healthy video is chosen without starting over', (
    tester,
  ) async {
    final repairer = FakeRepairer();
    final pickers = RepairPickers(
      videos: ['/t/in/broken.mp4', null, '/t/good.mp4', '/t/better.mp4'],
    );
    await pumpRepair(tester, repairer, pickers: pickers);
    await _start(tester, id);
    expect(repairer.started.single.reference, isNull);
    repairer.fail('reference_needed');
    await nextPoll(tester);

    // Changing one's mind in the dialog loses nothing.
    await press(tester, id.rrChooseReference);
    expect(find.text(id.rrFailReferenceNeeded), findsOneWidget);
    await press(tester, id.rrChooseReference);
    expect(find.text('/t/in/broken.mp4'), findsOneWidget);
    expect(find.text('/t/good.mp4'), findsOneWidget);
    expect(find.text('/t/out/broken-ajian.mp4'), findsOneWidget);
    await press(tester, id.rrStart);
    expect(repairer.started.last, (
      broken: '/t/in/broken.mp4',
      reference: '/t/good.mp4',
      output: '/t/out/broken-ajian.mp4',
    ));

    // The same for one that does not fit.
    repairer.fail('reference_mismatch');
    await nextPoll(tester);
    await press(tester, id.rrChooseReference);
    await press(tester, id.rrStart);
    expect(repairer.started.last.reference, '/t/better.mp4');
    expect(repairer.closed, [1, 2]);
    repairer.finish();
    await nextPoll(tester);
  });

  testWidgets('when more may be left, a healthy video is offered', (
    tester,
  ) async {
    final repairer = FakeRepairer();
    final pickers = RepairPickers(videos: ['/t/a.mp4', '/t/good.mp4']);
    await pumpRepair(tester, repairer, pickers: pickers);
    await _start(tester, id);
    const start = RepairReport(
      rebuilt: false,
      mediaBytes: 200,
      usedBytes: 50,
      damagedPlaces: 1,
      lastFrameCut: true,
      outputBytes: 60,
    );
    repairer.finish(start);
    await nextPoll(tester);
    expect(find.text(id.rrTryReference), findsOneWidget);
    expect(find.text(id.rrSoundNone), findsOneWidget);
    await press(tester, id.rrChooseReference);
    await press(tester, id.rrStart);
    // It did not help, and asking again would not either.
    repairer.finish(start);
    await nextPoll(tester);
    expect(find.text(id.rrDone), findsOneWidget);
    expect(find.text(id.rrTryReference), findsNothing);
  });

  testWidgets('a healthy video is offered only where one can help', (
    tester,
  ) async {
    final repairer = FakeRepairer();
    final pickers = RepairPickers(videos: ['/t/a.mp4', '/t/good.mp4']);
    await pumpRepair(tester, repairer, pickers: pickers);
    await _start(tester, id);
    final control = containerOf(tester).read(repairProvider.notifier);
    repairer.fail('reference_needed');
    await nextPoll(tester);
    await control.chooseReference('/t/good.mp4');
    control.start();
    for (final (guess, offered) in [
      ('reference_not_used', true),
      ('rebuild_gives_little', true),
      ('settings_disputed', true),
      ('settings_not_confirmed', false),
      ('sound_not_checked', false),
    ]) {
      repairer.finish(
        RepairReport(
          rebuilt: false,
          mediaBytes: 200,
          usedBytes: 50,
          damagedPlaces: 1,
          lastFrameCut: true,
          outputBytes: 60,
          guesses: [guess],
        ),
      );
      await nextPoll(tester);
      expect(
        find.text(id.rrChooseReference),
        offered ? findsOneWidget : findsNothing,
        reason: guess,
      );
      await control.again();
      control.start();
    }
    // The recording's own index fits to the end: nobody looks at another.
    repairer.fail('cancelled');
    await nextPoll(tester);
    await control.chooseReference(null);
    control.start();
    repairer.finish(
      const RepairReport(
        rebuilt: false,
        mediaBytes: 200,
        usedBytes: 50,
        damagedPlaces: 1,
        outputBytes: 60,
      ),
    );
    await nextPoll(tester);
    expect(find.text(id.rrDone), findsOneWidget);
    expect(find.text(id.rrTryReference), findsNothing);
    expect(find.text(id.rrChooseReference), findsNothing);
  });

  testWidgets('on a Mac the texts say how to see a hidden file', (
    tester,
  ) async {
    final repairer = FakeRepairer();
    await pumpRepair(tester, repairer);
    await _start(tester, id);
    final control = containerOf(tester).read(repairProvider.notifier);
    for (final code in _failures(id).keys) {
      repairer.fail(code);
      await nextPoll(tester);
      final hidden = find.textContaining('.part').evaluate().isNotEmpty;
      expect(
        find.textContaining(id.rrPartMac),
        hidden ? findsOneWidget : findsNothing,
        reason: code,
      );
      await control.again();
      control.start();
    }
    repairer.fail('write');
    await nextPoll(tester);
    expect(find.textContaining(id.rrPartMac), findsOneWidget);
  }, variant: TargetPlatformVariant.only(TargetPlatform.macOS));

  testWidgets('a slow search for a name holds up nothing', (tester) async {
    final repairer = FakeRepairer();
    final answers = <String, Completer<bool>>{};
    final pickers = RepairPickers(videos: ['/t/a.mp4'], folder: '/slow');
    await pumpRepair(
      tester,
      repairer,
      pickers: pickers,
      taken: (path) => (answers[path] = Completer()).future,
    );
    await press(tester, id.rrChoose);
    await press(tester, id.rrChoosePlace);
    final start = find.widgetWithText(FilledButton, id.rrStart);
    expect(tester.widget<FilledButton>(start).onPressed, isNull);
    expect(find.text('/slow'), findsOneWidget);
    expect(find.text(id.rrFindingName), findsOneWidget);
    pickers.folder = '/fast';
    await press(tester, id.rrChoosePlace);
    answers['/fast/a-ajian.mp4']!.complete(true);
    await settle(tester);
    answers['/fast/a-ajian-2.mp4']!.complete(false);
    await settle(tester);
    expect(find.text('/fast/a-ajian-2.mp4'), findsOneWidget);
    // The answer about the folder before comes too late.
    answers['/slow/a-ajian.mp4']!.complete(false);
    await settle(tester);
    expect(find.text('/fast/a-ajian-2.mp4'), findsOneWidget);
    await press(tester, id.rrStart);
    expect(repairer.started.single.output, '/fast/a-ajian-2.mp4');
    repairer.finish();
    await nextPoll(tester);
  });

  testWidgets('a search that fails does not keep the repair from starting', (
    tester,
  ) async {
    final repairer = FakeRepairer();
    await pumpRepair(
      tester,
      repairer,
      taken: (_) async => throw ArgumentError('odd path'),
    );
    await _start(tester, id);
    expect(flowOf(tester).step, RepairStep.running);
    expect(find.text(id.rrFindingName), findsNothing);
    repairer.finish();
    await nextPoll(tester);
  });

  testWidgets('no damage is only said when it was looked for', (tester) async {
    final repairer = FakeRepairer();
    await pumpRepair(tester, repairer);
    await _start(tester, id);
    final control = containerOf(tester).read(repairProvider.notifier);
    for (final (guesses, said) in [
      (const <String>[], true),
      (['rotation'], true),
      (['settings_not_confirmed'], true),
      (['settings_disputed'], false),
      (['sound_not_checked'], false),
      (['sound_unlike_aac'], false),
      (['video_not_checked'], false),
    ]) {
      repairer.finish(
        RepairReport(
          rebuilt: false,
          mediaBytes: 100,
          usedBytes: 100,
          outputBytes: 110,
          guesses: guesses,
        ),
      );
      await nextPoll(tester);
      expect(
        find.text(id.rrNoDamage),
        said ? findsOneWidget : findsNothing,
        reason: '$guesses',
      );
      expect(find.text(id.rrShare('100 B', '100 B', '100%')), findsOneWidget);
      expect(find.text(id.rrShareRest), findsNothing);
      await control.again();
      control.start();
    }
    repairer.finish();
    await nextPoll(tester);
  });

  testWidgets('a stop is asked for once and says what is left', (tester) async {
    final repairer = FakeRepairer();
    await pumpRepair(tester, repairer);
    await _start(tester, id);
    repairer.progress(RepairStage.writing, 100);
    await nextPoll(tester);
    await press(tester, id.stop);
    expect(repairer.stops, 1);
    expect(find.text(id.rrStopping), findsOneWidget);
    final button = find.widgetWithText(OutlinedButton, id.stop);
    expect(tester.widget<OutlinedButton>(button).onPressed, isNull);
    repairer.fail('cancelled');
    await nextPoll(tester);
    expect(find.text(id.rrFailCancelledTitle), findsOneWidget);
    await press(tester, id.rrAgain);
    expect(find.text('/t/in/broken.mp4'), findsOneWidget);
    expect(repairer.closed, [1]);
  });

  testWidgets('a stop that came too late shows the file that was made', (
    tester,
  ) async {
    final repairer = FakeRepairer();
    await pumpRepair(tester, repairer);
    await _start(tester, id);
    await press(tester, id.stop);
    repairer.finish();
    await nextPoll(tester);
    expect(find.text(id.rrDone), findsOneWidget);
  });

  testWidgets('a repair goes on while another page is open', (tester) async {
    final repairer = FakeRepairer();
    await pumpRepair(tester, repairer);
    await _start(tester, id);
    await press(tester, id.navGuide);
    expect(find.text(id.rrRunning), findsNothing);
    expect(find.text(id.lsRunningTag), findsOneWidget);
    repairer.finish();
    await nextPoll(tester);
    expect(find.text(id.lsRunningTag), findsNothing);
    await press(tester, 'Rawa Rontek');
    expect(find.text(id.rrDone), findsOneWidget);
    expect(repairer.closed, isEmpty);
  });

  testWidgets('closing during a repair asks first', (tester) async {
    final repairer = FakeRepairer();
    await pumpRepair(tester, repairer);
    expect(await _close(tester), AppExitResponse.exit);
    await _start(tester, id);
    await press(tester, id.navGuide);

    expect(await _close(tester), AppExitResponse.cancel);
    expect(await _close(tester), AppExitResponse.cancel);
    expect(find.text(id.rrCloseTitle), findsOneWidget);
    await _tap(tester, id.rrCloseKeep);
    expect(repairer.stops, 0);

    expect(await _close(tester), AppExitResponse.cancel);
    await _tap(tester, id.rrCloseStop);
    expect(repairer.stops, 1);
    // Back where its end can be seen.
    expect(find.text(id.rrStopping), findsOneWidget);
    repairer.fail('cancelled');
    await nextPoll(tester);
    expect(await _close(tester), AppExitResponse.exit);
  });

  testWidgets('the question goes when the repair is over', (tester) async {
    final repairer = FakeRepairer();
    await pumpRepair(tester, repairer);
    await _start(tester, id);
    await _close(tester);
    expect(find.text(id.rrCloseTitle), findsOneWidget);
    repairer.finish();
    await nextPoll(tester);
    await tester.pumpAndSettle();
    expect(find.text(id.rrCloseTitle), findsNothing);
    expect(find.text(id.rrDone), findsOneWidget);
    expect(await _close(tester), AppExitResponse.exit);
  });

  testWidgets('a repair that does not stop can be left', (tester) async {
    final repairer = FakeRepairer();
    await pumpRepair(tester, repairer);
    await _start(tester, id);
    await press(tester, id.stop);
    await tester.pump(const Duration(seconds: 1));
    await _close(tester);
    expect(find.text(id.rrLeaveTitle), findsNothing);
    await _tap(tester, id.rrCloseKeep);
    await tester.pump(const Duration(seconds: 6));
    await _close(tester);
    await _tap(tester, id.lsLeaveWait);
    expect(_exit.answers, isEmpty);
    await _close(tester);
    await _tap(tester, id.lsLeaveAnyway);
    expect(_exit.answers, [AppExitResponse.exit]);
    repairer.fail('cancelled');
    await nextPoll(tester);
  });

  testWidgets('a repair the app lost sight of is not forgotten', (
    tester,
  ) async {
    final repairer = FakeRepairer();
    await pumpRepair(tester, repairer);
    await _start(tester, id);
    repairer.pollError = const FormatException('garbage');
    await nextPoll(tester);
    // Once is not enough to give up.
    expect(flowOf(tester).step, RepairStep.running);
    await tester.pump(const Duration(seconds: 2));
    await settle(tester);
    expect(find.text(id.rrFailUnanswered), findsOneWidget);
    expect(find.text(id.rrFailTitle), findsNothing);
    // Closing the job also stops it.
    expect(repairer.closed, [1]);
    expect(await _close(tester), AppExitResponse.cancel);
    expect(find.text(id.rrLeaveBody), findsOneWidget);
    await _tap(tester, id.lsLeaveAnyway);
    expect(_exit.answers, [AppExitResponse.exit]);
  });

  testWidgets('an erase and a repair at once ask one after the other', (
    tester,
  ) async {
    final repairer = FakeRepairer();
    final eraser = FakeEraser();
    await pumpRepair(tester, repairer, eraser: eraser);
    await _start(tester, id);
    final erase = containerOf(tester).read(eraseProvider.notifier);
    erase.add(['/t/a.txt']);
    await erase.check();
    eraser.finishPlan();
    await nextPoll(tester);
    erase
      ..planShown(1)
      ..toConfirm();
    await erase.erase(FakeEraser.aPlan.phrase);
    await settle(tester);
    expect(containerOf(tester).read(eraseProvider).step, EraseStep.erasing);

    expect(await _close(tester), AppExitResponse.cancel);
    expect(find.byType(AlertDialog), findsOneWidget);
    expect(find.text(id.lsCloseTitle), findsOneWidget);
    await _tap(tester, id.lsCloseKeep);
    // The end of the repair does not take the question about the erase away.
    await _close(tester);
    repairer.finish();
    await nextPoll(tester);
    await tester.pumpAndSettle();
    expect(find.text(id.lsCloseTitle), findsOneWidget);
    await _tap(tester, id.lsCloseKeep);
    expect(eraser.stops, 0);

    // The other way round: once the erase is over, the repair asks.
    final control = containerOf(tester).read(repairProvider.notifier);
    await control.again();
    control.start();
    eraser.fail(const EraseFailure('erasing'));
    await nextPoll(tester);
    expect(await _close(tester), AppExitResponse.cancel);
    expect(find.text(id.rrCloseTitle), findsOneWidget);
    repairer.finish();
    await nextPoll(tester);
    await tester.pumpAndSettle();
  });

  testWidgets('a repair and an erase that are both stuck can be left', (
    tester,
  ) async {
    final repairer = FakeRepairer();
    final eraser = FakeEraser();
    await pumpRepair(tester, repairer, eraser: eraser);
    await _start(tester, id);
    final erase = containerOf(tester).read(eraseProvider.notifier);
    erase.add(['/t/a.txt']);
    await erase.check();
    eraser.finishPlan();
    await nextPoll(tester);
    erase
      ..planShown(1)
      ..toConfirm();
    await erase.erase(FakeEraser.aPlan.phrase);
    await settle(tester);
    erase.stop();
    containerOf(tester).read(repairProvider.notifier).stop();
    await tester.pump(const Duration(seconds: 6));

    await _close(tester);
    expect(find.text(id.lsLeaveTitle), findsOneWidget);
    await _tap(tester, id.lsLeaveAnyway);
    expect(find.text(id.rrLeaveTitle), findsOneWidget);
    await _tap(tester, id.lsLeaveAnyway);
    expect(find.text(id.lsLeaveTitle), findsOneWidget);
    await _tap(tester, id.lsLeaveAnyway);
    expect(_exit.answers.last, AppExitResponse.exit);
    repairer.fail('cancelled');
    eraser.finish();
    await nextPoll(tester);
  });

  testWidgets('a start that fails keeps the choices', (tester) async {
    final repairer = FakeRepairer()..startError = StateError('no thread');
    await pumpRepair(tester, repairer);
    await _start(tester, id);
    expect(find.text(id.rrNotStarted), findsOneWidget);
    expect(find.text('/t/out/broken-ajian.mp4'), findsOneWidget);
    repairer.startError = null;
    await press(tester, id.rrStart);
    expect(flowOf(tester).step, RepairStep.running);
    repairer.finish();
    await nextPoll(tester);
  });

  testWidgets('what cannot be used is refused with a reason', (tester) async {
    final pickers = RepairPickers(
      videos: ['/t/a.avi', '/t/a.MP4', '/t/a.MP4', '/t/b.txt', '/t/b.mov'],
    );
    await pumpRepair(tester, FakeRepairer(), pickers: pickers);
    await press(tester, id.rrChoose);
    expect(find.text(id.rrNotVideo), findsOneWidget);
    await press(tester, id.rrChoose);
    expect(find.text(id.rrNotVideo), findsNothing);
    await press(tester, id.rrChooseReference);
    expect(find.text(id.rrSameFile), findsOneWidget);
    expect(flowOf(tester).reference, isNull);
    await press(tester, id.rrChooseReference);
    expect(find.text(id.rrNotVideo), findsOneWidget);
    await press(tester, id.rrChooseReference);
    expect(flowOf(tester).reference, '/t/b.mov');
    pickers.error = StateError('no dialog');
    await press(tester, id.rrChooseReference);
    expect(find.text(id.rrPickFailed), findsOneWidget);
    expect(flowOf(tester).reference, '/t/b.mov');
    await press(tester, id.rrRemoveReference);
    expect(find.text('/t/b.mov'), findsNothing);
  });

  testWidgets('a dropped video with a misleading name is shown as it is', (
    tester,
  ) async {
    final repairer = FakeRepairer();
    await pumpRepair(tester, repairer);
    final target = tester.widget<DropTarget>(find.byType(DropTarget));
    target.onDragDone!(
      DropDoneDetails(
        files: [DropItemFile('/t/a\u200bb.mp4')],
        localPosition: Offset.zero,
        globalPosition: Offset.zero,
      ),
    );
    await settle(tester);
    expect(find.text('/t/a<zero width>b.mp4'), findsOneWidget);
    await press(tester, id.rrChoosePlace);
    await press(tester, id.rrStart);
    // The engine gets the real path.
    expect(repairer.started.single.broken, '/t/a\u200bb.mp4');
    expect(repairer.started.single.output, '/t/out/a_b-ajian.mp4');
    repairer.finish();
    await nextPoll(tester);
  });

  testWidgets('the drive of the broken video gives a warning', (tester) async {
    final pickers = RepairPickers(
      videos: ['/Volumes/KARTU/DCIM/a.mp4'],
      folder: '/Volumes/KARTU/baru',
    );
    await pumpRepair(
      tester,
      FakeRepairer(),
      pickers: pickers,
      drives: FakeDrives(drives: [fakeCard]),
    );
    await press(tester, id.rrChoose);
    await press(tester, id.rrChoosePlace);
    expect(find.text(id.rrSameDrive), findsOneWidget);
    pickers.folder = '/Users/a';
    await press(tester, id.rrChoosePlace);
    expect(find.text(id.rrSameDrive), findsNothing);
  });

  testWidgets('without the engine the page says so', (tester) async {
    await pumpRepair(tester, null);
    expect(find.text(id.rrNoEngine), findsOneWidget);
    expect(find.text(id.rrChoose), findsNothing);
  });

  testWidgets('the demo plays a repair and says that it writes nothing', (
    tester,
  ) async {
    await pumpApp(tester, pickers: RepairPickers(videos: ['/t/a.mp4']));
    await press(tester, 'Rawa Rontek');
    await _start(tester, id);
    expect(find.text(id.rrStageReading), findsOneWidget);
    for (var i = 0; i < 30; i++) {
      await nextPoll(tester);
    }
    expect(find.text(id.rrDone), findsOneWidget);
    expect(find.text(id.simulatedWrite), findsOneWidget);
    expect(find.text(id.rrWatch), findsOneWidget);
  });

  test('the new file gets a name that nothing has', () async {
    Future<String> path(
      String folder,
      String video, [
      Set<String> taken = const {},
    ]) => newVideoPath(
      folder,
      video,
      taken: (path) async => taken.contains(path),
    );
    expect(await path('/o', '/i/DJI 1.MP4'), '/o/DJI 1-ajian.MP4');
    expect(await path('/', '/i/a.b.mov'), '/a.b-ajian.mov');
    expect(
      await path('/o', '/i/a.mp4', {'/o/a-ajian.mp4', '/o/a-ajian-2.mp4'}),
      '/o/a-ajian-3.mp4',
    );
    expect(await path(r'D:\', r'E:\x\a.mp4'), r'D:\a-ajian.mp4');
    expect(await path(r'D:\y', r'E:\x\a.mp4'), r'D:\y\a-ajian.mp4');
    expect(await path('/o', '/i/..a:\n\u202eb.mp4'), '/o/_a___b-ajian.mp4');
    expect(await path('/o', '/i/${'é' * 200}.mp4'), '/o/${'é' * 50}-ajian.mp4');

    // Nothing that turns or hides the text of the name.
    for (final c in ['\u061c', '\u2060', '\u2066', '\u2069', '\ufeff']) {
      expect(await path('/o', '/i/a${c}b.mp4'), '/o/a_b-ajian.mp4');
    }

    // Against real files: also a link that leads nowhere has its name.
    final folder = Directory.systemTemp.createTempSync('ajian-place-');
    addTearDown(() => folder.deleteSync(recursive: true));
    File('${folder.path}/a-ajian.mp4').createSync();
    Link('${folder.path}/a-ajian-2.mp4').createSync('${folder.path}/gone');
    expect(
      await newVideoPath(folder.path, '/i/a.mp4'),
      '${folder.path}/a-ajian-3.mp4',
    );
  }, testOn: '!windows');

  test('the same drive is known by folder, letter or place', () {
    for (final (video, folder, same) in [
      ('/a/b/c.mp4', '/a/b', true),
      ('/c.mp4', '/', true),
      ('/a/b/c.mp4', '/a/d', false),
      ('/Volumes/KARTU/x/c.mp4', '/Volumes/KARTU', true),
      ('/Volumes/KARTU2/x/c.mp4', '/Volumes/KARTU', false),
      (r'E:\x\c.mp4', r'e:\', true),
      (r'E:\x\c.mp4', r'D:\x', false),
    ]) {
      expect(
        onSameDrive(video, folder, drives: [fakeCard]),
        same,
        reason: '$video in $folder',
      );
    }
  });

  test('the answer of the engine is read, also one from the future', () {
    final status = repairStatus({
      'phase': 'done',
      'stage': 'checking',
      'done': 5,
      'total': 5,
      'stopping': false,
      'failure': null,
      'report': {
        'rebuilt': true,
        'video': {'duration_ms': 2000, 'width': 1920, 'height': 1088},
        'sound': {'state': 'not_found', 'detail': 'why'},
        'media_bytes': 10,
        'used_bytes': 9,
        'damaged_places': 1,
        'last_frame_cut': true,
        'stopped_early': true,
        'guesses': ['rotation', 'something_new'],
        'output_bytes': 12,
        'something_new': 1,
      },
    });
    final report = status.report!;
    expect(report.video!.length, const Duration(seconds: 2));
    expect(report.sound, RepairSound.notFound);
    expect(report.guesses, ['rotation', 'something_new']);
    expect(
      (report.lastFrameCut, report.stoppedEarly, report.damagedPlaces),
      (true, true, 1),
    );
    final failed = repairStatus({
      'phase': 'failed',
      'stage': 'reading',
      'done': 0,
      'total': 0,
      'stopping': false,
      'failure': {'code': 'something_new', 'detail': null},
      'report': null,
    });
    expect(failed.failure, 'something_new');
  });
}
