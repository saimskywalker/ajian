// The drive list, from what `diskutil` prints.
//
// Fixtures in test/fixtures:
// - diskutil_list_empty.plist: `diskutil list -plist external physical`
//   with no external drive connected, as captured on macOS.
// - diskutil_list_image.plist, diskutil_info_image.plist: `diskutil list
//   -plist disk4` and `diskutil info -plist disk4` for an attached 64 MB
//   FAT32 disk image, as captured; the volume UUID is zeroed.
// - diskutil_list_card.plist, diskutil_info_disk4.plist,
//   diskutil_info_disk4s1.plist: a USB card reader with one exFAT
//   partition. No such drive was at hand, so these are the captured disk
//   image output with the values changed by hand to what diskutil reports
//   for a USB device with a partition table. Replace them with a real
//   capture when one is made.
import 'dart:io';

import 'package:ajian/features/home/copy_controller.dart';
import 'package:ajian/features/home/direct_controller.dart';
import 'package:ajian/features/home/real_sources.dart';
import 'package:ajian/platform/drives.dart';
import 'package:ajian/platform/plist.dart';
import 'package:flutter_test/flutter_test.dart';

String fixture(String name) => File('test/fixtures/$name').readAsStringSync();

void main() {
  group('parseExternalDrives', () {
    test('no drive connected gives an empty list', () {
      final drives = parseExternalDrives(
        fixture('diskutil_list_empty.plist'),
        (id) => fail('nothing to ask about, but asked about $id'),
      );
      expect(drives, isEmpty);
    });

    test('a card reader with one partition', () {
      final asked = <String>[];
      final drives = parseExternalDrives(fixture('diskutil_list_card.plist'), (
        id,
      ) {
        asked.add(id);
        return fixture('diskutil_info_$id.plist');
      });
      expect(asked, ['disk4', 'disk4s1']);
      final card = drives.single;
      expect(card.id, 'disk4');
      expect(card.rawNode, '/dev/rdisk4');
      expect(card.name, 'STORAGE DEVICE');
      expect(card.sizeBytes, 31914983424);
      expect(card.kind, DriveKind.usbStick);
      expect(card.solidState, isNull, reason: 'diskutil did not say');
      expect(card.filesystem, 'ExFAT');
      expect(card.volumeName, 'KARTU');
      expect(card.mountPoints, ['/Volumes/KARTU']);
    });

    test("a card in the computer's own slot is listed, its disk is not", () {
      final internal = fixture('diskutil_info_disk4.plist').replaceFirst(
        RegExp(r'<key>Internal</key>\s*<false/>'),
        '<key>Internal</key><true/>',
      );
      List<ExternalDrive> drives(String info) => parseExternalDrives(
        fixture('diskutil_list_card.plist'),
        (id) => id == 'disk4' ? info : fixture('diskutil_info_$id.plist'),
      );
      expect(drives(internal), isEmpty);
      final card = drives(
        internal.replaceFirst(
          RegExp(r'<key>BusProtocol</key>\s*<string>USB</string>'),
          '<key>BusProtocol</key><string>Secure Digital</string>',
        ),
      ).single;
      expect(card.kind, DriveKind.sdCard);
    });

    test('a drive carries the number the system gave it', () {
      final ids = parseRegistryIds('''
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><array>
<dict><key>BSD Name</key><string>disk4</string><key>Whole</key><true/>
<key>IORegistryEntryID</key><integer>4294972345</integer></dict>
<dict><key>BSD Name</key><string>disk4s1</string><key>Whole</key><false/>
<key>IORegistryEntryID</key><integer>4294972349</integer></dict>
<dict><key>Whole</key><true/></dict>
</array></plist>''');
      expect(ids, {'disk4': 4294972345});
      expect(parseRegistryIds('not a list'), isEmpty);
      final card = parseExternalDrives(
        fixture('diskutil_list_card.plist'),
        (id) => fixture('diskutil_info_$id.plist'),
        registryIds: ids,
      ).single;
      expect(card.registryId, 4294972345);
      expect(driveSource(card).registryId, 4294972345);
    });

    test('a disk that may be internal is left out', () {
      final drives = parseExternalDrives(
        fixture('diskutil_list_card.plist'),
        (id) => null,
        external: const {'disk5'},
      );
      expect(drives, isEmpty);
    });

    test('a disk image is never listed as a drive', () {
      final drives = parseExternalDrives(
        fixture('diskutil_list_image.plist'),
        (id) => fixture('diskutil_info_image.plist'),
      );
      expect(drives, isEmpty);
    });

    test('a disk without a partition table is its own volume', () {
      // The captured image, as if it were a physical USB stick.
      final info = fixture('diskutil_info_image.plist')
          .replaceAll('<string>Disk Image</string>', '<string>USB</string>')
          .replaceAll('<string>Virtual</string>', '<string>Physical</string>');
      final stick = parseExternalDrives(
        fixture('diskutil_list_image.plist'),
        (id) => info,
      ).single;
      expect(stick.kind, DriveKind.usbStick);
      expect(stick.name, 'USB');
      expect(stick.sizeBytes, 67108864);
      expect(stick.filesystem, 'MS-DOS (FAT32)');
      expect(stick.volumeName, 'AJIANTEST');
      expect(stick.mountPoints, ['/Volumes/AJIANTEST']);
    });

    test('the internal disk is left out whatever the list says', () {
      final info = fixture('diskutil_info_disk4.plist').replaceFirst(
        RegExp(r'<key>Internal</key>\s*<false/>'),
        '<key>Internal</key><true/>',
      );
      final drives = parseExternalDrives(
        fixture('diskutil_list_card.plist'),
        (id) => id == 'disk4' ? info : fixture('diskutil_info_$id.plist'),
      );
      expect(drives, isEmpty);
    });

    test('missing details and broken output do not throw', () {
      final bare = parseExternalDrives(
        fixture('diskutil_list_card.plist'),
        (id) => null,
      ).single;
      expect(bare.name, 'disk4');
      expect(bare.sizeBytes, 31914983424);
      expect(bare.filesystem, isNull);
      expect(bare.kind, DriveKind.external);

      expect(parseExternalDrives('', (id) => null), isEmpty);
      expect(parseExternalDrives('<plist><dict>', (id) => null), isEmpty);
      expect(
        parseExternalDrives('<plist><array/></plist>', (_) => null),
        isEmpty,
      );
      // A name that is not a whole disk never becomes a device path.
      const odd =
          '<plist><dict><key>AllDisksAndPartitions</key><array><dict>'
          '<key>DeviceIdentifier</key><string>disk4; rm -rf /</string>'
          '</dict></array></dict></plist>';
      expect(parseExternalDrives(odd, (id) => null), isEmpty);
      expect(
        parseExternalDrives(
          fixture('diskutil_list_card.plist'),
          (id) => 'not a plist',
        ).single.name,
        'disk4',
      );
    });
  });

  group('parsePlist', () {
    test('reads the kinds diskutil uses', () {
      final value = parsePlist(
        '<?xml version="1.0"?><plist version="1.0"><dict>'
        '<key>a &amp; b</key><string>x &lt; y</string>'
        '<key>n</key><integer>42</integer><key>r</key><real>1.5</real>'
        '<key>t</key><true/><key>f</key><false/>'
        '<key>list</key><array><string>one</string><dict/></array>'
        '<key>empty</key><string></string>'
        '</dict></plist>',
      );
      expect(value, {
        'a & b': 'x < y',
        'n': 42,
        'r': 1.5,
        't': true,
        'f': false,
        'list': ['one', <String, Object?>{}],
        'empty': '',
      });
    });

    test('refuses what is not a property list', () {
      for (final bad in [
        '',
        'hello',
        '<plist>',
        '<plist><dict><string>no key</string></dict></plist>',
        '<plist><dict><key>k</key></dict></plist>',
        '<plist><string>never closed',
        '<plist>${'<array>' * 100}',
      ]) {
        expect(() => parsePlist(bad), throwsFormatException, reason: bad);
      }
    });
  });

  test('free space is read from df', () {
    const output =
        'Filesystem   1024-blocks      Used Available Capacity iused     '
        'ifree %iused  Mounted on\n'
        '/dev/disk3s5   239362496 165744088  46955880    78% 1858954 '
        '469558800    0%   /System/Volumes/Data\n';
    expect(parseFreeBytes(output), 46955880 * 1024);
    expect(parseFreeBytes(''), isNull);
    expect(parseFreeBytes('df: /nowhere: No such file or directory'), isNull);
  });

  test('a folder on the drive itself is recognised', () {
    const mounts = ['/Volumes/KARTU'];
    expect(isBelowAny('/Volumes/KARTU', mounts), isTrue);
    expect(isBelowAny('/Volumes/KARTU/Salinan', mounts), isTrue);
    expect(isBelowAny('/Volumes/KARTU2', mounts), isFalse);
    expect(isBelowAny('/Users/x/Documents', mounts), isFalse);
    expect(isBelowAny('/Users/x', const ['/']), isFalse);
  });

  test('the image is named after the drive', () {
    final at = DateTime(2026, 12, 9, 8, 5);
    expect(
      imageFileName(
        const ExternalDrive(
          id: 'disk4',
          name: 'STORAGE DEVICE',
          sizeBytes: 1,
          kind: DriveKind.sdCard,
          volumeName: 'KARTU: A/B',
        ),
        at,
      ),
      'KARTU_ A_B 2026-12-09 0805.img',
    );
    expect(isImageFile('/x/card.IMG'), isTrue);
    expect(isImageFile('/x/card.dmg'), isTrue);
    expect(isImageFile('/x/photo.jpg'), isFalse);
    expect(isImageFile('/x/noextension'), isFalse);
  });
}
