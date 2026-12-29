import 'package:ajian/platform/pickers.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('each system shows a folder with its own program', () {
    expect(fileManagerCommand('windows'), 'explorer');
    expect(fileManagerCommand('macos'), 'open');
    expect(fileManagerCommand('linux'), 'xdg-open');
  });

  test('the Linux dialog also offers endings in capitals', () {
    expect(dialogExtensions('linux', const ['mp4', 'mov']), [
      'mp4',
      'mov',
      'MP4',
      'MOV',
    ]);
    expect(dialogExtensions('macos', const ['mp4']), ['mp4']);
    expect(dialogExtensions('windows', const ['mp4']), ['mp4']);
  });
}
