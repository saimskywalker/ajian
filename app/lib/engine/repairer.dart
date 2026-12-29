/// The door between the interface and Rawa Rontek, the part of the engine
/// that gives a cut-off video a new index.
///
/// The engine only reads the broken video and never overwrites a file. It
/// says what it did and what stays doubtful. These classes carry its words;
/// nothing here judges or adds.
library;

/// How far a repair is.
enum RepairPhase {
  running,

  /// The new file is there.
  done,

  /// There is no new file.
  failed,
}

enum RepairStage { reading, writing, checking }

enum RepairSound {
  /// Neither the recording's index nor the healthy video has any.
  notRecorded,
  found,

  /// There should be some, but the new file has none.
  notFound,
}

/// What a repair found and did.
class RepairReport {
  const RepairReport({
    required this.rebuilt,
    required this.mediaBytes,
    required this.usedBytes,
    required this.outputBytes,
    this.video,
    this.sound = RepairSound.notRecorded,
    this.soundLength = Duration.zero,
    this.damagedPlaces = 0,
    this.lastFrameCut = false,
    this.stoppedEarly = false,
    this.guesses = const [],
  });

  /// Whether the index is new, made after the healthy video. Otherwise it is
  /// the recording's own, cut to what is there.
  final bool rebuilt;

  /// `null` when the new file holds no picture.
  final ({Duration length, int width, int height})? video;
  final RepairSound sound;
  final Duration soundLength;

  /// How much picture and sound data the broken file holds, as far as the
  /// engine can tell, and how much of it is in the new file.
  final int mediaBytes;
  final int usedBytes;
  final int damagedPlaces;

  /// The recording ends in the middle of something, which was left out.
  final bool lastFrameCut;

  /// A limit on the work ended the search, so there may be more.
  final bool stoppedEarly;

  /// What was assumed, by the engine's names.
  final List<String> guesses;
  final int outputBytes;
}

/// The state of a repair.
class RepairStatus {
  const RepairStatus({
    required this.phase,
    this.stage = RepairStage.reading,
    this.done = 0,
    this.total = 0,
    this.stopping = false,
    this.report,
    this.failure,
  });

  final RepairPhase phase;
  final RepairStage stage;

  /// Bytes of the current stage.
  final int done;
  final int total;
  final bool stopping;
  final RepairReport? report;

  /// Why there is no new file, by the engine's name for it.
  final String? failure;
}

abstract interface class Repairer {
  /// `true` when nothing is read or written.
  bool get isSimulated;

  /// [path] the way the engine writes it for people, with characters that
  /// cannot be seen written out.
  String shown(String path);

  /// Starts repairing [broken] into the new file [output] and returns the
  /// job's number. [reference] is a healthy video of the same camera.
  int start({
    required String broken,
    String? reference,
    required String output,
  });

  RepairStatus poll(int job);

  /// Tells the repair to stop. It then leaves no file.
  void stop(int job);

  /// Forgets a job, and stops it if it still runs.
  void close(int job);
}
