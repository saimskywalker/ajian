/// The data the engine hands to the interface.
///
/// The first part mirrors `engine/ajian-model` (the Rust crate): the same
/// names and the same meaning, so the bridge is a plain field-by-field copy.
/// The rest describes scans, queries and restores.
library;

import 'dart:typed_data';

/// Where a piece of knowledge about a file came from.
enum Provenance {
  /// A directory entry or file record of the filesystem.
  filesystem,

  /// A journal of the filesystem, such as the NTFS change journal.
  journal,

  /// The Recycle Bin or Trash.
  recycleBin,

  /// The file's own contents, such as EXIF or a video header.
  content,

  /// Worked out by Ajian, such as a name built from the date taken.
  derived,
}

/// A value together with where it came from.
class Sourced<T> {
  const Sourced(this.value, this.from, {this.offsetMinutes});

  final T value;
  final Provenance from;

  /// For a time: how far its clock was ahead of UTC, when the file records
  /// that.
  final int? offsetMinutes;
}

/// What kind of file something is, as a person would say it.
enum Kind { photo, video, document, audio, archive, other }

/// How a file was found.
enum Origin {
  /// The filesystem still describes it.
  filesystem,

  /// Found in raw data by its structure.
  carved,
}

/// Whether the filesystem still lists the file.
enum ItemState { deleted, existing }

/// The result of the health check.
enum Health {
  /// Not checked yet.
  unknown,

  /// The whole file decodes cleanly.
  intact,

  /// Opens, but part is missing or wrong.
  partial,

  /// Does not open as it is.
  damaged,
}

/// The badge a person sees. It is [Health], with damaged files split into
/// those Rawa Rontek can try to repair and those it cannot.
enum Badge { unchecked, intact, partial, repairable, broken }

/// One file that a scan found.
///
/// Times are in UTC. A filesystem that stores local time without a zone
/// (FAT) is read as if that time were UTC, as in the Rust model.
class FoundItem {
  const FoundItem({
    required this.id,
    required this.size,
    required this.kind,
    required this.state,
    required this.origin,
    this.name,
    this.folder,
    this.format,
    this.modified,
    this.health = Health.unknown,
    this.repairable = false,
    this.extentsCertain = true,
    this.intactFraction,
    this.duration,
  });

  /// Stable within a session.
  final int id;

  /// The file's name without its folder. `null` when nothing records it.
  final Sourced<String>? name;

  /// The folder it was in, with `/` between parts and no leading slash.
  /// `null` when nothing records it.
  final Sourced<String>? folder;

  /// The size in bytes.
  final int size;
  final Kind kind;
  final ItemState state;
  final Origin origin;

  /// The extension of its real format in lower case, when recognised.
  final String? format;

  /// Last modification time, or the time the photo or video was taken when
  /// that is all the file records.
  final Sourced<DateTime>? modified;
  final Health health;

  /// A damaged file that Rawa Rontek recognises and can try to rebuild.
  final bool repairable;

  /// `false` when the location of the bytes is a best guess.
  final bool extentsCertain;

  /// For a partial file: the share that is clean, 0 to 1.
  final double? intactFraction;

  /// For a video: its full length, when known.
  final Duration? duration;

  Badge get badge => switch (health) {
    Health.unknown => Badge.unchecked,
    Health.intact => Badge.intact,
    Health.partial => Badge.partial,
    Health.damaged => repairable ? Badge.repairable : Badge.broken,
  };

  /// The part of a partial video that plays.
  Duration? get playable {
    final total = duration;
    if (total == null) return null;
    return switch (health) {
      Health.intact => total,
      Health.partial => total * (intactFraction ?? 0),
      Health.unknown || Health.damaged => null,
    };
  }

  FoundItem withHealth(Health value) => FoundItem(
    id: id,
    size: size,
    kind: kind,
    state: state,
    origin: origin,
    name: name,
    folder: folder,
    format: format,
    modified: modified,
    health: value,
    repairable: value == Health.damaged && repairable,
    extentsCertain: extentsCertain,
    intactFraction: value == Health.partial ? intactFraction : null,
    duration: duration,
  );
}

/// What a drive is made of. It decides the chance of recovery.
enum Medium { flash, hdd, ssd, image }

/// What a source is, as a person would call it.
enum SourceKind { sdCard, flashDrive, externalDrive, internalDrive, imageFile }

/// The chance that deleted files are still there, before any scan.
enum Chance {
  good,

  /// An SSD with TRIM: the drive wipes deleted files by itself.
  lowTrim,
  unknown,
}

/// A place to scan: a drive, or a disk image file.
class Source {
  const Source({
    required this.id,
    required this.kind,
    required this.medium,
    required this.model,
    required this.sizeBytes,
    required this.chance,
    this.label,
    this.filesystem,
    this.trim = false,
    this.mountPoints = const [],
    this.imagePath,
    this.devicePath,
    this.registryId,
  });

  final String id;
  final SourceKind kind;
  final Medium medium;

  /// The maker's name of the device, or the file name of an image.
  final String model;
  final int sizeBytes;
  final Chance chance;

  /// The volume label or drive letter, such as `C:`.
  final String? label;
  final String? filesystem;
  final bool trim;

  /// Where its volumes are mounted. A restore must never write below one
  /// of these.
  final List<String> mountPoints;

  /// For a disk image: the path of its file. A restore must never write
  /// into a folder that holds it.
  final String? imagePath;

  /// For a drive read directly: its raw device node, such as `/dev/rdisk4`.
  /// The scan asks for the system's administrator permission first.
  final String? devicePath;

  /// For a drive read directly: the number the system gave it when it was
  /// plugged in. A node goes to the next drive, this number does not.
  final int? registryId;
}

/// What to scan and what to look for.
class ScanRequest {
  const ScanRequest({
    required this.sourceId,
    this.kinds = const {Kind.photo, Kind.video, Kind.document},
    this.deep = true,
  });

  final String sourceId;
  final Set<Kind> kinds;

  /// Also search the raw data, not only what the filesystem describes.
  final bool deep;
}

enum ScanStage {
  /// Waiting for the system's administrator prompt before a drive is read.
  permission,
  filesystem,
  deep,
  healthCheck,
  done,
}

/// Why a drive was not read.
enum AccessFailure {
  /// The administrator prompt was cancelled.
  cancelled,

  /// The system did not allow it: a wrong password, or no administrator.
  refused,

  /// The prompt was not answered in time.
  timedOut,

  /// Another drive is in the place of the one that was chosen.
  replaced,

  /// The card reader is empty.
  noCard,

  /// An earlier administrator prompt is still open (Windows). It cannot be
  /// taken back, and no second one is shown.
  stillAsking,

  /// The results could not be kept safely: their folder is on the drive
  /// itself, or nobody can say which drive it is on.
  sessionPlace,

  /// The drive could not be opened; [ScanProgress.error] says why, for the
  /// log.
  failed,
}

/// [RestoreSummary.failure] when the session's drive is not open any more.
const driveNotOpenFailure = 'drive-not-open';

/// [ScanProgress.error] and [RestoreSummary.failure] when the drive was
/// unplugged meanwhile. What was found or saved until then stays.
const driveDisconnectedFailure = 'drive-disconnected';

/// The [EngineFailure] of letting go of a drive that a scan or restore, of
/// whichever session, is still reading.
const driveInUseFailure = 'drive-in-use';

/// [RestoreSummary.failure] when the destination is on the same physical
/// drive as the source, whichever volume of it.
const sameDriveFailure = 'same-drive';

/// [RestoreSummary.failure] when the destination holds the image file.
const holdsImageFailure = 'holds-image';

/// [RestoreSummary.failure] when nobody can say which drive the destination
/// is on, such as inside a mounted disk image.
const unknownDriveFailure = 'unknown-drive';

/// [RestoreSummary.failure] when the restore did not start for another
/// reason.
const refusedFailure = 'refused';

/// [ScanProgress.error] and [RestoreSummary.failure] when it broke off for
/// another reason; the log says which.
const brokenFailure = 'broken';

enum ScanStatus { running, paused, finished, stopped }

/// One step of a scan's progress.
class ScanProgress {
  const ScanProgress({
    required this.sessionId,
    required this.stage,
    required this.status,
    required this.bytesDone,
    required this.bytesTotal,
    required this.found,
    required this.checked,
    this.deep = true,
    this.unsearched = 0,
    this.remaining,
    this.error,
    this.access,
    this.unreadableBytes = 0,
  });

  final String sessionId;
  final ScanStage stage;
  final ScanStatus status;
  final int bytesDone;
  final int bytesTotal;

  /// Files found so far, per kind.
  final Map<Kind, int> found;

  /// How many of them the health check has finished.
  final int checked;

  /// Whether free space is searched as well. Without that a finished scan
  /// has not looked everywhere.
  final bool deep;

  /// Bytes nobody looked at: Ajian knows no filesystem there, and there was
  /// no deep scan. Files may be there that the results do not show.
  final int unsearched;

  /// A guess at the time left. `null` when there is no basis for one.
  final Duration? remaining;

  /// Why the scan ended early, when it failed: one of the failures named in
  /// this file.
  final String? error;

  /// Set when a drive was not read at all because it could not be opened.
  /// Then there is no session to open.
  final AccessFailure? access;

  /// How much of the source could not be read. For an image file known when
  /// the scan has ended.
  final int unreadableBytes;

  int get foundTotal => found.values.fold(0, (a, b) => a + b);
  double get fraction =>
      bytesTotal == 0 ? 0 : (bytesDone / bytesTotal).clamp(0, 1).toDouble();
  bool get isOver =>
      status == ScanStatus.finished || status == ScanStatus.stopped;
}

/// A scan that can be opened again without reading the disk.
class SessionInfo {
  const SessionInfo({
    required this.id,
    required this.name,
    required this.source,
    required this.startedAt,
    required this.itemCount,
    required this.intactCount,
    required this.status,
    this.finishedAt,
    this.dominantKind,
    this.imageMissing = false,
    this.driveMissing = false,
  });

  final String id;

  /// A name for people, such as "Kartu SD Sony A7".
  final String name;
  final Source source;
  final DateTime startedAt;
  final DateTime? finishedAt;
  final int itemCount;
  final int intactCount;
  final ScanStatus status;

  /// Set when nearly everything found is of one kind.
  final Kind? dominantKind;

  /// The session came from an image file that is no longer where it was.
  /// Its list of files still opens; previews and restoring need the file.
  final bool imageMissing;

  /// The session read a drive that is not open any more: the app was
  /// restarted, or the card was pulled out. Its list of files still opens;
  /// previews and restoring need the drive scanned again.
  final bool driveMissing;

  /// FAT and exFAT do not record when a file was deleted.
  bool get recordsDeletionDate {
    final fs = source.filesystem?.toLowerCase();
    return fs == 'ntfs' || fs == 'ext4';
  }
}

enum SortKey { found, name, date, size, health }

/// A filter over the items of a session. Every part narrows the result;
/// an empty set or `null` means "do not filter on this".
class ItemQuery {
  const ItemQuery({
    this.kinds = const {},
    this.badges = const {},
    this.folder,
    this.withoutFolder = false,
    this.text = '',
    this.state,
    this.day,
    this.collectionId,
    this.sort = SortKey.found,
    this.ascending = true,
  });

  final Set<Kind> kinds;
  final Set<Badge> badges;

  /// Items in this folder or below it.
  final String? folder;

  /// Only items whose folder is not recorded.
  final bool withoutFolder;

  /// Matches names and folders, ignoring case.
  final String text;
  final ItemState? state;

  /// Only items dated on this day (UTC).
  final DateTime? day;

  /// Only items of this smart collection.
  final String? collectionId;
  final SortKey sort;
  final bool ascending;

  static const _keep = Object();

  ItemQuery copyWith({
    Set<Kind>? kinds,
    Set<Badge>? badges,
    Object? folder = _keep,
    bool? withoutFolder,
    String? text,
    Object? state = _keep,
    Object? day = _keep,
    Object? collectionId = _keep,
    SortKey? sort,
    bool? ascending,
  }) => ItemQuery(
    kinds: kinds ?? this.kinds,
    badges: badges ?? this.badges,
    folder: identical(folder, _keep) ? this.folder : folder as String?,
    withoutFolder: withoutFolder ?? this.withoutFolder,
    text: text ?? this.text,
    state: identical(state, _keep) ? this.state : state as ItemState?,
    day: identical(day, _keep) ? this.day : day as DateTime?,
    collectionId: identical(collectionId, _keep)
        ? this.collectionId
        : collectionId as String?,
    sort: sort ?? this.sort,
    ascending: ascending ?? this.ascending,
  );

  /// A text form that is equal exactly when two queries are.
  String get key {
    final k = kinds.map((e) => e.index).toList()..sort();
    final b = badges.map((e) => e.index).toList()..sort();
    return [
      k.join(','),
      b.join(','),
      folder ?? '\u0000',
      withoutFolder,
      text.toLowerCase(),
      state?.index ?? -1,
      day?.millisecondsSinceEpoch ?? -1,
      collectionId ?? '\u0000',
      sort.index,
      ascending,
    ].join('|');
  }
}

/// One page of a result.
class ItemPage {
  const ItemPage({
    required this.offset,
    required this.items,
    required this.total,
  });

  final int offset;
  final List<FoundItem> items;

  /// How many items match the query in all.
  final int total;
}

/// Counts for the chips above the results.
class ResultCounts {
  const ResultCounts({
    required this.total,
    required this.bytes,
    required this.byBadge,
    required this.byKind,
  });

  static const empty = ResultCounts(
    total: 0,
    bytes: 0,
    byBadge: {},
    byKind: {},
  );

  /// Items matching the whole query.
  final int total;
  final int bytes;

  /// Items per badge, matching the query without its badge filter.
  final Map<Badge, int> byBadge;

  /// Items per kind, matching the query without its kind filter.
  final Map<Kind, int> byKind;
}

/// A folder of the original tree, with how many found items lie below it.
class FolderNode {
  const FolderNode({
    required this.path,
    required this.name,
    required this.count,
    this.children = const [],
  });

  final String path;
  final String name;
  final int count;
  final List<FolderNode> children;
}

/// The original folders of a session.
class FolderTree {
  const FolderTree({
    required this.total,
    required this.roots,
    required this.withoutFolder,
  });

  final int total;
  final List<FolderNode> roots;

  /// Items found without any record of their folder.
  final int withoutFolder;
}

/// One day on the timeline.
class DayBucket {
  const DayBucket({required this.day, required this.count});

  final DateTime day;
  final int count;
}

enum CollectionType { event, camera, whatsapp, screenshots, documents }

/// A ready-made group, for people who do not think in filters.
class SmartCollection {
  const SmartCollection({
    required this.id,
    required this.type,
    required this.count,
    this.label,
    this.day,
    this.photos = 0,
    this.videos = 0,
  });

  final String id;
  final CollectionType type;
  final int count;

  /// The camera or phone, for [CollectionType.camera].
  final String? label;

  /// The day, for [CollectionType.event].
  final DateTime? day;
  final int photos;
  final int videos;
}

/// How deep the health check went for a file.
enum CheckDepth { none, structure, sample, full }

/// Why a damaged file can be repaired.
enum RepairHint { missingIndex, fragmented }

/// Everything known about one item, for the preview.
class ItemDetail {
  const ItemDetail({
    required this.item,
    required this.checkDepth,
    this.takenAt,
    this.createdAt,
    this.device,
    this.width,
    this.height,
    this.deletedAt,
    this.repairHint,
    this.fragments = 1,
  });

  final FoundItem item;
  final CheckDepth checkDepth;

  /// When the photo or video was taken.
  final Sourced<DateTime>? takenAt;

  /// When a document was made, as the document says.
  final Sourced<DateTime>? createdAt;

  /// The camera or phone.
  final Sourced<String>? device;
  final int? width;
  final int? height;

  /// `null` when the filesystem does not record deletions.
  final Sourced<DateTime>? deletedAt;
  final RepairHint? repairHint;

  /// In how many pieces the file lies on the disk.
  final int fragments;
}

/// A decoded picture: `width * height * 4` bytes, RGBA.
class PreviewImage {
  const PreviewImage({
    required this.width,
    required this.height,
    required this.rgba,
  });

  final int width;
  final int height;
  final Uint8List rgba;
}

/// Which items of a result are chosen for restore.
///
/// Intact files are chosen unless [removed]; anything else only when
/// [added]. This stays small however many items the session holds.
class Selection {
  const Selection({
    this.intactByDefault = true,
    this.added = const {},
    this.removed = const {},
  });

  final bool intactByDefault;
  final Set<int> added;
  final Set<int> removed;

  bool contains(FoundItem item) {
    if (added.contains(item.id)) return true;
    if (removed.contains(item.id)) return false;
    return intactByDefault && item.health == Health.intact;
  }
}

/// How restored files are laid out in the destination.
enum RestoreLayout { original, byKindAndDate, flat }

/// What to restore, and how.
class RestoreRequest {
  const RestoreRequest({
    required this.sessionId,
    required this.query,
    required this.selection,
    this.includePartial = false,
    this.layout = RestoreLayout.original,
    this.partialMark = 'partial',
  });

  final String sessionId;
  final ItemQuery query;
  final Selection selection;

  /// Also save chosen partial files, into `_Sebagian`.
  final bool includePartial;
  final RestoreLayout layout;

  /// What stands in brackets in the name of a file that could not be read
  /// completely, in the user's language.
  final String partialMark;

  RestoreRequest marking(String partialMark) => RestoreRequest(
    sessionId: sessionId,
    query: query,
    selection: selection,
    includePartial: includePartial,
    layout: layout,
    partialMark: partialMark,
  );
}

/// What a restore would do, before anything is written.
class RestorePlan {
  const RestorePlan({
    required this.count,
    required this.bytes,
    required this.intactCount,
    required this.partialCount,
    required this.partialAvailable,
    required this.estimate,
  });

  static const empty = RestorePlan(
    count: 0,
    bytes: 0,
    intactCount: 0,
    partialCount: 0,
    partialAvailable: 0,
    estimate: Duration.zero,
  );

  /// Files that would be written, and their size.
  final int count;
  final int bytes;
  final int intactCount;

  /// Partial files among them.
  final int partialCount;

  /// Partial files matching the query, whether chosen or not.
  final int partialAvailable;
  final Duration estimate;

  bool get allIntact => count > 0 && intactCount == count;
}

enum SkipReason {
  partialNotIncluded,
  writeFailed,

  /// The source could not give the file.
  unreadable,
}

/// A file that was written with gaps, because the drive could not give all
/// of it. This is not [Health.partial], which is about what was found.
class GappedFile {
  const GappedFile({
    required this.path,
    required this.missingBytes,
    this.startMissing = false,
  });

  final String path;

  /// How much of it is missing, and zero in the file.
  final int missingBytes;

  /// Whether the start is missing. Few programs open such a file.
  final bool startMissing;

  /// The file's name, on whichever system the path is from.
  String get name => path.substring(path.lastIndexOf(RegExp(r'[/\\]')) + 1);
}

/// What a restore did.
class RestoreSummary {
  const RestoreSummary({
    required this.saved,
    required this.verified,
    required this.bytes,
    required this.folder,
    this.gapped = const [],
    this.skipped = const {},
    this.failure,
  });

  /// Files saved whole, and their size.
  final int saved;

  /// Those of them that were read back and compared with the source.
  final int verified;

  /// Files saved with gaps. They count neither as saved nor as verified.
  final List<GappedFile> gapped;
  final int bytes;

  /// The session folder inside the destination.
  final String folder;
  final Map<SkipReason, int> skipped;

  /// Why the restore as a whole was refused or ended early: one of the
  /// failures named in this file.
  final String? failure;
}

/// One step of a restore. The last one carries the [summary].
class RestoreProgress {
  const RestoreProgress({
    required this.filesDone,
    required this.filesTotal,
    required this.bytesDone,
    required this.bytesTotal,
    this.currentName,
    this.retrying = false,
    this.summary,
  });

  final int filesDone;
  final int filesTotal;
  final int bytesDone;
  final int bytesTotal;
  final String? currentName;

  /// Whether the whole files are done, and the damaged ones are read again.
  final bool retrying;
  final RestoreSummary? summary;

  double get fraction =>
      bytesTotal == 0 ? 0 : (bytesDone / bytesTotal).clamp(0, 1).toDouble();
}
