// Rawa Rontek in the real engine, on videos recorded here. This needs the
// native library and ffmpeg, so it runs only where AJIAN_FFI_LIB names the
// one and the other is installed.
import 'dart:io';

import 'package:ajian/engine/native_bridge.dart';
import 'package:ajian/engine/repairer.dart';
import 'package:ajian/engine/rust_repairer.dart';
import 'package:flutter_test/flutter_test.dart';

bool _hasFfmpeg() {
  try {
    return Process.runSync('ffmpeg', ['-version']).exitCode == 0;
  } on ProcessException {
    return false;
  }
}

void main() {
  final library = Platform.environment[NativeBridge.pathVariable];
  final skip = library == null
      ? 'needs AJIAN_FFI_LIB'
      : _hasFfmpeg()
      ? null
      : 'needs ffmpeg';

  test('a video without its index is repaired with a healthy one', () async {
    final work = Directory.systemTemp.createTempSync('ajian-repair-');
    addTearDown(() => work.deleteSync(recursive: true));
    final repairer = RustRepairer(bridge: NativeBridge.open(library!));
    String at(String name) => '${work.path}/$name';
    void ffmpeg(List<String> arguments) {
      final run = Process.runSync('ffmpeg', [
        ...['-nostdin', '-v', 'error', '-n'],
        ...arguments,
      ]);
      expect(run.exitCode, 0, reason: '${run.stderr}');
    }

    void record(String name, int seconds) => ffmpeg([
      ...['-f', 'lavfi', '-i', 'testsrc2=size=320x240:rate=30'],
      ...['-f', 'lavfi', '-i', 'sine=frequency=440:sample_rate=48000'],
      ...['-t', '$seconds', '-c:v', 'libx264', '-preset', 'veryfast'],
      ...['-pix_fmt', 'yuv420p', '-c:a', 'aac', at(name)],
    ]);
    record('good.mp4', 3);
    record('whole.mp4', 5);
    // Power lost before the index was written.
    final whole = File(at('whole.mp4')).readAsBytesSync();
    final index = String.fromCharCodes(whole).lastIndexOf('moov');
    final cut = whole.sublist(0, index - 4);
    final broken = File(at('broken.mp4'))..writeAsBytesSync(cut);

    Future<RepairStatus> repair(String? reference, String output) async {
      final job = repairer.start(
        broken: broken.path,
        reference: reference,
        output: output,
      );
      addTearDown(() => repairer.close(job));
      for (var i = 0; i < 1000; i++) {
        final status = repairer.poll(job);
        if (status.phase != RepairPhase.running) return status;
        await Future<void>.delayed(const Duration(milliseconds: 10));
      }
      fail('still running');
    }

    expect((await repair(null, at('new.mp4'))).failure, 'reference_needed');
    expect(File(at('new.mp4')).existsSync(), isFalse);
    expect(
      (await repair(at('good.mp4'), broken.path)).failure,
      'output_exists',
    );

    final done = await repair(at('good.mp4'), at('new.mp4'));
    expect(done.phase, RepairPhase.done);
    final report = done.report!;
    expect(report.rebuilt, isTrue);
    expect(report.video, (
      length: const Duration(seconds: 5),
      width: 320,
      height: 240,
    ));
    expect(report.sound, RepairSound.found);
    expect(report.usedBytes, report.mediaBytes);
    expect(report.outputBytes, File(at('new.mp4')).lengthSync());
    expect(broken.readAsBytesSync(), cut);
    // Here, for once, the pictures are decoded.
    ffmpeg(['-xerror', '-i', at('new.mp4'), '-f', 'null', '-']);
    expect(
      [for (final entry in work.listSync()) entry.uri.pathSegments.last]
        ..sort(),
      ['broken.mp4', 'good.mp4', 'new.mp4', 'whole.mp4'],
    );
    expect(repairer.shown('/a\u200bb'), r'/a\u{200b}b');
  }, skip: skip);
}
