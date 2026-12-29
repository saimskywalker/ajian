// Lebur Saketi in the real app with the real engine, on files made here:
//
//   flutter test integration_test/erase_test.dart -d macos
//
// It erases only inside a new temporary folder of its own.
import 'dart:io';

import 'package:ajian/app.dart';
import 'package:ajian/features/lebur_saketi/erase_confirm.dart';
import 'package:ajian/features/lebur_saketi/erase_controller.dart';
import 'package:ajian/features/lebur_saketi/erase_picker.dart';
import 'package:ajian/l10n/gen/app_localizations.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

class _Picker implements ErasePicker {
  const _Picker(this.folder);

  final String folder;

  @override
  Future<List<String>> pickFiles() async => const [];

  @override
  Future<List<String>> pickFolders() async => [folder];
}

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('a chosen folder is planned, confirmed and erased', (
    tester,
  ) async {
    final work = Directory(
      Directory.systemTemp
          .createTempSync('ajian-erase-')
          .resolveSymbolicLinksSync(),
    );
    addTearDown(() => work.deleteSync(recursive: true));
    final chosen = Directory('${work.path}/chosen')..createSync();
    File('${chosen.path}/a.txt').writeAsStringSync('secret');
    final other = File('${work.path}/other.txt')..writeAsStringSync('mine');

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          erasePickerProvider.overrideWithValue(_Picker(chosen.path)),
        ],
        child: const AjianApp(),
      ),
    );
    await tester.pumpAndSettle();
    final l = lookupAppLocalizations(const Locale('id'));
    final container = ProviderScope.containerOf(
      tester.element(find.byType(AjianApp)),
    );
    Future<void> press(String label) async {
      await tester.ensureVisible(find.text(label));
      await tester.pumpAndSettle();
      await tester.tap(find.text(label));
      await tester.pump();
    }

    Future<void> reach(EraseStep step) async {
      for (var i = 0; i < 200; i++) {
        if (container.read(eraseProvider).step == step) break;
        await tester.pump(const Duration(milliseconds: 50));
      }
      expect(container.read(eraseProvider).step, step);
      await tester.pump(const Duration(milliseconds: 300));
    }

    await press('Lebur Saketi');
    await tester.pumpAndSettle();
    await press(l.lsAddFolder);
    await tester.pumpAndSettle();
    await press(l.lsCheck);
    await reach(EraseStep.review);
    expect(find.text('${chosen.path}/a.txt'), findsOneWidget);

    await press(l.lsContinue);
    await tester.pumpAndSettle();
    final phrase = container.read(eraseProvider).plan!.phrase;
    await tester.enterText(find.byType(TextField), phrase);
    await tester.pumpAndSettle();
    expect(File('${chosen.path}/a.txt').readAsStringSync(), 'secret');
    await press(l.lsErase('2'));
    await tester.pump(const Duration(seconds: EraseConfirm.countdown));
    await reach(EraseStep.result);

    expect(find.text(l.lsResultAll), findsOneWidget);
    expect(chosen.existsSync(), isFalse);
    expect(other.readAsStringSync(), 'mine');
  });
}
