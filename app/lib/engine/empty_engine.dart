import 'engine.dart';
import 'native_bridge.dart';

/// The engine where the engine's library could not be loaded: nothing to
/// scan and nothing saved, and every attempt says why. It never shows
/// made-up data in place of the real thing.
class EmptyEngine implements Engine {
  const EmptyEngine();

  static const _why = EngineFailure('the recovery engine could not be loaded');

  @override
  bool get isSimulated => false;

  @override
  bool isSimulatedSession(String sessionId) => false;

  @override
  Stream<List<Source>> watchSources() => Stream.value(const []);

  @override
  Future<Source> openImage(String path) => throw _why;

  @override
  Future<Source> addDrive(Source drive) => throw _why;

  @override
  Future<SessionInfo> startScan(ScanRequest request) => throw _why;

  @override
  Stream<ScanProgress> watchScan(String sessionId) => Stream.error(_why);

  @override
  Future<void> pauseScan(String sessionId) async {}

  @override
  Future<void> resumeScan(String sessionId) async {}

  @override
  Future<void> stopScan(String sessionId) async {}

  @override
  Future<void> cancelScan(String sessionId) async {}

  @override
  Future<void> releaseDrive(String sessionId) async {}

  @override
  Future<List<SessionInfo>> sessions() async => const [];

  @override
  Future<SessionInfo> session(String sessionId) => throw _why;

  @override
  Future<ItemPage> items(
    String sessionId,
    ItemQuery query, {
    required int offset,
    required int limit,
  }) => throw _why;

  @override
  Future<ResultCounts> counts(String sessionId, ItemQuery query) => throw _why;

  @override
  Future<FolderTree> folders(String sessionId) => throw _why;

  @override
  Future<List<DayBucket>> timeline(String sessionId) async => const [];

  @override
  Future<List<SmartCollection>> collections(String sessionId) async => const [];

  @override
  Future<ItemDetail> detail(String sessionId, int itemId) => throw _why;

  @override
  Future<PreviewImage?> thumbnail(
    String sessionId,
    int itemId, {
    int maxSide = 160,
  }) async => null;

  @override
  Future<PreviewImage?> preview(
    String sessionId,
    int itemId, {
    int frame = 0,
  }) async => null;

  @override
  Future<RestorePlan> planRestore(RestoreRequest request) async =>
      RestorePlan.empty;

  @override
  Stream<RestoreProgress> restore(RestoreRequest request, String destination) =>
      Stream.error(_why);

  @override
  Stream<RepairProgress> repairVideo(String path, {String? referencePath}) =>
      Stream.error(_why);

  @override
  Future<void> dispose() async {}
}
