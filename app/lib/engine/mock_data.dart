import 'dart:math' as math;

import 'models.dart';

/// A generated item, with the extra facts the mock needs for details,
/// collections and pictures.
class MockItem {
  MockItem({
    required this.item,
    required this.taken,
    required this.seed,
    this.device,
    this.whatsapp = false,
    this.screenshot = false,
    this.repairHint,
    this.fragments = 1,
    this.deletedAt,
  });

  final FoundItem item;
  final DateTime taken;
  final int seed;
  final String? device;
  final bool whatsapp;
  final bool screenshot;
  final RepairHint? repairHint;
  final int fragments;
  final Sourced<DateTime>? deletedAt;

  DateTime get day => DateTime.utc(taken.year, taken.month, taken.day);
}

/// Which made-up disk to generate.
enum MockProfile { cameraCard, thesisFlashDrive, familyDrive, systemSsd }

const _gb = 1000 * 1000 * 1000;
const _mb = 1000 * 1000;
const _kb = 1000;

/// The drives the mock shows as connected.
const mockSources = <Source>[
  Source(
    id: 'sd',
    kind: SourceKind.sdCard,
    medium: Medium.flash,
    model: 'SanDisk Extreme',
    sizeBytes: 64 * _gb,
    chance: Chance.good,
    label: 'SONY_A7',
    filesystem: 'exFAT',
    mountPoints: ['/Volumes/SONY_A7', 'E:\\'],
  ),
  Source(
    id: 'flash',
    kind: SourceKind.flashDrive,
    medium: Medium.flash,
    model: 'Kingston DataTraveler',
    sizeBytes: 32 * _gb,
    chance: Chance.good,
    label: 'SKRIPSI',
    filesystem: 'FAT32',
    mountPoints: ['/Volumes/SKRIPSI', 'F:\\'],
  ),
  Source(
    id: 'hdd',
    kind: SourceKind.externalDrive,
    medium: Medium.hdd,
    model: 'WD Elements',
    sizeBytes: 1000 * _gb,
    chance: Chance.good,
    label: 'Elements',
    filesystem: 'NTFS',
    mountPoints: ['/Volumes/Elements', 'G:\\'],
  ),
  Source(
    id: 'system',
    kind: SourceKind.internalDrive,
    medium: Medium.ssd,
    model: 'Samsung 980',
    sizeBytes: 512 * _gb,
    chance: Chance.lowTrim,
    label: 'C:',
    filesystem: 'NTFS',
    trim: true,
    mountPoints: ['/', 'C:\\'],
  ),
];

MockProfile profileOf(Source source) => switch (source.kind) {
  SourceKind.sdCard || SourceKind.imageFile => MockProfile.cameraCard,
  SourceKind.flashDrive => MockProfile.thesisFlashDrive,
  SourceKind.externalDrive => MockProfile.familyDrive,
  SourceKind.internalDrive => MockProfile.systemSsd,
};

String sessionNameOf(MockProfile profile) => switch (profile) {
  MockProfile.cameraCard => 'Kartu SD Sony A7',
  MockProfile.thesisFlashDrive => 'Flashdisk skripsi',
  MockProfile.familyDrive => 'HDD foto keluarga',
  MockProfile.systemSsd => 'PC ini (C:)',
};

/// Builds the items of a made-up disk. Items the filesystem still
/// describes come first, carved ones after, which is the order a scan
/// finds them in.
List<MockItem> generateItems(MockProfile profile, int seed) {
  final g = _Generator(math.Random(seed ^ profile.index * 7919));
  switch (profile) {
    case MockProfile.cameraCard:
      g
        ..photos('DCIM/100MSDCF', 812, _cardDays.sublist(0, 3), _sony, 9001)
        ..photos('DCIM/101MSDCF', 392, _cardDays.sublist(3), _sony, 9813)
        ..videos('PRIVATE/M4ROOT/CLIP', 64, _cardDays, _sony)
        ..documents('Dokumen', 38, _cardDays, _workTitles)
        ..carved(Kind.photo, 962, _cardDays, _sony)
        ..carved(Kind.video, 150, _cardDays, _sony);
    case MockProfile.thesisFlashDrive:
      g
        ..documents('Skripsi', 34, _thesisDays, _thesisTitles)
        ..documents('Skripsi/Lampiran', 22, _thesisDays, _workTitles)
        ..documents('Kuliah/Semester 7', 30, _thesisDays, _workTitles);
    case MockProfile.familyDrive:
      g
        ..photos('Foto/2019 Lebaran', 410, _familyDays.sublist(0, 2), _canon, 1)
        ..photos(
          'Foto/2021 Ulang tahun Kirana',
          286,
          [_familyDays[2]],
          _iphone,
          2201,
        )
        ..photos(
          'Foto/2023 Liburan Bali',
          534,
          _familyDays.sublist(3),
          _iphone,
          5120,
        )
        ..whatsapp('WhatsApp/Media/WhatsApp Images', 240, _familyDays)
        ..screenshots('Screenshots', 96, _familyDays)
        ..videos('Video', 48, _familyDays, _iphone)
        ..documents('Dokumen', 52, _familyDays, _workTitles)
        ..carved(Kind.photo, 264, _familyDays, _samsung);
    case MockProfile.systemSsd:
      g.recycleBin(64, _thesisDays);
  }
  return g.items;
}

const _sony = 'Sony ILCE-7M3';
const _canon = 'Canon EOS M50';
const _iphone = 'iPhone 13';
const _samsung = 'Samsung Galaxy A54';

final _cardDays = [
  DateTime.utc(2024, 8, 17),
  DateTime.utc(2024, 8, 18),
  DateTime.utc(2024, 9, 2),
  DateTime.utc(2024, 10, 12),
  DateTime.utc(2024, 11, 23),
  DateTime.utc(2024, 12, 1),
];

final _familyDays = [
  DateTime.utc(2019, 6, 5),
  DateTime.utc(2019, 6, 6),
  DateTime.utc(2021, 3, 14),
  DateTime.utc(2023, 7, 2),
  DateTime.utc(2023, 7, 3),
  DateTime.utc(2023, 7, 5),
];

final _thesisDays = [
  DateTime.utc(2026, 9, 14),
  DateTime.utc(2026, 10, 3),
  DateTime.utc(2026, 11, 20),
  DateTime.utc(2026, 12, 1),
];

const _thesisTitles = [
  'Bab 1 Pendahuluan',
  'Bab 2 Tinjauan Pustaka',
  'Bab 3 Metode',
  'Bab 4 Hasil dan Pembahasan',
  'Bab 5 Penutup',
  'Daftar Pustaka',
  'Proposal Skripsi',
  'Revisi Dosen Pembimbing',
  'Kuesioner Penelitian',
  'Data Responden',
  'Slide Sidang',
];

const _workTitles = [
  'Surat Lamaran',
  'Kontrak Sewa',
  'Laporan Keuangan',
  'Daftar Hadir',
  'Notulen Rapat',
  'Anggaran Acara',
  'Invoice',
  'Jadwal Kegiatan',
  'Rencana Perjalanan',
  'Catatan Kuliah',
];

const _docFormats = ['docx', 'docx', 'pdf', 'xlsx', 'pptx', 'pdf'];

class _Generator {
  _Generator(this.random);

  final math.Random random;
  final List<MockItem> items = [];

  DateTime _moment(List<DateTime> days, int index, int count) {
    // Items of a folder are spread over its days in order, as a camera
    // writes them.
    final day = days[(index * days.length) ~/ count];
    final perDay = (count / days.length).ceil();
    final slot = index % perDay;
    final seconds = 8 * 3600 + (slot * 10 * 3600) ~/ perDay;
    return day.add(Duration(seconds: seconds + random.nextInt(40)));
  }

  ({Health health, bool repairable, double? fraction}) _health(
    List<int> weights,
  ) {
    // Weights: intact, partial, repairable, broken.
    var roll = random.nextInt(weights.fold(0, (a, b) => a + b));
    for (var i = 0; i < weights.length; i++) {
      if (roll < weights[i]) {
        return switch (i) {
          0 => (health: Health.intact, repairable: false, fraction: null),
          1 => (
            health: Health.partial,
            repairable: false,
            fraction: 0.2 + random.nextInt(70) / 100,
          ),
          2 => (health: Health.damaged, repairable: true, fraction: null),
          _ => (health: Health.damaged, repairable: false, fraction: null),
        };
      }
      roll -= weights[i];
    }
    return (health: Health.intact, repairable: false, fraction: null);
  }

  void _add({
    required Kind kind,
    required int size,
    required DateTime taken,
    required List<int> weights,
    required Origin origin,
    String? name,
    Provenance nameFrom = Provenance.filesystem,
    String? folder,
    Provenance folderFrom = Provenance.filesystem,
    String? format,
    Provenance dateFrom = Provenance.filesystem,
    String? device,
    Duration? duration,
    bool whatsapp = false,
    bool screenshot = false,
    bool canExist = true,
    Sourced<DateTime>? deletedAt,
  }) {
    final existing =
        canExist && origin == Origin.filesystem && random.nextInt(100) < 14;
    final h = existing
        ? (health: Health.intact, repairable: false, fraction: null)
        : _health(weights);
    final fragments = origin == Origin.carved && kind == Kind.video
        ? 1 + random.nextInt(4)
        : 1;
    items.add(
      MockItem(
        item: FoundItem(
          id: items.length,
          size: size,
          kind: kind,
          state: existing ? ItemState.existing : ItemState.deleted,
          origin: origin,
          name: name == null ? null : Sourced(name, nameFrom),
          folder: folder == null ? null : Sourced(folder, folderFrom),
          format: format,
          modified: Sourced(taken, dateFrom),
          health: h.health,
          repairable: h.repairable,
          extentsCertain: origin == Origin.filesystem && random.nextInt(9) != 0,
          intactFraction: h.fraction,
          duration: duration,
        ),
        taken: taken,
        seed: random.nextInt(1 << 30),
        device: device,
        whatsapp: whatsapp,
        screenshot: screenshot,
        repairHint: h.repairable
            ? (fragments > 1 ? RepairHint.fragmented : RepairHint.missingIndex)
            : null,
        fragments: fragments,
        deletedAt: deletedAt,
      ),
    );
  }

  int _between(int low, int high) => low + random.nextInt(high - low);

  void photos(
    String folder,
    int count,
    List<DateTime> days,
    String device,
    int firstNumber,
  ) {
    for (var i = 0; i < count; i++) {
      final number = (firstNumber + i).toString().padLeft(5, '0');
      _add(
        kind: Kind.photo,
        name: device == _iphone
            ? 'IMG_${number.substring(1)}.HEIC'
            : 'DSC$number.JPG',
        folder: folder,
        format: device == _iphone ? 'heic' : 'jpg',
        size: device == _iphone
            ? _between(1800 * _kb, 4200 * _kb)
            : _between(18 * _mb, 26 * _mb),
        taken: _moment(days, i, count),
        weights: const [78, 10, 0, 12],
        origin: Origin.filesystem,
        device: device,
      );
    }
  }

  void videos(String folder, int count, List<DateTime> days, String device) {
    for (var i = 0; i < count; i++) {
      final seconds = _between(20, 620);
      _add(
        kind: Kind.video,
        name: 'C${(i + 1).toString().padLeft(4, '0')}.MP4',
        folder: folder,
        format: 'mp4',
        size: seconds * _between(3 * _mb, 6 * _mb),
        taken: _moment(days, i, count),
        weights: const [45, 25, 20, 10],
        origin: Origin.filesystem,
        device: device,
        duration: Duration(seconds: seconds),
      );
    }
  }

  void documents(
    String folder,
    int count,
    List<DateTime> days,
    List<String> titles,
  ) {
    for (var i = 0; i < count; i++) {
      final format = _docFormats[random.nextInt(_docFormats.length)];
      final title = titles[i % titles.length];
      final round = i ~/ titles.length;
      _add(
        kind: Kind.document,
        name: round == 0 ? '$title.$format' : '$title (${round + 1}).$format',
        folder: folder,
        format: format,
        size: _between(40 * _kb, 6 * _mb),
        taken: _moment(days, i, count),
        weights: const [85, 5, 0, 10],
        origin: Origin.filesystem,
      );
    }
  }

  void whatsapp(String folder, int count, List<DateTime> days) {
    for (var i = 0; i < count; i++) {
      final taken = _moment(days, i, count);
      _add(
        kind: Kind.photo,
        name:
            'IMG-${_compactDate(taken)}-WA${(i + 1).toString().padLeft(4, '0')}.jpg',
        folder: folder,
        format: 'jpg',
        size: _between(90 * _kb, 420 * _kb),
        taken: taken,
        weights: const [80, 8, 0, 12],
        origin: Origin.filesystem,
        whatsapp: true,
      );
    }
  }

  void screenshots(String folder, int count, List<DateTime> days) {
    for (var i = 0; i < count; i++) {
      final taken = _moment(days, i, count);
      _add(
        kind: Kind.photo,
        name: 'Screenshot_${_compactDate(taken)}-${_clock(taken, '')}.png',
        folder: folder,
        format: 'png',
        size: _between(300 * _kb, 2400 * _kb),
        taken: taken,
        weights: const [86, 6, 0, 8],
        origin: Origin.filesystem,
        screenshot: true,
      );
    }
  }

  /// Files found in raw data. Most photos and videos still carry their
  /// date and camera, so a name can be built; some carry nothing.
  void carved(Kind kind, int count, List<DateTime> days, String device) {
    for (var i = 0; i < count; i++) {
      final taken = _moment(days, i, count);
      final named = random.nextInt(10) < 7;
      final seconds = _between(15, 540);
      final video = kind == Kind.video;
      final extension = video ? 'mp4' : 'jpg';
      _add(
        kind: kind,
        name: named
            ? '${_isoDate(taken)} ${_clock(taken, '.')} $device.$extension'
            : null,
        nameFrom: Provenance.derived,
        format: extension,
        size: video
            ? seconds * _between(3 * _mb, 6 * _mb)
            : _between(17 * _mb, 25 * _mb),
        taken: taken,
        dateFrom: Provenance.content,
        weights: video ? const [30, 25, 30, 15] : const [55, 20, 0, 25],
        origin: Origin.carved,
        device: named ? device : null,
        duration: video ? Duration(seconds: seconds) : null,
      );
    }
  }

  /// What the Recycle Bin of a system drive still lists.
  void recycleBin(int count, List<DateTime> days) {
    const folders = [
      'Users/Rina/Documents',
      'Users/Rina/Desktop',
      'Users/Rina/Pictures',
    ];
    for (var i = 0; i < count; i++) {
      final taken = _moment(days, i, count);
      final photo = i % 3 == 2;
      final format = photo
          ? 'jpg'
          : _docFormats[random.nextInt(_docFormats.length)];
      _add(
        kind: photo ? Kind.photo : Kind.document,
        name: photo
            ? 'IMG_${(4100 + i).toString()}.jpg'
            : '${_workTitles[i % _workTitles.length]} ${i ~/ _workTitles.length + 1}.$format',
        nameFrom: Provenance.recycleBin,
        folder: folders[i % folders.length],
        folderFrom: Provenance.recycleBin,
        format: format,
        size: photo ? _between(2 * _mb, 5 * _mb) : _between(40 * _kb, 4 * _mb),
        taken: taken,
        weights: const [90, 4, 0, 6],
        origin: Origin.filesystem,
        canExist: false,
        deletedAt: Sourced(
          taken.add(Duration(days: 2 + random.nextInt(5))),
          Provenance.recycleBin,
        ),
      );
    }
  }
}

String _two(int value) => value.toString().padLeft(2, '0');

String _isoDate(DateTime t) => '${t.year}-${_two(t.month)}-${_two(t.day)}';

String _compactDate(DateTime t) => '${t.year}${_two(t.month)}${_two(t.day)}';

String _clock(DateTime t, String separator) =>
    [_two(t.hour), _two(t.minute), _two(t.second)].join(separator);
