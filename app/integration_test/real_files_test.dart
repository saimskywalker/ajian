// Run inside the built app, with the engine library from the bundle:
//
//   flutter test integration_test/real_files_test.dart -d macos \
//     --dart-define=AJIAN_TEST_IMAGE=/path/card.img \
//     --dart-define=AJIAN_TEST_OUT=/path/to/an/empty/folder
//
// It checks that the app's own process reads an image file that lies
// outside its container and writes restored files into a folder outside
// it, which is what the app sandbox would stop.
import 'dart:io';

import 'package:ajian/engine/engine.dart';
import 'package:ajian/engine/native_bridge.dart';
import 'package:ajian/engine/rust_engine.dart';
import 'package:ajian/platform/drives.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

const _image = String.fromEnvironment('AJIAN_TEST_IMAGE');
const _out = String.fromEnvironment('AJIAN_TEST_OUT');

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  final skip = _image.isEmpty || _out.isEmpty
      ? 'needs AJIAN_TEST_IMAGE and AJIAN_TEST_OUT'
      : null;

  testWidgets('the app reads a picked image and writes a picked folder', (
    tester,
  ) async {
    await tester.runAsync(() async {
      final bridge = NativeBridge.tryOpen();
      expect(bridge, isNotNull, reason: 'the bundle holds the engine');
      final engine = RustEngine(
        bridge: bridge!,
        sessionsFolder: () async => '$_out/sessions',
        pollEvery: const Duration(milliseconds: 50),
      );
      addTearDown(engine.dispose);

      final source = await engine.openImage(_image);
      expect(source.sizeBytes, File(_image).lengthSync());
      final info = await engine.startScan(
        ScanRequest(
          sourceId: source.id,
          kinds: Kind.values.toSet(),
          deep: true,
        ),
      );
      final last = await engine
          .watchScan(info.id)
          .firstWhere((progress) => progress.isOver);
      expect(last.status, ScanStatus.finished, reason: '${last.error}');

      const query = ItemQuery(state: ItemState.deleted);
      final counts = await engine.counts(info.id, query);
      expect(counts.total, greaterThan(0));

      final folder = Directory('$_out/restored')..createSync(recursive: true);
      final request = RestoreRequest(
        sessionId: info.id,
        query: query,
        selection: const Selection(),
      );
      final done = await engine.restore(request, folder.path).last;
      final summary = done.summary!;
      expect(summary.failure, isNull);
      expect(summary.saved, greaterThan(0));
      final written = folder
          .listSync(recursive: true)
          .whereType<File>()
          .where((file) => file.lengthSync() > 0);
      expect(written.length, greaterThanOrEqualTo(summary.saved));

      // The system tools the drive list and the copy rely on can be run.
      const drives = MacDriveService();
      expect(await drives.list(), isA<List<ExternalDrive>>());
      expect(await drives.freeBytes(_out), greaterThan(0));
      expect(File('/usr/libexec/authopen').existsSync(), isTrue);
    });
  }, skip: skip != null);
}
