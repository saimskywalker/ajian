import '../../engine/eraser.dart';
import '../../l10n/gen/app_localizations.dart';

/// The engine's reason for leaving something alone, in words.
String reasonText(AppLocalizations l, EraseReason why) => switch (why.code) {
  'filesystem_root' => l.lsWhyFilesystemRoot,
  'mount_point' => l.lsWhyMountPoint,
  'home_folder' => l.lsWhyHomeFolder,
  'system_folder' => l.lsWhySystemFolder,
  'app_data' => l.lsWhyAppData,
  'holds_protected' => l.lsWhyHoldsProtected,
  'chosen_link' => l.lsWhyChosenLink,
  'not_a_file' => l.lsWhyNotAFile,
  'hard_linked' => l.lsWhyHardLinked('${why.names ?? ''}'),
  'mount_unknown' => l.lsWhyMountUnknown,
  'same_number' => l.lsWhySameNumber,
  'too_many' => l.lsWhyTooMany,
  'cloud_only' => l.lsWhyCloudOnly,
  'read_only' => l.lsWhyReadOnly,
  'locked' => l.lsWhyLocked,
  'in_use' => l.lsWhyInUse,
  'too_deep' => l.lsWhyTooDeep,
  'missing' => l.lsWhyMissing,
  'changed' => l.lsWhyChanged,
  'folder_not_empty' => l.lsWhyFolderNotEmpty,
  'stopped' => l.lsWhyStopped,
  'io' => l.lsWhyIo(why.detail ?? ''),
  _ => l.lsWhyOther(why.detail ?? why.code),
};

/// The engine's reason why old contents may survive, in words.
String remainsText(AppLocalizations l, String remains) => switch (remains) {
  'drive_may_keep_old_blocks' => l.lsRemainDriveMayKeepOldBlocks,
  'copy_on_write' => l.lsRemainCopyOnWrite,
  'shared_blocks' => l.lsRemainSharedBlocks,
  'snapshots' => l.lsRemainSnapshots,
  'journal' => l.lsRemainJournal,
  'network_drive' => l.lsRemainNetworkDrive,
  'unknown_filesystem' => l.lsRemainUnknownFilesystem,
  'synced_folder' => l.lsRemainSyncedFolder,
  'compressed' => l.lsRemainCompressed,
  'sparse' => l.lsRemainSparse,
  'extra_data' => l.lsRemainExtraData,
  'block_tail' => l.lsRemainBlockTail,
  'not_flushed' => l.lsRemainNotFlushed,
  _ => l.lsRemainOther,
};

/// What happened to an item, in words that claim no more than the engine.
String outcomeText(AppLocalizations l, EraseEntry entry) =>
    switch (entry.outcome) {
      'overwritten' => l.lsOutOverwritten,
      'may_remain' => l.lsOutMayRemain,
      'deleted_only' when entry.kind == EraseKind.link => l.lsOutLink,
      'deleted_only' => l.lsOutDeletedOnly,
      'folder_removed' => l.lsOutFolder,
      'kept' when entry.contentsLost => l.lsOutKeptLost,
      'kept' => l.lsOutKept,
      _ => l.lsOutOther,
    };

String failureText(AppLocalizations l, EraseFailure? failure) =>
    switch (failure?.code) {
      'home_unknown' => l.lsFailHome,
      'unprotected' => l.lsFailUnprotected(
        failure?.path ?? '',
        failure?.detail ?? '',
      ),
      'planning' => l.lsFailPlanning,
      // Not knowing what went wrong, assume the worst.
      _ => l.lsFailErasing,
    };
