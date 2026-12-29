// Lebur Saketi in the real engine, on files made here. This needs the native
// library, so it runs only where AJIAN_FFI_LIB names it.
import 'dart:io';

import 'package:ajian/engine/eraser.dart';
import 'package:ajian/engine/native_bridge.dart';
import 'package:ajian/engine/rust_eraser.dart';
import 'package:flutter_test/flutter_test.dart';

import 'erase_support.dart';

void main() {
  final skip = library == null ? 'needs AJIAN_FFI_LIB' : null;
  late Directory work;
  late RustEraser eraser;

  setUp(() {
    if (skip != null) return;
    // A new folder: nothing in it is anybody else's.
    work = Directory(
      Directory.systemTemp
          .createTempSync('ajian-erase-')
          .resolveSymbolicLinksSync(),
    );
    Directory('${work.path}/app').createSync();
    eraser = RustEraser(
      bridge: NativeBridge.open(library!),
      appData: () async => ['${work.path}/app'],
    );
  });

  tearDown(() {
    if (skip == null) work.deleteSync(recursive: true);
  });

  Future<EraseStatus> until(int job, ErasePhase over) async {
    for (var i = 0; i < 1000; i++) {
      final status = eraser.poll(job);
      if (status.phase != over) return status;
      await Future<void>.delayed(const Duration(milliseconds: 10));
    }
    fail('still $over');
  }

  test('plans, refuses, erases and reports', () async {
    final file = File('${work.path}/a.txt')..writeAsStringSync('secret');
    final other = File('${work.path}/b.txt')..writeAsStringSync('mine');
    final job = await eraser.plan([file.path, '${work.path}/app']);
    final plan = (await until(job, ErasePhase.planning)).plan!;
    expect((plan.items, plan.files, plan.bytes, plan.skipped), (1, 1, 6, 1));
    final planned = await eraser.page(
      job,
      ErasePart.planned,
      offset: 0,
      limit: 10,
    );
    expect(planned.single.path, file.path);
    expect(eraser.shown(['/a\u200bb']), [r'/a\u{200b}b']);
    expect(planned.single.kind, EraseKind.file);
    final skipped = await eraser.page(
      job,
      ErasePart.skipped,
      offset: 0,
      limit: 10,
    );
    expect(skipped.single.why!.code, 'app_data');

    await eraser.erase(job, 'LEBUR');
    final refused = await until(job, ErasePhase.erasing);
    expect((refused.phase, refused.refused), (ErasePhase.planned, true));
    expect(file.readAsStringSync(), 'secret');

    await eraser.erase(job, plan.phrase);
    final done = await until(job, ErasePhase.erasing);
    expect(done.phase, ErasePhase.done);
    expect((done.result!.total, done.result!.kept), (1, 0));
    expect(file.existsSync(), isFalse);
    expect(other.readAsStringSync(), 'mine');
    final result = await eraser.page(
      job,
      ErasePart.result,
      offset: 0,
      limit: 10,
    );
    expect(result.single.path, file.path);
    expect(result.single.outcome, isNotNull);
    await expectLater(
      eraser.erase(job, plan.phrase),
      throwsA(isA<EngineFailure>()),
    );
    await eraser.close(job);
    expect(() => eraser.poll(job), throwsA(isA<EngineFailure>()));
  }, skip: skip);
}
