/// The door between the interface and Lebur Saketi, the part of the engine
/// that erases for good.
///
/// The engine decides what may be erased and says what became of it. These
/// classes only carry its words; nothing here judges, corrects or adds.
library;

/// How far a plan and its erase are.
enum ErasePhase {
  planning,

  /// Waiting for the confirmation. Nothing was touched.
  planned,
  erasing,
  done,
  failed,
}

/// A list the engine hands out in pages.
enum ErasePart {
  /// What the plan would erase.
  planned,

  /// What the plan leaves alone.
  skipped,

  /// Every planned item and what happened to it.
  result,

  /// Of the result, only what is still there.
  kept,
}

enum EraseKind { file, folder, link }

/// A reason why old contents may survive, by the engine's name for it, and
/// how many files it concerns.
typedef EraseDoubt = ({String remains, int files});

/// Why something is not erased, by the engine's name for it.
class EraseReason {
  const EraseReason(this.code, {this.names, this.detail});

  final String code;

  /// How many names the contents have, for `hard_linked`.
  final int? names;

  /// The system's own words, when there are any.
  final String? detail;
}

/// What a plan comes to.
class ErasePlan {
  const ErasePlan({
    required this.items,
    required this.files,
    required this.folders,
    required this.links,
    required this.bytes,
    required this.skipped,
    required this.warnings,
    required this.phrase,
  });

  final int items;
  final int files;
  final int folders;
  final int links;
  final int bytes;

  /// How many things are left alone.
  final int skipped;
  final List<EraseDoubt> warnings;

  /// What the person has to type to confirm this plan and no other.
  final String phrase;
}

/// What an erase came to. Every planned item is in one of the counts from
/// [overwritten] to [kept].
class EraseResult {
  const EraseResult({
    this.overwritten = 0,
    this.mayRemain = 0,
    this.deletedOnly = 0,
    this.foldersRemoved = 0,
    this.linksRemoved = 0,
    this.kept = 0,
    this.contentsLost = 0,
    this.stopped = false,
    this.untouched = false,
    this.doubts = const [],
  });

  final int overwritten;
  final int mayRemain;
  final int deletedOnly;
  final int foldersRemoved;
  final int linksRemoved;

  /// Still there.
  final int kept;

  /// Of those still there, the ones whose contents are lost.
  final int contentsLost;

  /// Whether anything is still there because the erase was stopped.
  final bool stopped;

  /// Whether every item is as it was: nothing erased, damaged or renamed.
  final bool untouched;
  final List<EraseDoubt> doubts;

  int get total =>
      overwritten +
      mayRemain +
      deletedOnly +
      foldersRemoved +
      linksRemoved +
      kept;
}

/// Why a job as a whole could not go on.
class EraseFailure {
  const EraseFailure(this.code, {this.path, this.detail});

  final String code;
  final String? path;
  final String? detail;
}

/// The state of a plan and its erase.
class EraseStatus {
  const EraseStatus({
    required this.phase,
    this.plan,
    this.refused = false,
    this.itemsDone = 0,
    this.bytesDone = 0,
    this.stopping = false,
    this.result,
    this.failure,
  });

  final ErasePhase phase;
  final ErasePlan? plan;

  /// The confirmation did not fit the plan. Nothing was touched.
  final bool refused;
  final int itemsDone;
  final int bytesDone;
  final bool stopping;
  final EraseResult? result;
  final EraseFailure? failure;
}

/// One row of a list.
class EraseEntry {
  const EraseEntry({
    required this.path,
    this.kind,
    this.size = 0,
    this.outcome,
    this.why,
    this.remains = const [],
    this.contentsLost = false,
    this.leftAs,
  });

  final String path;

  /// `null` for something left out of the plan.
  final EraseKind? kind;
  final int size;

  /// What happened, by the engine's name for it; `null` in a plan.
  final String? outcome;
  final EraseReason? why;
  final List<String> remains;
  final bool contentsLost;

  /// The name it is left under, when it could not get its own back.
  final String? leftAs;
}

abstract interface class Eraser {
  /// [paths] the way the engine writes them for people: nothing invisible,
  /// and no name that can pass for another.
  List<String> shown(List<String> paths);

  /// Starts listing what erasing [paths] would do and returns the job's
  /// number. Changes nothing.
  Future<int> plan(List<String> paths);

  EraseStatus poll(int job);

  /// Rows of a list, from [offset] on.
  Future<List<EraseEntry>> page(
    int job,
    ErasePart part, {
    required int offset,
    required int limit,
  });

  /// Erases what the job's plan lists, if [confirmation] is its phrase.
  Future<void> erase(int job, String confirmation);

  /// Tells the erase to stop. What is erased stays erased.
  void stop(int job);

  /// Forgets a job, and stops it if it still erases.
  Future<void> close(int job);
}
