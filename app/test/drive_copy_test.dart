// The copy of a device to an image file, with an ordinary file in place
// of the device and `cat` in place of the system's privileged reader.
@TestOn('mac-os || linux')
library;

import 'dart:io';
import 'dart:typed_data';

import 'package:ajian/platform/drives.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  late Directory work;
  late Uint8List bytes;

  ExternalDrive drive({int? size, String id = 'disk9'}) => ExternalDrive(
    id: id,
    name: 'Test',
    sizeBytes: size ?? bytes.length,
    kind: DriveKind.usbStick,
  );

  String script(String body) {
    final file = File('${work.path}/reader.sh')
      ..writeAsStringSync('#!/bin/sh\n$body\n');
    Process.runSync('/bin/chmod', ['+x', file.path]);
    return file.path;
  }

  setUp(() {
    work = Directory.systemTemp.createTempSync('ajian-copy-');
    bytes = Uint8List.fromList(
      List.generate(3 * 1024 * 1024 + 17, (i) => (i * 31) % 251),
    );
    File('${work.path}/rdisk9').writeAsBytesSync(bytes);
  });

  tearDown(() => work.deleteSync(recursive: true));

  test('copies every byte and reports the end', () async {
    final service = MacDriveService(reader: '/bin/cat', devFolder: work.path);
    final image = '${work.path}/out.img';
    final steps = await service.copyToImage(drive(), image).toList();
    expect(steps.first.bytesDone, 0);
    expect(steps.last.done, isTrue);
    expect(steps.last.failure, isNull);
    expect(steps.last.bytesDone, bytes.length);
    expect(File(image).readAsBytesSync(), bytes);
    // The source was only read.
    expect(File('${work.path}/rdisk9').readAsBytesSync(), bytes);
  });

  test('a short read is kept and reported as incomplete', () async {
    final service = MacDriveService(reader: '/bin/cat', devFolder: work.path);
    final image = '${work.path}/out.img';
    final last = await service
        .copyToImage(drive(size: bytes.length * 2), image)
        .last;
    expect(last.failure, CopyFailure.incomplete);
    expect(last.bytesDone, bytes.length);
    expect(File(image).lengthSync(), bytes.length);
  });

  test('a reader that fails midway leaves what it gave', () async {
    final reader = script(
      'head -c 4096 "\$1"; echo "Input/output error" >&2; exit 1',
    );
    final service = MacDriveService(reader: reader, devFolder: work.path);
    final image = '${work.path}/out.img';
    final last = await service.copyToImage(drive(), image).last;
    expect(last.failure, CopyFailure.incomplete);
    expect(last.detail, 'Input/output error');
    expect(File(image).lengthSync(), 4096);
  });

  test('a refused prompt gives nothing and leaves no file', () async {
    final reader = script('echo "Operation canceled" >&2; exit 1');
    final service = MacDriveService(reader: reader, devFolder: work.path);
    final image = '${work.path}/out.img';
    final last = await service.copyToImage(drive(), image).last;
    expect(last.failure, CopyFailure.notAllowed);
    expect(last.detail, 'Operation canceled');
    expect(File(image).existsSync(), isFalse);
  });

  test('a reader that cannot be started is a failure, not a crash', () async {
    final service = MacDriveService(
      reader: '${work.path}/missing',
      devFolder: work.path,
    );
    final image = '${work.path}/out.img';
    final last = await service.copyToImage(drive(), image).last;
    expect(last.failure, CopyFailure.notAllowed);
    expect(File(image).existsSync(), isFalse);
  });

  test('an image file that is already there is never overwritten', () async {
    final service = MacDriveService(reader: '/bin/cat', devFolder: work.path);
    final image = File('${work.path}/out.img')..writeAsStringSync('keep');
    final last = await service.copyToImage(drive(), image.path).last;
    expect(last.failure, CopyFailure.writeFailed);
    expect(image.readAsStringSync(), 'keep');
  });

  test('cancelling stops the reader and removes the partial image', () async {
    final reader = script('head -c 4096 "\$1"; exec sleep 30');
    final service = MacDriveService(reader: reader, devFolder: work.path);
    final image = File('${work.path}/out.img');
    final started = DateTime.now();
    final subscription = service.copyToImage(drive(), image.path).listen(null);
    await Future<void>.delayed(const Duration(milliseconds: 600));
    expect(image.existsSync(), isTrue);
    await subscription.cancel();
    expect(image.existsSync(), isFalse);
    expect(DateTime.now().difference(started).inSeconds, lessThan(10));
  });

  test('cancelling does not wait for a reader that ignores signals', () async {
    final reader = script(
      'trap "" TERM INT; while :; do head -c 65536 "\$1" || exit; sleep 1; done',
    );
    final service = MacDriveService(reader: reader, devFolder: work.path);
    final image = File('${work.path}/out.img');
    final subscription = service
        .copyToImage(drive(size: 1 << 40), image.path)
        .listen(null);
    await Future<void>.delayed(const Duration(milliseconds: 600));
    final asked = DateTime.now();
    await subscription.cancel();
    expect(DateTime.now().difference(asked).inSeconds, lessThan(5));
    expect(image.existsSync(), isFalse);
    // The closed pipe ends the reader at its next write.
    await Future<void>.delayed(const Duration(milliseconds: 2500));
    final left = Process.runSync('/usr/bin/pgrep', ['-f', reader]);
    expect((left.stdout as String).trim(), isEmpty);
  });

  test('only a whole disk name is ever passed to the reader', () {
    final service = MacDriveService(reader: '/bin/cat', devFolder: work.path);
    for (final id in ['disk9s1', '../x', 'disk9 -w', '']) {
      expect(
        () => service.copyToImage(drive(id: id), '${work.path}/o.img'),
        throwsArgumentError,
        reason: id,
      );
    }
  });
}
