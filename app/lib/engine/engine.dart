/// The one door between the interface and the recovery engine.
///
/// Screens and controllers use [Engine] and the classes in `models.dart`,
/// nothing else. `MockEngine` implements it with made-up data, `RustEngine`
/// with the real engine for disk image files and, on macOS, drives. The app
/// uses the real one; the mock is for tests and the demo switch.
library;

import 'models.dart';

export 'models.dart';

abstract interface class Engine {
  /// `true` when any of the data is made up. The interface says so on
  /// screen.
  bool get isSimulated;

  /// `true` when this session's files are made up, so that restoring them
  /// writes nothing.
  bool isSimulatedSession(String sessionId);

  /// The drives that can be scanned. A new list arrives whenever one is
  /// plugged in or removed.
  Stream<List<Source>> watchSources();

  /// Adds a disk image file (`.img`, `.dd`, `.iso`) as a source.
  Future<Source> openImage(String path);

  /// Adds a drive to be read directly; [drive] names its device node in
  /// [Source.devicePath]. A scan of it starts in [ScanStage.permission]
  /// while the system asks for an administrator's permission, and ends
  /// with [ScanProgress.access] set when that was not given.
  Future<Source> addDrive(Source drive);

  /// Starts a scan and returns its session. The first results can be
  /// queried as soon as [watchScan] reports any.
  Future<SessionInfo> startScan(ScanRequest request);

  /// The progress of a session's scan: the latest state at once, then
  /// every change. A saved session reports one finished state.
  Stream<ScanProgress> watchScan(String sessionId);

  Future<void> pauseScan(String sessionId);
  Future<void> resumeScan(String sessionId);

  /// Ends the scan. What was found so far stays in the session.
  Future<void> stopScan(String sessionId);

  /// Ends the scan as if it had never been started: nothing it found stays.
  Future<void> cancelScan(String sessionId);

  /// Lets go of the drive the session keeps open, so that it is read no
  /// more. Other sessions of the same drive lose it as well. Throws an
  /// [EngineFailure] with [driveInUseFailure] while one of them is scanned
  /// or restored.
  Future<void> releaseDrive(String sessionId);

  /// Saved sessions, newest first.
  Future<List<SessionInfo>> sessions();
  Future<SessionInfo> session(String sessionId);

  /// A page of the items matching [query], in its sort order.
  Future<ItemPage> items(
    String sessionId,
    ItemQuery query, {
    required int offset,
    required int limit,
  });

  Future<ResultCounts> counts(String sessionId, ItemQuery query);
  Future<FolderTree> folders(String sessionId);

  /// Days that have items, oldest first.
  Future<List<DayBucket>> timeline(String sessionId);
  Future<List<SmartCollection>> collections(String sessionId);
  Future<ItemDetail> detail(String sessionId, int itemId);

  /// A small picture for the grid, at most [maxSide] pixels wide or high.
  /// `null` when the file cannot be decoded.
  Future<PreviewImage?> thumbnail(
    String sessionId,
    int itemId, {
    int maxSide = 160,
  });

  /// A picture for the preview. For a video, [frame] picks one of the five
  /// frames from start to end (0 to 4).
  Future<PreviewImage?> preview(String sessionId, int itemId, {int frame = 0});

  /// What [request] would write, without writing anything.
  Future<RestorePlan> planRestore(RestoreRequest request);

  /// Restores into [destination]. The stream ends after the event that
  /// carries the summary; cancelling the subscription stops the restore.
  Stream<RestoreProgress> restore(RestoreRequest request, String destination);

  /// Rawa Rontek: rebuilds one broken video file. [referencePath] is a
  /// healthy video from the same device, when the engine needs one.
  Stream<RepairProgress> repairVideo(String path, {String? referencePath});

  /// Releases everything the engine holds.
  Future<void> dispose();
}
