import 'dart:async';
import 'dart:math' as math;

import 'engine.dart';
import 'mock_data.dart';
import 'mock_scene.dart';

/// An [Engine] with made-up disks, for building and testing the interface.
///
/// Everything is generated from [seed], so two runs show the same files.
/// It reads no disk, writes no file and uses no network.
class MockEngine implements Engine {
  MockEngine({
    this.seed = 7,
    this.tick = const Duration(milliseconds: 140),
    this.scanTicks = 64,
    this.restoreTicks = 40,
    bool samples = true,
    DateTime Function()? clock,
  }) : _clock = clock ?? DateTime.now,
       _sources = samples ? [...mockSources] : [] {
    if (!samples) return;
    _addSaved('s-sony', MockProfile.cameraCard, mockSources[0], 0);
    _addSaved('s-skripsi', MockProfile.thesisFlashDrive, mockSources[1], 3);
    _addSaved('s-keluarga', MockProfile.familyDrive, mockSources[2], 11);
  }

  final int seed;

  /// The time between two steps of a scan, a restore or a repair.
  final Duration tick;
  final int scanTicks;
  final int restoreTicks;
  final DateTime Function() _clock;

  /// Without `samples` the engine starts with no drives and no sessions,
  /// as a first run of the app does.
  final List<Source> _sources;
  final _sourceEvents = StreamController<List<Source>>.broadcast();
  final Map<String, Source> _drives = {};
  final Map<String, _Session> _sessions = {};
  final Set<Timer> _timers = {};
  int _nextSession = 1;
  bool _disposed = false;

  static final _savedAt = DateTime.utc(2026, 12, 8, 14, 20);

  void _addSaved(String id, MockProfile profile, Source source, int daysAgo) {
    final items = generateItems(profile, seed);
    final at = _savedAt.subtract(Duration(days: daysAgo));
    _sessions[id] =
        _Session(
            id: id,
            name: sessionNameOf(profile),
            source: source,
            all: items,
            startedAt: at.subtract(const Duration(minutes: 38)),
            totalTicks: 1,
            fsTicks: 1,
          )
          ..tickNow = 1
          ..status = ScanStatus.finished
          ..finishedAt = at;
  }

  @override
  bool get isSimulated => true;

  @override
  bool isSimulatedSession(String sessionId) => true;

  @override
  Stream<List<Source>> watchSources() {
    late StreamController<List<Source>> out;
    StreamSubscription<List<Source>>? sub;
    out = StreamController<List<Source>>(
      onListen: () {
        out.add(List.unmodifiable(_sources));
        sub = _sourceEvents.stream.listen(out.add);
      },
      onCancel: () => sub?.cancel(),
    );
    return out.stream;
  }

  @override
  Future<Source> openImage(String path) async {
    final name = path.split(RegExp(r'[/\\]')).last;
    final source = Source(
      id: 'image:$path',
      kind: SourceKind.imageFile,
      medium: Medium.image,
      model: name,
      sizeBytes: 32 * 1000 * 1000 * 1000,
      chance: Chance.unknown,
      label: path,
      imagePath: path,
    );
    _sources
      ..removeWhere((s) => s.id == source.id)
      ..add(source);
    _sourceEvents.add(List.unmodifiable(_sources));
    return source;
  }

  /// Drives are added without showing up as sources; scanning one has no
  /// prompt to wait for.
  @override
  Future<Source> addDrive(Source drive) async {
    _drives[drive.id] = drive;
    return drive;
  }

  @override
  Future<SessionInfo> startScan(ScanRequest request) async {
    final source =
        _drives[request.sourceId] ??
        _sources.firstWhere((s) => s.id == request.sourceId);
    final profile = profileOf(source);
    var all = generateItems(
      profile,
      seed,
    ).where((m) => request.kinds.contains(m.item.kind)).toList();
    if (!request.deep) {
      all = all.where((m) => m.item.origin == Origin.filesystem).toList();
    }
    final hasCarved = all.any((m) => m.item.origin == Origin.carved);
    final total = math.max(4, request.deep ? scanTicks : scanTicks ~/ 3);
    final session = _Session(
      id: 's-new-${_nextSession++}',
      name: sessionNameOf(profile),
      source: source,
      all: all,
      startedAt: _clock(),
      deep: request.deep,
      totalTicks: total,
      fsTicks: hasCarved ? math.max(1, total ~/ 6) : total - 3,
    );
    _sessions[session.id] = session;
    _run(session);
    return session.info;
  }

  void _run(_Session session) {
    session.timer?.cancel();
    final timer = Timer.periodic(tick, (timer) {
      session.tickNow++;
      session.invalidate();
      if (session.tickNow >= session.totalTicks) {
        session
          ..status = ScanStatus.finished
          ..finishedAt = _clock();
        timer.cancel();
        _timers.remove(timer);
      }
      session.emit(tick);
    });
    session.timer = timer;
    _timers.add(timer);
  }

  _Session _of(String id) {
    final session = _sessions[id];
    if (session == null) throw StateError('No session $id');
    return session;
  }

  @override
  Stream<ScanProgress> watchScan(String sessionId) {
    final session = _of(sessionId);
    late StreamController<ScanProgress> out;
    StreamSubscription<ScanProgress>? sub;
    out = StreamController<ScanProgress>(
      onListen: () {
        out.add(session.progress(tick));
        sub = session.events.stream.listen(out.add);
      },
      onCancel: () => sub?.cancel(),
    );
    return out.stream;
  }

  @override
  Future<void> pauseScan(String sessionId) async {
    final session = _of(sessionId);
    if (session.status != ScanStatus.running) return;
    session.timer?.cancel();
    _timers.remove(session.timer);
    session.status = ScanStatus.paused;
    session.emit(tick);
  }

  @override
  Future<void> resumeScan(String sessionId) async {
    final session = _of(sessionId);
    if (session.status != ScanStatus.paused) return;
    session.status = ScanStatus.running;
    _run(session);
    session.emit(tick);
  }

  @override
  Future<void> stopScan(String sessionId) async {
    final session = _of(sessionId);
    if (session.status == ScanStatus.finished ||
        session.status == ScanStatus.stopped) {
      return;
    }
    session.timer?.cancel();
    _timers.remove(session.timer);
    session
      ..status = ScanStatus.stopped
      ..finishedAt = _clock()
      ..invalidate();
    session.emit(tick);
  }

  @override
  Future<void> cancelScan(String sessionId) async {
    await stopScan(sessionId);
    _sessions.remove(sessionId);
  }

  @override
  Future<void> releaseDrive(String sessionId) async =>
      _of(sessionId).driveReleased = true;

  @override
  Future<List<SessionInfo>> sessions() async {
    final list = _sessions.values.map((s) => s.info).toList()
      ..sort((a, b) => b.startedAt.compareTo(a.startedAt));
    return list;
  }

  @override
  Future<SessionInfo> session(String sessionId) async => _of(sessionId).info;

  @override
  Future<ItemPage> items(
    String sessionId,
    ItemQuery query, {
    required int offset,
    required int limit,
  }) async {
    final session = _of(sessionId);
    final matches = session.matching(query);
    final end = math.min(matches.length, offset + limit);
    return ItemPage(
      offset: offset,
      total: matches.length,
      items: [
        for (var i = math.min(offset, end); i < end; i++)
          session.view(matches[i]),
      ],
    );
  }

  @override
  Future<ResultCounts> counts(String sessionId, ItemQuery query) async {
    final session = _of(sessionId);
    final matches = session.matching(query);
    var bytes = 0;
    for (final i in matches) {
      bytes += session.all[i].item.size;
    }
    final byBadge = <Badge, int>{};
    for (final i in session.matching(query.copyWith(badges: const {}))) {
      final badge = session.view(i).badge;
      byBadge[badge] = (byBadge[badge] ?? 0) + 1;
    }
    final byKind = <Kind, int>{};
    for (final i in session.matching(query.copyWith(kinds: const {}))) {
      final kind = session.all[i].item.kind;
      byKind[kind] = (byKind[kind] ?? 0) + 1;
    }
    return ResultCounts(
      total: matches.length,
      bytes: bytes,
      byBadge: byBadge,
      byKind: byKind,
    );
  }

  @override
  Future<FolderTree> folders(String sessionId) async {
    final session = _of(sessionId);
    final counts = <String, int>{};
    var without = 0;
    for (var i = 0; i < session.revealed; i++) {
      final folder = session.all[i].item.folder?.value;
      if (folder == null) {
        without++;
        continue;
      }
      final parts = folder.split('/');
      for (var depth = 1; depth <= parts.length; depth++) {
        final path = parts.sublist(0, depth).join('/');
        counts[path] = (counts[path] ?? 0) + 1;
      }
    }
    List<FolderNode> below(String? parent) {
      final depth = parent == null ? 1 : parent.split('/').length + 1;
      final paths = counts.keys.where(
        (p) =>
            p.split('/').length == depth &&
            (parent == null || p.startsWith('$parent/')),
      );
      return [
        for (final path in paths.toList()..sort())
          FolderNode(
            path: path,
            name: path.split('/').last,
            count: counts[path]!,
            children: below(path),
          ),
      ];
    }

    return FolderTree(
      total: session.revealed,
      roots: below(null),
      withoutFolder: without,
    );
  }

  @override
  Future<List<DayBucket>> timeline(String sessionId) async {
    final session = _of(sessionId);
    final days = <DateTime, int>{};
    for (var i = 0; i < session.revealed; i++) {
      final day = session.all[i].day;
      days[day] = (days[day] ?? 0) + 1;
    }
    return [
      for (final day in days.keys.toList()..sort())
        DayBucket(day: day, count: days[day]!),
    ];
  }

  @override
  Future<List<SmartCollection>> collections(String sessionId) async {
    final session = _of(sessionId);
    final events = <DateTime, List<int>>{};
    final cameras = <String, int>{};
    var whatsapp = 0, screenshots = 0, documents = 0;
    for (var i = 0; i < session.revealed; i++) {
      final m = session.all[i];
      if (m.whatsapp) whatsapp++;
      if (m.screenshot) screenshots++;
      if (m.item.kind == Kind.document) documents++;
      final device = m.device;
      if (device != null) {
        cameras[device] = (cameras[device] ?? 0) + 1;
        final e = events.putIfAbsent(m.day, () => [0, 0]);
        e[m.item.kind == Kind.video ? 1 : 0]++;
      }
    }
    final days =
        events.keys.where((d) => events[d]![0] + events[d]![1] >= 40).toList()
          ..sort(
            (a, b) => (events[b]![0] + events[b]![1]).compareTo(
              events[a]![0] + events[a]![1],
            ),
          );
    return [
      for (final day in days.take(4))
        SmartCollection(
          id: 'event:${day.millisecondsSinceEpoch}',
          type: CollectionType.event,
          count: events[day]![0] + events[day]![1],
          day: day,
          photos: events[day]![0],
          videos: events[day]![1],
        ),
      for (final camera in cameras.keys.where((c) => cameras[c]! >= 20))
        SmartCollection(
          id: 'camera:$camera',
          type: CollectionType.camera,
          count: cameras[camera]!,
          label: camera,
        ),
      if (whatsapp > 0)
        SmartCollection(
          id: 'whatsapp',
          type: CollectionType.whatsapp,
          count: whatsapp,
        ),
      if (screenshots > 0)
        SmartCollection(
          id: 'screenshots',
          type: CollectionType.screenshots,
          count: screenshots,
        ),
      if (documents > 0)
        SmartCollection(
          id: 'documents',
          type: CollectionType.documents,
          count: documents,
        ),
    ];
  }

  @override
  Future<ItemDetail> detail(String sessionId, int itemId) async {
    final session = _of(sessionId);
    final m = session.all[itemId];
    final item = session.view(itemId);
    final media = item.kind == Kind.photo || item.kind == Kind.video;
    final device = m.device;
    return ItemDetail(
      item: item,
      checkDepth: switch (item.health) {
        Health.unknown => CheckDepth.none,
        Health.intact || Health.partial => CheckDepth.full,
        Health.damaged => CheckDepth.structure,
      },
      takenAt: media && device != null
          ? Sourced(m.taken, Provenance.content)
          : null,
      device: device == null ? null : Sourced(device, Provenance.content),
      width: media ? (item.kind == Kind.video ? 3840 : 6000) : null,
      height: media ? (item.kind == Kind.video ? 2160 : 4000) : null,
      deletedAt: m.deletedAt,
      repairHint: item.repairable ? m.repairHint : null,
      fragments: m.fragments,
    );
  }

  PreviewImage? _picture(_Session session, int itemId, int side, int frame) {
    final m = session.all[itemId];
    final item = session.view(itemId);
    if (item.health == Health.damaged) return null;
    final video = item.kind == Kind.video;
    final width = side;
    final height = video ? side * 9 ~/ 16 : side * 2 ~/ 3;
    return paintScene(
      seed: m.seed,
      kind: item.kind,
      width: width,
      height: height,
      // A partial video shows its first frames whole; a partial photo
      // shows where the data ends.
      intactFraction: video ? 1 : item.intactFraction ?? 1,
      frame: frame,
    );
  }

  @override
  Future<PreviewImage?> thumbnail(
    String sessionId,
    int itemId, {
    int maxSide = 160,
  }) async => _picture(_of(sessionId), itemId, math.min(maxSide, 160), 0);

  @override
  Future<PreviewImage?> preview(
    String sessionId,
    int itemId, {
    int frame = 0,
  }) async => _picture(_of(sessionId), itemId, 480, frame);

  /// The items [request] would write, and what had to be left out.
  ({List<FoundItem> write, int partialAvailable, int partialLeft}) _resolve(
    RestoreRequest request,
  ) {
    final session = _of(request.sessionId);
    final chosen = <FoundItem>[];
    var partialAvailable = 0, partialLeft = 0;
    for (final i in session.matching(request.query)) {
      final item = session.view(i);
      if (item.health == Health.partial) partialAvailable++;
      if (!request.selection.contains(item)) continue;
      if (item.health == Health.partial && !request.includePartial) {
        partialLeft++;
        continue;
      }
      chosen.add(item);
    }
    return (
      write: chosen,
      partialAvailable: partialAvailable,
      partialLeft: partialLeft,
    );
  }

  static int _bytes(Iterable<FoundItem> items) =>
      items.fold(0, (sum, item) => sum + item.size);

  @override
  Future<RestorePlan> planRestore(RestoreRequest request) async {
    final all = _resolve(request);
    final bytes = _bytes(all.write);
    return RestorePlan(
      count: all.write.length,
      bytes: bytes,
      intactCount: all.write.where((i) => i.health == Health.intact).length,
      partialCount: all.write.where((i) => i.health == Health.partial).length,
      partialAvailable: all.partialAvailable,
      // About 40 MB per second to an external drive.
      estimate: Duration(seconds: (bytes / 40e6).ceil()),
    );
  }

  @override
  Stream<RestoreProgress> restore(RestoreRequest request, String destination) {
    final resolved = _resolve(request);
    final files = resolved.write;
    final total = _bytes(files);
    final session = _of(request.sessionId);
    final day = _clock();
    final folder = [
      destination,
      'Ajian ${day.year}-${day.month.toString().padLeft(2, '0')}-'
          '${day.day.toString().padLeft(2, '0')} ${session.name}',
    ].join(destination.contains('\\') ? '\\' : '/');
    late StreamController<RestoreProgress> out;
    Timer? timer;
    var step = 0;
    out = StreamController<RestoreProgress>(
      onListen: () {
        out.add(
          RestoreProgress(
            filesDone: 0,
            filesTotal: files.length,
            bytesDone: 0,
            bytesTotal: total,
          ),
        );
        timer = Timer.periodic(tick, (t) {
          step++;
          final done = step >= restoreTicks;
          final filesDone = done
              ? files.length
              : files.length * step ~/ restoreTicks;
          out.add(
            RestoreProgress(
              filesDone: filesDone,
              filesTotal: files.length,
              bytesDone: done ? total : _bytes(files.take(filesDone)),
              bytesTotal: total,
              currentName: filesDone < files.length
                  ? files[filesDone].name?.value
                  : null,
              summary: done
                  ? RestoreSummary(
                      saved: files.length,
                      verified: files.length,
                      bytes: total,
                      folder: folder,
                      skipped: {
                        if (resolved.partialLeft > 0)
                          SkipReason.partialNotIncluded: resolved.partialLeft,
                      },
                    )
                  : null,
            ),
          );
          if (done) {
            t.cancel();
            _timers.remove(t);
            unawaited(out.close());
          }
        });
        _timers.add(timer!);
      },
      onCancel: () {
        timer?.cancel();
        _timers.remove(timer);
      },
    );
    return out.stream;
  }

  @override
  Stream<RepairProgress> repairVideo(String path, {String? referencePath}) {
    const steps = 24;
    const duration = Duration(minutes: 4, seconds: 18);
    late StreamController<RepairProgress> out;
    Timer? timer;
    var step = 0;
    out = StreamController<RepairProgress>(
      onListen: () {
        out.add(const RepairProgress(stage: RepairStage.reading, fraction: 0));
        timer = Timer.periodic(tick, (t) {
          step++;
          if (step >= steps) {
            out.add(
              const RepairProgress(
                stage: RepairStage.done,
                fraction: 1,
                playable: duration,
                duration: duration,
              ),
            );
            t.cancel();
            _timers.remove(t);
            unawaited(out.close());
            return;
          }
          out.add(
            RepairProgress(
              stage: step < steps ~/ 3
                  ? RepairStage.reading
                  : step < steps * 3 ~/ 4
                  ? RepairStage.rebuilding
                  : RepairStage.checking,
              fraction: step / steps,
            ),
          );
        });
        _timers.add(timer!);
      },
      onCancel: () {
        timer?.cancel();
        _timers.remove(timer);
      },
    );
    return out.stream;
  }

  @override
  Future<void> dispose() async {
    if (_disposed) return;
    _disposed = true;
    for (final timer in _timers.toList()) {
      timer.cancel();
    }
    _timers.clear();
    for (final session in _sessions.values) {
      unawaited(session.events.close());
    }
    unawaited(_sourceEvents.close());
  }
}

class _Session {
  _Session({
    required this.id,
    required this.name,
    required this.source,
    required this.all,
    required this.startedAt,
    required this.totalTicks,
    this.deep = true,
    required this.fsTicks,
  }) : fsCount = all.where((m) => m.item.origin == Origin.filesystem).length;

  final String id;
  final String name;
  final Source source;
  final List<MockItem> all;
  final DateTime startedAt;
  final int totalTicks;
  final bool deep;

  /// The steps in which the filesystem pass finds its files.
  final int fsTicks;
  final int fsCount;
  final events = StreamController<ScanProgress>.broadcast();
  final Map<String, List<int>> _cache = {};

  int tickNow = 0;
  ScanStatus status = ScanStatus.running;
  DateTime? finishedAt;
  Timer? timer;

  /// The last steps only finish the health check.
  int get _deepEnd => math.max(fsTicks, totalTicks - 3);

  /// How many items the scan has found so far.
  int get revealed {
    if (status == ScanStatus.finished) return all.length;
    if (tickNow <= fsTicks) return fsCount * tickNow ~/ fsTicks;
    final span = math.max(1, _deepEnd - fsTicks);
    final step = math.min(tickNow, _deepEnd) - fsTicks;
    return fsCount + (all.length - fsCount) * step ~/ span;
  }

  /// How many of them the health check has finished. It runs behind.
  int get checked {
    if (status == ScanStatus.finished) return all.length;
    return math.max(0, revealed - math.min(150, all.length ~/ 10));
  }

  ScanStage get stage {
    if (status == ScanStatus.finished) return ScanStage.done;
    if (tickNow <= fsTicks) return ScanStage.filesystem;
    return tickNow < _deepEnd ? ScanStage.deep : ScanStage.healthCheck;
  }

  FoundItem view(int index) {
    final item = all[index].item;
    return index < checked ? item : item.withHealth(Health.unknown);
  }

  void invalidate() => _cache.clear();

  void emit(Duration tick) {
    if (!events.isClosed) events.add(progress(tick));
  }

  ScanProgress progress(Duration tick) {
    final found = <Kind, int>{};
    final shown = revealed;
    for (var i = 0; i < shown; i++) {
      final kind = all[i].item.kind;
      found[kind] = (found[kind] ?? 0) + 1;
    }
    final done = status == ScanStatus.finished;
    return ScanProgress(
      sessionId: id,
      stage: stage,
      status: status,
      bytesDone: done
          ? source.sizeBytes
          : source.sizeBytes ~/ totalTicks * tickNow,
      bytesTotal: source.sizeBytes,
      found: found,
      checked: checked,
      deep: deep,
      remaining: status == ScanStatus.running
          ? tick * (totalTicks - tickNow)
          : null,
    );
  }

  bool driveReleased = false;

  SessionInfo get info {
    final shown = revealed;
    final limit = checked;
    var intact = 0;
    final kinds = <Kind, int>{};
    for (var i = 0; i < shown; i++) {
      final item = all[i].item;
      if (i < limit && item.health == Health.intact) intact++;
      kinds[item.kind] = (kinds[item.kind] ?? 0) + 1;
    }
    Kind? dominant;
    for (final entry in kinds.entries) {
      if (shown > 0 && entry.value * 10 >= shown * 9) dominant = entry.key;
    }
    return SessionInfo(
      id: id,
      name: name,
      source: source,
      startedAt: startedAt,
      finishedAt: finishedAt,
      itemCount: shown,
      intactCount: intact,
      status: status,
      dominantKind: dominant,
      driveMissing: driveReleased,
    );
  }

  /// The indexes of the found items that match [query], sorted.
  List<int> matching(ItemQuery query) =>
      _cache.putIfAbsent(query.key, () => _filter(query));

  List<int> _filter(ItemQuery query) {
    final text = query.text.trim().toLowerCase();
    final folder = query.folder;
    final collection = query.collectionId;
    final result = <int>[];
    final shown = revealed;
    for (var i = 0; i < shown; i++) {
      final m = all[i];
      final item = m.item;
      if (query.kinds.isNotEmpty && !query.kinds.contains(item.kind)) continue;
      if (query.state != null && item.state != query.state) continue;
      final itemFolder = item.folder?.value;
      if (query.withoutFolder && itemFolder != null) continue;
      if (folder != null &&
          itemFolder != folder &&
          !(itemFolder?.startsWith('$folder/') ?? false)) {
        continue;
      }
      if (query.day != null && m.day != query.day) continue;
      if (text.isNotEmpty &&
          !(item.name?.value.toLowerCase().contains(text) ?? false) &&
          !(itemFolder?.toLowerCase().contains(text) ?? false)) {
        continue;
      }
      if (collection != null && !_inCollection(m, collection)) continue;
      if (query.badges.isNotEmpty && !query.badges.contains(view(i).badge)) {
        continue;
      }
      result.add(i);
    }
    final compare = _comparator(query.sort);
    if (compare != null) {
      result.sort((a, b) => query.ascending ? compare(a, b) : compare(b, a));
    } else if (!query.ascending) {
      return result.reversed.toList();
    }
    return result;
  }

  bool _inCollection(MockItem m, String id) {
    if (id == 'whatsapp') return m.whatsapp;
    if (id == 'screenshots') return m.screenshot;
    if (id == 'documents') return m.item.kind == Kind.document;
    if (id.startsWith('camera:')) return m.device == id.substring(7);
    if (id.startsWith('event:')) {
      return m.device != null &&
          m.day.millisecondsSinceEpoch.toString() == id.substring(6);
    }
    return false;
  }

  int Function(int, int)? _comparator(SortKey key) => switch (key) {
    SortKey.found => null,
    SortKey.name =>
      (a, b) => (all[a].item.name?.value ?? '￿').toLowerCase().compareTo(
        (all[b].item.name?.value ?? '￿').toLowerCase(),
      ),
    SortKey.date => (a, b) => all[a].taken.compareTo(all[b].taken),
    SortKey.size => (a, b) => all[a].item.size.compareTo(all[b].item.size),
    SortKey.health => (a, b) => view(
      a,
    ).badge.index.compareTo(view(b).badge.index),
  };
}
