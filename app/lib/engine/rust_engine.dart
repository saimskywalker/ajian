import 'dart:async';
import 'dart:io';
import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';
import 'package:path_provider/path_provider.dart';

import '../util/log.dart';
import 'engine.dart';
import 'native_bridge.dart';

/// The real engine, for disk image files and, on macOS, drives.
///
/// Every scan writes a session file into [sessionsFolder]; the results are
/// paged out of that file by the engine and are never held here. A drive is
/// read directly: the engine asks for the system's administrator
/// permission when its scan starts and keeps the drive open for the
/// session's previews and restores until it is released or the app ends.
///
/// What the engine cannot say yet is reported as unknown, never guessed.
/// Health comes from following each file's structure, without decoding it:
/// whole is [Health.intact], cut off is [Health.partial], and a format the
/// engine does not know stays [Health.unknown]. There are no smart
/// collections yet.
class RustEngine implements Engine {
  RustEngine({
    required this.bridge,
    Future<String> Function()? sessionsFolder,
    this.pollEvery = const Duration(milliseconds: 250),
    this.openDrivesDirectly = false,
    DateTime Function()? clock,
  }) : _sessionsFolder = sessionsFolder ?? _defaultSessionsFolder,
       _clock = clock ?? DateTime.now;

  /// The ids of this engine's sources and sessions start with these, so a
  /// router can tell them from another engine's.
  static const sourcePrefix = 'image:';
  static const drivePrefix = 'drive:';
  static const sessionPrefix = 'img-';

  /// The largest picture file that is read for a preview.
  static const maxPreviewBytes = 32 * 1024 * 1024;

  /// The most pixels a picture may have to be decoded here.
  static const _maxPixels = 64 * 1000 * 1000;
  static const _sessionSuffix = '.ajian';

  final NativeBridge bridge;
  final Future<String> Function() _sessionsFolder;
  final DateTime Function() _clock;

  /// How often a running scan or restore is asked for its state.
  final Duration pollEvery;

  /// Opens drives as this user, without the system's prompt. Only for
  /// tests, with a device the user may read anyway (a disk image attached
  /// with `hdiutil`).
  final bool openDrivesDirectly;

  final Map<String, Source> _sources = {};

  /// The drives added in this run, by source id. Only these can be scanned:
  /// a device node from an earlier run may be another drive now.
  final Map<String, Source> _drives = {};
  final _sourceEvents = StreamController<List<Source>>.broadcast();
  final Map<String, _Session> _sessions = {};
  final _pictures = _Gate(3);
  Future<void>? _saved;
  bool _disposed = false;

  static Future<String> _defaultSessionsFolder() async {
    final support = await getApplicationSupportDirectory();
    // On Linux it is relative when XDG_DATA_HOME is; the engine throws no
    // session away that is not named by its full path.
    return '${support.absolute.path}${Platform.pathSeparator}sessions';
  }

  bool ownsSource(String sourceId) =>
      sourceId.startsWith(sourcePrefix) || sourceId.startsWith(drivePrefix);
  bool ownsSession(String sessionId) => sessionId.startsWith(sessionPrefix);

  @override
  bool get isSimulated => false;

  @override
  bool isSimulatedSession(String sessionId) => false;

  @override
  Stream<List<Source>> watchSources() {
    late StreamController<List<Source>> out;
    StreamSubscription<List<Source>>? sub;
    out = StreamController<List<Source>>(
      onListen: () {
        out.add(List.unmodifiable(_sources.values));
        sub = _sourceEvents.stream.listen(out.add);
      },
      onCancel: () => sub?.cancel(),
    );
    return out.stream;
  }

  static Source _imageSource(String path, String name, int size) => Source(
    id: '$sourcePrefix$path',
    kind: SourceKind.imageFile,
    medium: Medium.image,
    model: name,
    sizeBytes: size,
    chance: Chance.unknown,
    label: path,
    imagePath: path,
  );

  /// A drive known only from a session of it, with the [kind] that was kept
  /// there.
  static Source _driveSource(
    String device,
    String name,
    int size,
    Object? kind,
  ) => Source(
    id: '$drivePrefix$device',
    kind:
        _driveKinds.entries
            .where((entry) => entry.value == kind)
            .firstOrNull
            ?.key ??
        SourceKind.externalDrive,
    medium: Medium.flash,
    model: name,
    sizeBytes: size,
    chance: Chance.unknown,
    devicePath: device,
  );

  /// The kinds of drives as the engine names them.
  static const _driveKinds = {
    SourceKind.sdCard: 'sd_card',
    SourceKind.flashDrive: 'usb_stick',
    SourceKind.externalDrive: 'external',
  };

  @override
  Future<Source> addDrive(Source drive) async {
    final device = drive.devicePath;
    if (device == null) throw ArgumentError.value(drive.id, 'drive');
    _drives[drive.id] = drive;
    return drive;
  }

  @override
  Future<Source> openImage(String path) async {
    final info = _map(
      await bridge.call({'method': 'open_image', 'path': path}),
    );
    final source = _imageSource(
      path,
      info['name'] as String,
      _int(info['size']),
    );
    _sources[source.id] = source;
    _sourceEvents.add(List.unmodifiable(_sources.values));
    return source;
  }

  /// Reads the session files of earlier runs, once.
  Future<void> _loadSaved() => _saved ??= () async {
    final folder = Directory(await _sessionsFolder());
    if (!folder.existsSync()) return;
    for (final file in folder.listSync().whereType<File>()) {
      final name = file.uri.pathSegments.last;
      if (!name.startsWith(sessionPrefix) || !name.endsWith(_sessionSuffix)) {
        continue;
      }
      final id = name.substring(0, name.length - _sessionSuffix.length);
      if (_sessions.containsKey(id)) continue;
      try {
        final info = _map(
          await bridge.call({'method': 'session_info', 'session': file.path}),
        );
        final started = _time(info['started']) ?? _clock();
        // A session that does not say when its scan ended was last changed
        // by it. Local time, like the time of a file.
        final ended = _time(info['ended'])?.toLocal();
        final finished = info['finished'] == true;
        final unsearched = _int(info['unsearched']);
        final device = info['device'];
        _sessions[id] =
            _Session(
                id: id,
                path: file.path,
                source: device is String
                    ? _driveSource(
                        device,
                        info['name'] as String,
                        _int(info['size']),
                        info['drive_kind'],
                      )
                    : _imageSource(
                        info['image'] as String,
                        info['name'] as String,
                        _int(info['size']),
                      ),
                startedAt: started,
                progress: ScanProgress(
                  sessionId: id,
                  stage: ScanStage.done,
                  status: finished ? ScanStatus.finished : ScanStatus.stopped,
                  bytesDone: _int(info['size']) - unsearched,
                  bytesTotal: _int(info['size']),
                  found: _kindCounts(info['found']),
                  checked: 0,
                  deep: info['deep'] != false,
                  unsearched: unsearched,
                  unreadableBytes: _int(info['unreadable']),
                ),
              )
              ..finishedAt = ended ?? file.lastModifiedSync()
              // Unknown (`null`) is asked again when it matters.
              ..driveOpen = device is String && info['device_open'] != false;
      } on Object catch (error) {
        // A damaged or foreign file is not a session to show.
        logError('a session file was skipped', error);
      }
    }
  }();

  Future<_Session> _of(String sessionId) async {
    var session = _sessions[sessionId];
    if (session == null) {
      await _loadSaved();
      session = _sessions[sessionId];
    }
    if (session == null) throw StateError('No session $sessionId');
    return session;
  }

  @override
  Future<SessionInfo> startScan(ScanRequest request) async {
    await _loadSaved();
    final source =
        _sources[request.sourceId] ??
        _drives[request.sourceId] ??
        _sessions.values
            .map((s) => s.source)
            .firstWhere((s) => s.id == request.sourceId);
    final device = source.devicePath;
    if (device != null && !_drives.containsKey(source.id)) {
      // Known only from an earlier run: the node may name another drive.
      throw const EngineFailure(driveNotOpenFailure);
    }
    final folder = Directory(await _sessionsFolder());
    await folder.create(recursive: true);
    final started = _clock();
    var stamp = started.millisecondsSinceEpoch;
    String id() => '$sessionPrefix$stamp';
    String path() =>
        '${folder.path}${Platform.pathSeparator}${id()}$_sessionSuffix';
    while (_sessions.containsKey(id()) || File(path()).existsSync()) {
      stamp++;
    }
    final kinds = [for (final kind in request.kinds) kind.name];
    final answer = _map(
      await bridge.call(
        device != null
            ? {
                'method': 'scan_device',
                'device': device,
                'name': source.model,
                if (source.sizeBytes > 0) 'size': source.sizeBytes,
                'registry_id': source.registryId,
                'kind': _driveKinds[source.kind],
                'session': path(),
                'deep': request.deep,
                'kinds': kinds,
                'direct': openDrivesDirectly,
              }
            : {
                'method': 'scan_start',
                'image': source.imagePath,
                'session': path(),
                'deep': request.deep,
                'kinds': kinds,
              },
      ),
    );
    final session =
        _Session(
            id: id(),
            path: path(),
            source: source,
            startedAt: started,
            progress: ScanProgress(
              sessionId: id(),
              stage: device != null
                  ? ScanStage.permission
                  : ScanStage.filesystem,
              status: ScanStatus.running,
              bytesDone: 0,
              bytesTotal: source.sizeBytes,
              found: const {},
              checked: 0,
              deep: request.deep,
            ),
          )
          ..startedNow = true
          ..job = _int(answer['job']);
    _sessions[session.id] = session;
    session.timer = Timer.periodic(pollEvery, (_) => _pollScan(session));
    return session.info;
  }

  /// Asks the engine how far the scan is and tells whoever watches.
  void _pollScan(_Session session) {
    final job = session.job;
    if (job == null || _disposed) return;
    final Map<String, Object?> state;
    try {
      state = _map(bridge.callSync({'method': 'scan_poll', 'job': job}));
    } on EngineFailure catch (error) {
      logError('the scan', error);
      _endScan(session, ScanStatus.stopped, brokenFailure);
      return;
    }
    final status = switch (state['status']) {
      'running' => ScanStatus.running,
      'paused' => ScanStatus.paused,
      'finished' => ScanStatus.finished,
      // A scan that failed keeps what it found, like one that was stopped.
      _ => ScanStatus.stopped,
    };
    final error = state['error'] is String ? state['error'] as String : null;
    final shown = error == null ? null : _failure(error, brokenFailure);
    if (error != null) logError('the scan', error, code: shown);
    final stage = switch (state['stage']) {
      'permission' => ScanStage.permission,
      'filesystem' => ScanStage.filesystem,
      'deep' => ScanStage.deep,
      _ => ScanStage.done,
    };
    final done = _int(state['scanned']);
    final total = _int(state['total']);
    final unsearched = _int(state['unsearched']);
    if (stage == ScanStage.deep && session.deepSince == null) {
      session
        ..deepSince = _clock()
        ..deepFrom = done;
    }
    final over = status == ScanStatus.finished || status == ScanStatus.stopped;
    final access = switch (state['access']) {
      'cancelled' => AccessFailure.cancelled,
      'refused' => AccessFailure.refused,
      'timed_out' => AccessFailure.timedOut,
      'replaced' => AccessFailure.replaced,
      'no_card' => AccessFailure.noCard,
      'asking' => AccessFailure.stillAsking,
      'session_place' => AccessFailure.sessionPlace,
      'failed' => AccessFailure.failed,
      _ => null,
    };
    if (session.source.devicePath != null && stage != ScanStage.permission) {
      session.driveOpen = access == null;
    }
    session.progress = ScanProgress(
      sessionId: session.id,
      stage: stage,
      status: status,
      bytesDone: over && status == ScanStatus.finished
          ? total - unsearched
          : done,
      bytesTotal: total,
      found: _kindCounts(state['found']),
      checked: 0,
      deep: session.progress.deep,
      unsearched: unsearched,
      remaining: status == ScanStatus.running
          ? session.remaining(_clock(), done, total)
          : null,
      access: access,
      unreadableBytes: _int(state['unreadable']),
    );
    if (over) {
      _endScan(session, status, shown);
      // A drive that did not open left no session file behind.
      if (access != null) {
        _sessions.remove(session.id);
      } else if (session.cancelled) {
        // It ended before the engine heard that it was given up.
        unawaited(_discard(session));
      }
    } else {
      session.emit();
    }
  }

  void _endScan(_Session session, ScanStatus status, [String? error]) {
    final job = session.job;
    session.timer?.cancel();
    session
      ..timer = null
      ..job = null
      ..finishedAt = _clock();
    if (job != null) _close(job);
    final last = session.progress;
    session.progress = ScanProgress(
      sessionId: session.id,
      stage: ScanStage.done,
      status: status,
      bytesDone: last.bytesDone,
      bytesTotal: last.bytesTotal,
      found: last.found,
      checked: 0,
      deep: last.deep,
      unsearched: last.unsearched,
      error: error,
      access: last.access,
      unreadableBytes: last.unreadableBytes,
    );
    session.emit();
  }

  void _close(int job) {
    try {
      bridge.callSync({'method': 'job_close', 'job': job});
    } on EngineFailure catch (error) {
      logError('job_close', error);
    }
  }

  void _tell(_Session session, String method) {
    final job = session.job;
    if (job == null) return;
    try {
      bridge.callSync({'method': method, 'job': job});
    } on EngineFailure catch (error) {
      logError('the scan', error, code: method);
    }
    _pollScan(session);
  }

  @override
  Stream<ScanProgress> watchScan(String sessionId) {
    late StreamController<ScanProgress> out;
    StreamSubscription<ScanProgress>? sub;
    var cancelled = false;
    out = StreamController<ScanProgress>(
      onListen: () async {
        try {
          final session = await _of(sessionId);
          if (cancelled) return;
          out.add(session.progress);
          sub = session.events.stream.listen(out.add);
        } on Object catch (error, stack) {
          out.addError(error, stack);
        }
      },
      onCancel: () {
        cancelled = true;
        return sub?.cancel();
      },
    );
    return out.stream;
  }

  @override
  Future<void> pauseScan(String sessionId) async =>
      _tell(await _of(sessionId), 'scan_pause');

  @override
  Future<void> resumeScan(String sessionId) async =>
      _tell(await _of(sessionId), 'scan_resume');

  @override
  Future<void> stopScan(String sessionId) async =>
      _tell(await _of(sessionId), 'scan_stop');

  @override
  Future<void> cancelScan(String sessionId) async {
    // The engine may need a moment to end it; it is no session any more.
    final session = await _of(sessionId);
    // A session of an earlier run is never thrown away here.
    if (!session.startedNow) return;
    session.cancelled = true;
    if (session.job == null) return _discard(session);
    _tell(session, 'scan_cancel');
  }

  /// Leaves nothing of a scan that was given up just after it had ended.
  Future<void> _discard(_Session session) async {
    _sessions.remove(session.id);
    session.driveOpen = false;
    try {
      await bridge.call({'method': 'session_discard', 'session': session.path});
    } on EngineFailure catch (error) {
      logError('session_discard', error);
    }
  }

  @override
  Future<void> releaseDrive(String sessionId) async {
    final session = await _of(sessionId);
    try {
      await bridge.call({'method': 'device_close', 'session': session.path});
    } on EngineFailure catch (error) {
      throw EngineFailure(_failure(error.message, error.message));
    }
    await _checkDrives(_sessions.values);
  }

  @override
  Future<List<SessionInfo>> sessions() async {
    await _loadSaved();
    await _checkDrives(_sessions.values);
    return _sessions.values
        // One that still waits for permission may never become a session.
        .where((s) => !s.cancelled)
        .where((s) => s.progress.stage != ScanStage.permission)
        .map((s) => s.info)
        .toList()
      ..sort((a, b) => b.startedAt.compareTo(a.startedAt));
  }

  @override
  Future<SessionInfo> session(String sessionId) async {
    final session = await _of(sessionId);
    await _checkDrives([session]);
    return session.info;
  }

  /// Asks whether the drives of the sessions that had one open still give
  /// data; a card that was pulled out does not. The engine asks each drive
  /// once and does not wait long for it. Only this answer ends a session's
  /// drive: other failures may come from a drive that is merely slow.
  Future<void> _checkDrives(Iterable<_Session> sessions) async {
    final open = [
      for (final session in sessions)
        if (session.driveOpen && session.job == null) session,
    ];
    if (open.isEmpty) return;
    try {
      final answer = _map(
        await bridge.call({
          'method': 'device_status',
          'sessions': [for (final session in open) session.path],
        }),
      );
      final states = answer['open'] as List;
      for (final (index, session) in open.indexed) {
        // No answer in time (`null`) says nothing.
        if (states[index] == false) session.driveOpen = false;
      }
    } on Object catch (error) {
      logError('device_status', error);
    }
  }

  /// Whether [query] asks for something no item of this engine has. No
  /// file has been checked, so every item carries the unchecked badge, and
  /// there are no collections.
  static bool _matchesNothing(ItemQuery query) =>
      query.collectionId != null ||
      (query.badges.isNotEmpty && !query.badges.contains(Badge.unchecked));

  /// [query] as the engine reads it. The engine has no "as found" order,
  /// so that one shows folders and names in order instead; and a search
  /// looks at names only.
  static Map<String, Object?> _wire(ItemQuery query) => {
    'kinds': [for (final kind in query.kinds) kind.name],
    'state': query.state?.name,
    'folder': query.folder,
    'without_folder': query.withoutFolder,
    'text': query.text,
    'day': switch (query.day) {
      final day? => day.millisecondsSinceEpoch ~/ 1000,
      null => null,
    },
    'sort': switch (query.sort) {
      SortKey.found || SortKey.health => 'folder',
      SortKey.name => 'name',
      SortKey.date => 'date',
      SortKey.size => 'size',
    },
    'descending': !query.ascending,
  };

  @override
  Future<ItemPage> items(
    String sessionId,
    ItemQuery query, {
    required int offset,
    required int limit,
  }) async {
    final session = await _of(sessionId);
    if (_matchesNothing(query)) {
      return ItemPage(offset: offset, items: const [], total: 0);
    }
    final page = _map(
      await bridge.call({
        'method': 'page',
        'session': session.path,
        'query': _wire(query),
        'offset': offset,
        'limit': limit,
      }),
    );
    return ItemPage(
      offset: offset,
      items: [for (final item in page['items'] as List) _item(_map(item))],
      total: _int(page['total']),
    );
  }

  @override
  Future<ResultCounts> counts(String sessionId, ItemQuery query) async {
    final session = await _of(sessionId);
    if (query.collectionId != null) return ResultCounts.empty;
    final counts = _map(
      await bridge.call({
        'method': 'count',
        'session': session.path,
        'query': _wire(query),
      }),
    );
    final total = _int(counts['total']);
    // Without the badge filter everything that matches is unchecked.
    final byBadge = {if (total > 0) Badge.unchecked: total};
    if (_matchesNothing(query)) {
      return ResultCounts(total: 0, bytes: 0, byBadge: byBadge, byKind: {});
    }
    return ResultCounts(
      total: total,
      bytes: _int(counts['bytes']),
      byBadge: byBadge,
      byKind: _kindCounts(counts['by_kind']),
    );
  }

  @override
  Future<FolderTree> folders(String sessionId) async {
    final session = await _of(sessionId);
    final answer = _map(
      await bridge.call({'method': 'folders', 'session': session.path}),
    );
    final total = _int(answer['total']);
    // Items below each folder, counted from the items directly in it. The
    // root of the volume has the empty path and is no folder to show.
    final below = <String, int>{};
    var inFolders = 0;
    for (final entry in answer['folders'] as List) {
      final folder = _map(entry);
      final count = _int(folder['count']);
      inFolders += count;
      final parts = (folder['path'] as String)
          .split('/')
          .where((part) => part.isNotEmpty)
          .toList();
      for (var depth = 1; depth <= parts.length; depth++) {
        final path = parts.sublist(0, depth).join('/');
        below[path] = (below[path] ?? 0) + count;
      }
    }
    final children = <String?, List<String>>{};
    final none = <String>[];
    for (final path in below.keys) {
      final cut = path.lastIndexOf('/');
      children
          .putIfAbsent(cut < 0 ? null : path.substring(0, cut), () => [])
          .add(path);
    }
    List<FolderNode> nodes(String? parent) => [
      for (final path in (children[parent] ?? none)..sort())
        FolderNode(
          path: path,
          name: path.substring(path.lastIndexOf('/') + 1),
          count: below[path]!,
          children: nodes(path),
        ),
    ];
    return FolderTree(
      total: total,
      roots: nodes(null),
      withoutFolder: math.max(0, total - inFolders),
    );
  }

  @override
  Future<List<DayBucket>> timeline(String sessionId) async {
    final session = await _of(sessionId);
    final days = await bridge.call({'method': 'days', 'session': session.path});
    return [
      for (final entry in days as List)
        if (_time(_map(entry)['day']) case final day?)
          DayBucket(day: day, count: _int(_map(entry)['count'])),
    ];
  }

  /// Collections need filters on what is inside the files (camera, app),
  /// which the engine does not have yet.
  @override
  Future<List<SmartCollection>> collections(String sessionId) async => const [];

  @override
  Future<ItemDetail> detail(String sessionId, int itemId) async {
    final session = await _of(sessionId);
    final answer = await bridge.call({
      'method': 'item',
      'session': session.path,
      'id': itemId,
    });
    if (answer == null) throw StateError('No item $itemId in $sessionId');
    final json = _map(answer);
    final item = _item(json);
    final modified = item.modified;
    final created = _sourcedTime(json['created']);
    final recording = switch (item.kind) {
      Kind.photo || Kind.video || Kind.audio => true,
      _ => false,
    };
    return ItemDetail(
      item: item,
      checkDepth: CheckDepth.none,
      takenAt: recording && modified?.from == Provenance.content
          ? modified
          : null,
      createdAt: created?.from == Provenance.content ? created : null,
      device: _sourcedText(json['device']),
      deletedAt: _sourcedTime(json['deleted_at']),
      fragments: math.max(1, _int(json['fragments'])),
    );
  }

  /// Reads a found picture and decodes it to at most [maxSide] pixels.
  ///
  /// The decoder runs in this process for now; the sandboxed worker of the
  /// design does not exist yet. A file that does not decode gives `null`.
  Future<PreviewImage?> _picture(String sessionId, int itemId, int maxSide) =>
      _pictures.run(() async {
        final session = await _of(sessionId);
        final bytes = await bridge.preview({
          'image': session.source.imagePath,
          'session': session.path,
          'id': itemId,
          'max_bytes': maxPreviewBytes,
        });
        if (bytes == null) return null;
        try {
          return await _decode(bytes, maxSide);
        } on Object {
          return null;
        }
      });

  static Future<PreviewImage?> _decode(Uint8List bytes, int maxSide) async {
    final buffer = await ui.ImmutableBuffer.fromUint8List(bytes);
    final descriptor = await ui.ImageDescriptor.encoded(buffer);
    try {
      final width = descriptor.width, height = descriptor.height;
      if (width <= 0 || height <= 0 || width * height > _maxPixels) return null;
      final scale = math.min(1.0, maxSide / math.max(width, height));
      final codec = await descriptor.instantiateCodec(
        targetWidth: math.max(1, (width * scale).round()),
        targetHeight: math.max(1, (height * scale).round()),
      );
      try {
        final image = (await codec.getNextFrame()).image;
        try {
          final pixels = await image.toByteData(
            format: ui.ImageByteFormat.rawRgba,
          );
          if (pixels == null) return null;
          return PreviewImage(
            width: image.width,
            height: image.height,
            rgba: pixels.buffer.asUint8List(
              pixels.offsetInBytes,
              pixels.lengthInBytes,
            ),
          );
        } finally {
          image.dispose();
        }
      } finally {
        codec.dispose();
      }
    } finally {
      descriptor.dispose();
      buffer.dispose();
    }
  }

  @override
  Future<PreviewImage?> thumbnail(
    String sessionId,
    int itemId, {
    int maxSide = 160,
  }) => _picture(sessionId, itemId, maxSide);

  /// Videos have no preview yet; [frame] is not used.
  @override
  Future<PreviewImage?> preview(
    String sessionId,
    int itemId, {
    int frame = 0,
  }) => _picture(sessionId, itemId, 1280);

  static bool _matches(FoundItem item, ItemQuery query) {
    if (_matchesNothing(query)) return false;
    if (query.kinds.isNotEmpty && !query.kinds.contains(item.kind)) {
      return false;
    }
    if (query.state != null && item.state != query.state) return false;
    final folder = item.folder?.value;
    if (query.withoutFolder && folder != null) return false;
    final wanted = query.folder;
    if (wanted != null &&
        folder != wanted &&
        !(folder?.startsWith('$wanted/') ?? false)) {
      return false;
    }
    final day = query.day;
    if (day != null) {
      final modified = item.modified?.value;
      if (modified == null ||
          DateTime.utc(modified.year, modified.month, modified.day) != day) {
        return false;
      }
    }
    final text = query.text.trim().toLowerCase();
    return text.isEmpty ||
        (item.name?.value.toLowerCase().contains(text) ?? false);
  }

  /// The items [request] would write, largest first when a limit applies,
  /// and what had to be left out.
  ///
  /// Items the user ticked by hand come first; with "every intact file" on,
  /// the files whose structure is whole are added from the session.
  Future<({List<FoundItem> write, int partialLeft})> _resolve(
    RestoreRequest request,
  ) async {
    final session = await _of(request.sessionId);
    final ids = request.selection.added.toList()..sort();
    final chosen = <FoundItem>[];
    var partialLeft = 0;
    if (ids.isNotEmpty) {
      final answer = await bridge.call({
        'method': 'items',
        'session': session.path,
        'ids': ids,
      });
      for (final entry in answer as List) {
        final item = _item(_map(entry));
        if (!_matches(item, request.query)) continue;
        if (!request.selection.contains(item)) continue;
        if (item.health == Health.partial && !request.includePartial) {
          partialLeft++;
          continue;
        }
        chosen.add(item);
      }
    }
    if (request.selection.intactByDefault) {
      final taken = {for (final item in chosen) item.id};
      const step = 500;
      for (var offset = 0; ; offset += step) {
        final page = await items(
          request.sessionId,
          request.query,
          offset: offset,
          limit: step,
        );
        for (final item in page.items) {
          if (item.health != Health.intact) continue;
          if (!request.selection.contains(item)) continue;
          if (taken.add(item.id)) chosen.add(item);
        }
        if (page.items.length < step) break;
      }
    }
    return (write: chosen, partialLeft: partialLeft);
  }

  static int _bytes(Iterable<FoundItem> items) =>
      items.fold(0, (sum, item) => sum + item.size);

  @override
  Future<RestorePlan> planRestore(RestoreRequest request) async {
    final all = await _resolve(request);
    final bytes = _bytes(all.write);
    return RestorePlan(
      count: all.write.length,
      bytes: bytes,
      intactCount: all.write.where((i) => i.health == Health.intact).length,
      partialCount: all.write.where((i) => i.health == Health.partial).length,
      partialAvailable: all.partialLeft,
      // About 40 MB per second to an external drive.
      estimate: Duration(seconds: (bytes / 40e6).ceil()),
    );
  }

  /// A folder name that every filesystem takes.
  static String _folderName(DateTime day, String session) {
    String two(int n) => n.toString().padLeft(2, '0');
    final name = 'Ajian ${day.year}-${two(day.month)}-${two(day.day)} $session'
        .replaceAll(RegExp(r'[/\\:*?"<>|\x00-\x1f]'), '_')
        .replaceAll(RegExp(r'[. ]+$'), '');
    // Linux counts bytes, 255 at most; a letter takes up to four.
    return name.runes.length > 60
        ? String.fromCharCodes(name.runes.take(60)).trimRight()
        : name;
  }

  @override
  Stream<RestoreProgress> restore(RestoreRequest request, String destination) {
    late StreamController<RestoreProgress> out;
    Timer? timer;
    int? job;
    var cancelled = false;

    void finish(RestoreSummary summary, int files, int bytes) {
      timer?.cancel();
      final running = job;
      job = null;
      if (running != null) _close(running);
      if (cancelled) return;
      out.add(
        RestoreProgress(
          filesDone: files,
          filesTotal: files,
          bytesDone: bytes,
          bytesTotal: bytes,
          summary: summary,
        ),
      );
      unawaited(out.close());
    }

    Future<void> start() async {
      final session = await _of(request.sessionId);
      final resolved = await _resolve(request);
      final files = resolved.write;
      final total = _bytes(files);
      if (cancelled) return;
      out.add(
        RestoreProgress(
          filesDone: 0,
          filesTotal: files.length,
          bytesDone: 0,
          bytesTotal: total,
        ),
      );
      final left = {
        if (resolved.partialLeft > 0)
          SkipReason.partialNotIncluded: resolved.partialLeft,
      };
      final Map<String, Object?> started;
      try {
        started = _map(
          await bridge.call({
            'method': 'restore_start',
            'image': session.source.imagePath,
            'session': session.path,
            'ids': [for (final item in files) item.id],
            'dest': destination,
            'folder': _folderName(_clock(), session.source.model),
            'partial_mark': request.partialMark,
          }),
        );
      } on EngineFailure catch (error) {
        // The engine refused, for one because the destination holds the
        // image or lies on the drive. Nothing was written.
        final failure = _failure(error.message, refusedFailure);
        logError('restore', error, code: failure);
        finish(
          RestoreSummary(
            saved: 0,
            verified: 0,
            bytes: 0,
            folder: destination,
            skipped: {
              ...left,
              if (files.isNotEmpty)
                failure == driveNotOpenFailure
                        ? SkipReason.unreadable
                        : SkipReason.writeFailed:
                    files.length,
            },
            failure: failure,
          ),
          files.length,
          total,
        );
        return;
      }
      job = _int(started['job']);
      final folder = started['folder'] as String;
      if (cancelled) {
        _close(job!);
        return;
      }
      timer = Timer.periodic(pollEvery, (_) {
        final Map<String, Object?> state;
        try {
          state = _map(bridge.callSync({'method': 'restore_poll', 'job': job}));
        } on EngineFailure catch (error) {
          logError('restore', error);
          timer?.cancel();
          if (!cancelled) unawaited(out.close());
          return;
        }
        if (state['done'] != true) {
          out.add(
            RestoreProgress(
              filesDone: _int(state['files_done']),
              filesTotal: _int(state['files_total']),
              bytesDone: _int(state['bytes_done']),
              bytesTotal: _int(state['bytes_total']),
              currentName: state['current'] as String?,
              retrying: state['retrying'] == true,
            ),
          );
          return;
        }
        final results = (state['results'] as List).map(_map).toList();
        if (kDebugMode) {
          for (final result in results) {
            if (result['error'] case final String error) {
              logError(
                'an item',
                '${result['id']}: $error',
                code: 'not_restored',
              );
            }
          }
        }
        final saved = _int(state['saved']);
        final unreadable = _int(state['unreadable']);
        final failed = _int(state['failed']) - unreadable;
        final error = state['error'];
        final failure = error is String ? _failure(error, brokenFailure) : null;
        if (failure != null) logError('restore', error, code: failure);
        finish(
          RestoreSummary(
            saved: saved,
            verified: _int(state['verified']),
            bytes: _int(state['saved_bytes']),
            folder: folder,
            gapped: [
              for (final result in results)
                if (_int(result['missing']) case final missing when missing > 0)
                  GappedFile(
                    path: result['path'] as String,
                    missingBytes: missing,
                    startMissing: result['start_missing'] == true,
                  ),
            ],
            skipped: {
              ...left,
              if (failed > 0) SkipReason.writeFailed: failed,
              if (unreadable > 0) SkipReason.unreadable: unreadable,
            },
            failure: failure,
          ),
          _int(state['files_total']),
          _int(state['bytes_total']),
        );
      });
    }

    out = StreamController<RestoreProgress>(
      onListen: () => start().catchError((Object error, StackTrace stack) {
        if (cancelled) return;
        out.addError(error, stack);
        unawaited(out.close());
      }),
      onCancel: () {
        cancelled = true;
        timer?.cancel();
        final running = job;
        job = null;
        if (running != null) _close(running);
      },
    );
    return out.stream;
  }

  @override
  Future<void> dispose() async {
    if (_disposed) return;
    _disposed = true;
    for (final session in _sessions.values) {
      session.timer?.cancel();
      final job = session.job;
      // Closing a job stops it; what it found stays in its session file.
      if (job != null) _close(job);
      if (session.driveOpen) {
        session.driveOpen = false;
        try {
          bridge.callSync({'method': 'device_close', 'session': session.path});
        } on EngineFailure catch (error) {
          logError('device_close', error);
        }
      }
      unawaited(session.events.close());
    }
    unawaited(_sourceEvents.close());
  }

  /// Which of the failures the interface has words for [message] is;
  /// [otherwise] for one it has none for. The engine's words are for the log.
  static String _failure(String message, String otherwise) {
    const known = {
      'drive of this session is not open': driveNotOpenFailure,
      'drive was disconnected': driveDisconnectedFailure,
      'still reading this drive': driveInUseFailure,
      'destination is on the drive being recovered': sameDriveFailure,
      'destination holds the image': holdsImageFailure,
      'cannot tell which drive the destination is on': unknownDriveFailure,
    };
    for (final entry in known.entries) {
      if (message.contains(entry.key)) return entry.value;
    }
    return otherwise;
  }

  static Map<String, Object?> _map(Object? value) =>
      value is Map<String, Object?>
      ? value
      : throw const EngineFailure('the answer has an unexpected shape');

  static int _int(Object? value) => switch (value) {
    final int n => n,
    // Larger than Dart's integers: only a damaged session says that.
    final double d => d.isFinite ? d.toInt() : 0,
    _ => 0,
  };

  /// Seconds since 1970 as a time, or `null` when no calendar holds it.
  static DateTime? _time(Object? seconds) {
    if (seconds is! int || seconds.abs() > 8640000000000) return null;
    return DateTime.fromMillisecondsSinceEpoch(seconds * 1000, isUtc: true);
  }

  static Provenance _provenance(Object? name) => switch (name) {
    'journal' => Provenance.journal,
    'recycle_bin' => Provenance.recycleBin,
    'content' => Provenance.content,
    'derived' => Provenance.derived,
    _ => Provenance.filesystem,
  };

  static Sourced<String>? _sourcedText(Object? value) => switch (value) {
    {'value': final String text, 'from': final from} => Sourced(
      text,
      _provenance(from),
    ),
    _ => null,
  };

  static Sourced<DateTime>? _sourcedTime(Object? value) => switch (value) {
    {'value': final seconds, 'from': final from} => switch (_time(seconds)) {
      final time? => Sourced(
        time,
        _provenance(from),
        offsetMinutes: value['offset'] is int ? value['offset'] as int : null,
      ),
      null => null,
    },
    _ => null,
  };

  static Map<Kind, int> _kindCounts(Object? value) {
    final counts = _map(value);
    return {
      for (final kind in Kind.values)
        if (_int(counts[kind.name]) > 0) kind: _int(counts[kind.name]),
    };
  }

  static FoundItem _item(Map<String, Object?> json) => FoundItem(
    id: _int(json['id']),
    size: _int(json['size']),
    kind: Kind.values.asNameMap()[json['kind']] ?? Kind.other,
    state: json['state'] == 'existing' ? ItemState.existing : ItemState.deleted,
    origin: json['origin'] == 'carved' ? Origin.carved : Origin.filesystem,
    name: _sourcedText(json['name']),
    folder: _sourcedText(json['folder']),
    format: json['format'] as String?,
    modified: _sourcedTime(json['modified']),
    health: Health.values.asNameMap()[json['health']] ?? Health.unknown,
    extentsCertain: json['extents_certain'] != false,
  );
}

/// A scan of this run, or a session file of an earlier one.
class _Session {
  _Session({
    required this.id,
    required this.path,
    required this.source,
    required this.startedAt,
    required this.progress,
  });

  final String id;

  /// The session file.
  final String path;
  final Source source;
  final DateTime startedAt;
  final events = StreamController<ScanProgress>.broadcast();
  ScanProgress progress;
  DateTime? finishedAt;

  /// The engine's number for the scan while it runs.
  int? job;

  /// For a session of a drive: whether the engine has the drive open.
  bool driveOpen = false;

  /// Whether it was scanned in this run of the app.
  bool startedNow = false;

  /// Told to end as if it had never been started.
  bool cancelled = false;
  Timer? timer;

  /// When the deep scan began, and at which byte.
  DateTime? deepSince;
  int deepFrom = 0;

  void emit() {
    if (!events.isClosed) events.add(progress);
  }

  /// A guess at the time left, from the speed of the deep scan so far.
  Duration? remaining(DateTime now, int done, int total) {
    final since = deepSince;
    if (since == null || done <= deepFrom || total <= done) return null;
    final elapsed = now.difference(since);
    if (elapsed < const Duration(seconds: 2)) return null;
    final perByte = elapsed.inMicroseconds / (done - deepFrom);
    return Duration(microseconds: (perByte * (total - done)).round());
  }

  SessionInfo get info {
    final count = progress.foundTotal;
    Kind? dominant;
    for (final entry in progress.found.entries) {
      if (count > 0 && entry.value * 10 >= count * 9) dominant = entry.key;
    }
    return SessionInfo(
      id: id,
      name: source.model,
      source: source,
      startedAt: startedAt,
      finishedAt: finishedAt,
      itemCount: count,
      intactCount: 0,
      status: progress.status,
      dominantKind: dominant,
      imageMissing: switch (source.imagePath) {
        final path? => !File(path).existsSync(),
        null => false,
      },
      driveMissing:
          source.devicePath != null &&
          !driveOpen &&
          progress.stage != ScanStage.permission,
    );
  }
}

/// Lets at most [limit] tasks run at a time; the rest wait their turn.
class _Gate {
  _Gate(this.limit);

  final int limit;
  final List<Completer<void>> _waiting = [];
  int _running = 0;

  Future<T> run<T>(Future<T> Function() task) async {
    if (_running >= limit) {
      final turn = Completer<void>();
      _waiting.add(turn);
      await turn.future;
    } else {
      _running++;
    }
    try {
      return await task();
    } finally {
      if (_waiting.isNotEmpty) {
        // The slot passes straight to the next in line.
        _waiting.removeAt(0).complete();
      } else {
        _running--;
      }
    }
  }
}
