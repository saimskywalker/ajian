import '../../engine/models.dart';
import '../../l10n/gen/app_localizations.dart';
import '../../util/format.dart';

/// What a source is called, as the user knows it.
String sourceName(AppLocalizations l, Source source) => switch (source.kind) {
  SourceKind.sdCard => l.sourceSdCard,
  SourceKind.flashDrive => l.sourceFlashDrive,
  SourceKind.externalDrive => l.sourceExternal,
  SourceKind.internalDrive => l.sourceInternal(source.label ?? ''),
  SourceKind.imageFile => source.model,
};

/// The source inside a sentence: "kartu SD ini".
String sourceRef(AppLocalizations l, Source source) => switch (source.kind) {
  SourceKind.sdCard => l.refSdCard,
  SourceKind.flashDrive => l.refFlashDrive,
  SourceKind.externalDrive => l.refExternal,
  SourceKind.internalDrive => l.refInternal(source.label ?? ''),
  SourceKind.imageFile => l.refImage,
};

String mediumName(AppLocalizations l, Medium medium) => switch (medium) {
  Medium.flash => l.mediumFlash,
  Medium.hdd => l.mediumHdd,
  Medium.ssd => l.mediumSsd,
  Medium.image => l.mediumImage,
};

/// Maker, size and filesystem: "SanDisk Extreme 64 GB · exFAT".
String sourceModel(AppLocalizations l, Fmt fmt, Source source) => [
  if (source.kind == SourceKind.imageFile)
    l.sourceImage
  else
    '${source.model} ${fmt.bytes(source.sizeBytes)}',
  ?source.filesystem,
  if (source.trim) l.trimOn,
].join(' · ');

String chanceText(AppLocalizations l, Chance chance) => switch (chance) {
  Chance.good => l.chanceGood,
  Chance.lowTrim => l.chanceLow,
  Chance.unknown => l.chanceUnknown,
};

String kindName(AppLocalizations l, Kind kind) => switch (kind) {
  Kind.photo => l.kindPhoto,
  Kind.video => l.kindVideo,
  Kind.document => l.kindDocument,
  Kind.audio => l.kindAudio,
  Kind.archive => l.kindArchive,
  Kind.other => l.kindOther,
};

/// The name to show for an item, also when nothing records one.
String itemName(AppLocalizations l, FoundItem item) =>
    item.name?.value ??
    switch (item.kind) {
      Kind.photo => l.noNamePhoto,
      Kind.video => l.noNameVideo,
      _ => l.noNameFile,
    };

/// Where a value came from, in the user's words.
String provenanceText(
  AppLocalizations l,
  Provenance from, {
  required Kind kind,
  SourceKind? source,
}) => switch (from) {
  Provenance.filesystem =>
    source == SourceKind.sdCard ? l.provFilesystemCard : l.provFilesystem,
  Provenance.journal => l.provJournal,
  Provenance.recycleBin => l.provRecycleBin,
  Provenance.content => switch (kind) {
    Kind.photo => l.provContentPhoto,
    Kind.video => l.provContentVideo,
    _ => l.provContentFile,
  },
  Provenance.derived => l.provDerived,
};

/// Where a time came from. A time from inside a file is what some clock
/// showed, so this says which zone that clock was in, or that nobody knows.
String timeSource(
  AppLocalizations l,
  Sourced<DateTime> time, {
  required Kind kind,
  SourceKind? source,
}) {
  final from = provenanceText(l, time.from, kind: kind, source: source);
  if (time.from != Provenance.content) return from;
  final offset = time.offsetMinutes;
  if (offset == null) return l.provZoneUnknown(from);
  final hours = offset.abs() ~/ 60;
  final minutes = offset.abs() % 60;
  final zone = [
    'UTC',
    if (offset != 0) offset < 0 ? '-$hours' : '+$hours',
    if (minutes != 0) ':${'$minutes'.padLeft(2, '0')}',
  ].join();
  return l.provZone(from, zone);
}

String sessionSummary(AppLocalizations l, Fmt fmt, SessionInfo s) {
  final count = fmt.count(s.itemCount);
  final intact = fmt.count(s.intactCount);
  return switch (s.dominantKind) {
    Kind.photo => l.sessionSummaryPhotos(count, intact),
    Kind.video => l.sessionSummaryVideos(count, intact),
    Kind.document => l.sessionSummaryDocs(count, intact),
    _ => l.sessionSummary(count, intact),
  };
}
