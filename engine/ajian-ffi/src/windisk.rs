//! Which drives Windows knows, and which of them a folder is on.
//!
//! The counterpart of `media.rs`. A name such as `\\.\PhysicalDrive1` goes
//! to whatever is plugged in next, and serial numbers are missing or the
//! same on cheap cards. A drive is therefore told apart by its place in the
//! system's list of devices together with the moment it arrived there, and a
//! card in a reader also by how often the reader has seen its card change:
//! the reader stays when only the card is swapped. Once the drive is open,
//! `watch.rs` decides what a new count means.
//!
//! A destination is followed from the open folder to its volume, and from
//! there to every drive the volume lies on. It only counts as another drive
//! when all of them are real hardware; a disk image, a storage pool or a
//! network folder is "unknown", which refuses.
//!
//! Everything here is asked without administrator rights, and nothing is
//! read from a drive. The `unsafe` is in the module `call`.

use std::hash::{DefaultHasher, Hash, Hasher};

use ajian_broker::disk::{Bus, Description};
pub(crate) use ajian_broker::disk::{MEDIA_CHANGED, is_disconnect};

use crate::watch::{Count, READY_TRIES, UNCLEAR_TRIES};
use crate::wire::DriveKind;

/// Whether there is a card or disk in the drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Medium {
    /// The same one as long as the number stays. `None` for a drive whose
    /// disk cannot be taken out.
    Present(Option<u32>),
    Absent,
}

/// Which drive a name stands for now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Identity {
    /// The number the app knows the drive by.
    pub(crate) id: u64,
    /// The number in its name.
    pub(crate) chain: u32,
    pub(crate) medium: Medium,
    /// Its place in the list of devices, and when it arrived there.
    instance: String,
    arrived: u64,
}

impl Identity {
    fn new(number: u32, medium: Medium, instance: String, arrived: u64) -> Self {
        let mut hasher = DefaultHasher::new();
        let count = match medium {
            Medium::Present(count) => count,
            Medium::Absent => None,
        };
        (&instance, arrived, count).hash(&mut hasher);
        Self {
            // The app keeps it in a signed number, and zero is no drive.
            id: (hasher.finish() >> 1).max(1),
            chain: number,
            medium,
            instance,
            arrived,
        }
    }
}

#[cfg(windows)]
impl Identity {
    /// Whether `other` is the same drive, whatever card is in it.
    pub(crate) fn is_same_drive(&self, other: &Self) -> bool {
        (self.chain, self.arrived, &self.instance) == (other.chain, other.arrived, &other.instance)
    }
}

/// The system did not answer, or not with certainty.
#[derive(Debug)]
pub(crate) struct Unknown;

/// What kind of drive it is, for its picture and its texts.
fn kind_of(description: &Description) -> DriveKind {
    const CARD: [&str; 5] = ["SD", "SDHC", "SDXC", "MMC", "MICROSD"];
    let name = description.name.to_ascii_uppercase();
    let says_card = name.contains("CARD READER")
        || name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| CARD.contains(&word));
    if description.bus == Bus::Card || says_card {
        DriveKind::SdCard
    } else if description.removable {
        DriveKind::UsbStick
    } else {
        DriveKind::External
    }
}

/// The texts in a list where each ends with a zero, and the list with
/// another one.
fn texts(list: &[u16]) -> Vec<String> {
    list.split(|unit| *unit == 0)
        .take_while(|text| !text.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

/// Whether the Windows error `code` says that nothing is under a name, or
/// that the device behind it has gone.
const fn is_absent(code: i32) -> bool {
    // ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND.
    matches!(code, 2 | 3) || is_disconnect(code)
}

/// `ERROR_NOT_READY`: what an empty reader says, and a drive that starts.
const NOT_READY: i32 = 21;

/// What the answer about the card means; `answer` is how often it was
/// changed, or the Windows error.
fn count_of(answer: Result<Option<u32>, Option<i32>>) -> Count {
    match answer {
        Ok(Some(count)) => Count::Is(count),
        Err(Some(NOT_READY)) => Count::NotReady,
        // A drive that only started anew may say so as well.
        Err(Some(MEDIA_CHANGED)) => Count::Changed,
        Err(Some(code)) if is_disconnect(code) => Count::Gone,
        // Without the count nobody would notice a swapped card.
        Ok(None) => Count::Failed("the drive does not count its cards".to_owned()),
        Err(code) => Count::Failed(format!(
            "the drive does not say which card it holds: error {}",
            code.unwrap_or(0)
        )),
    }
}

/// The card in a drive, for a list or before it is opened. `count` asks for
/// it as [`count_of`] takes it, `pause` waits before it is asked again.
fn medium_of(
    count: &dyn Fn() -> Result<Option<u32>, Option<i32>>,
    pause: &dyn Fn(),
) -> Result<Medium, Unknown> {
    const NO_MEDIA: i32 = 1112;

    let mut changed = 0u32;
    for number in 0..READY_TRIES {
        if number > 0 {
            pause();
        }
        let answer = count();
        if answer == Err(Some(NO_MEDIA)) {
            break;
        }
        match count_of(answer) {
            Count::Is(count) => return Ok(Medium::Present(Some(count))),
            Count::NotReady => {}
            Count::Changed => {
                changed = changed.saturating_add(1);
                if changed >= UNCLEAR_TRIES {
                    return Err(Unknown);
                }
            }
            Count::Gone | Count::Failed(_) => return Err(Unknown),
        }
    }
    Ok(Medium::Absent)
}

#[cfg(windows)]
pub(crate) use call::{
    CardReader, folder_is_on, geometry, identify, is_disk, list, open_folder_is_on,
};

#[cfg(windows)]
#[allow(unsafe_code)]
mod call {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::Path;
    use std::ptr;
    use std::thread;
    use std::time::Duration;

    use ajian_broker::disk::{self, Bus, Description, Query};
    use ajian_broker::windows::{ask, describe, number_of, open_to_ask};
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_DevNode_PropertyW,
        CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_ListW,
        CM_Get_Device_Interface_PropertyW, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW,
        CR_BUFFER_SMALL, CR_SUCCESS,
    };
    use windows_sys::Win32::Devices::Properties::{
        DEVPKEY_Device_InstanceId, DEVPKEY_Device_LastArrivalDate, DEVPROP_TYPE_FILETIME,
        DEVPROP_TYPE_STRING,
    };
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FindFirstVolumeW, FindNextVolumeW,
        FindVolumeClose, GetVolumeInformationW, GetVolumePathNamesForVolumeNameW,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::{
        SEM_FAILCRITICALERRORS, SetThreadErrorMode, THREAD_ERROR_MODE,
    };
    use windows_sys::Win32::System::Ioctl::GUID_DEVINTERFACE_DISK;

    use super::{Identity, Medium, Unknown, count_of, is_absent, kind_of, medium_of, texts};
    use crate::Result;
    use crate::device::UNKNOWN_DRIVE;
    use crate::watch::{Count, Reader};
    use crate::wire::Drive;

    /// How long to wait before a drive that is not ready is asked again:
    /// about four seconds in all.
    const BETWEEN_TRIES: Duration = Duration::from_millis(250);

    /// The most units a list of names may have.
    const MAX_LIST: usize = 1 << 20;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn units(len: usize) -> u32 {
        u32::try_from(len).unwrap_or(0)
    }

    /// The names of every disk that is present, each a path to open it by.
    fn interfaces() -> std::result::Result<Vec<String>, Unknown> {
        // Drives may arrive between the two questions.
        for _ in 0..8 {
            let mut len = 0u32;
            // SAFETY: a live number to fill, a constant GUID, and no filter.
            let asked = unsafe {
                CM_Get_Device_Interface_List_SizeW(
                    &raw mut len,
                    ptr::from_ref(&GUID_DEVINTERFACE_DISK),
                    ptr::null(),
                    CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
                )
            };
            let room = usize::try_from(len).map_err(|_| Unknown)?;
            if asked != CR_SUCCESS || room > MAX_LIST {
                return Err(Unknown);
            }
            let mut list = vec![0u16; room.max(2)];
            // SAFETY: as above, with a live buffer and its length.
            let got = unsafe {
                CM_Get_Device_Interface_ListW(
                    ptr::from_ref(&GUID_DEVINTERFACE_DISK),
                    ptr::null(),
                    list.as_mut_ptr(),
                    units(list.len()),
                    CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
                )
            };
            match got {
                CR_SUCCESS => return Ok(texts(&list)),
                CR_BUFFER_SMALL => {}
                _ => return Err(Unknown),
            }
        }
        Err(Unknown)
    }

    /// The place in the list of devices of the disk `interface`.
    fn instance_of(interface: &str) -> Option<String> {
        let name = wide(interface);
        let mut value = vec![0u8; 2048];
        let (mut kind, mut len) = (0u32, units(value.len()));
        // SAFETY: a text with its end, a constant key, and live places for
        // the type and the value, with the room for it in bytes.
        let got = unsafe {
            CM_Get_Device_Interface_PropertyW(
                name.as_ptr(),
                ptr::from_ref(&DEVPKEY_Device_InstanceId),
                &raw mut kind,
                value.as_mut_ptr(),
                &raw mut len,
                0,
            )
        };
        if got != CR_SUCCESS || kind != DEVPROP_TYPE_STRING {
            return None;
        }
        let units: Vec<u16> = value
            .get(..usize::try_from(len).ok()?)?
            .chunks_exact(2)
            .filter_map(|pair| Some(u16::from_le_bytes(pair.try_into().ok()?)))
            .collect();
        texts(&units).into_iter().next()
    }

    /// When the device `instance` arrived, in units of 100 ns.
    fn arrival_of(instance: &str) -> Option<u64> {
        let name = wide(instance);
        let mut device = 0u32;
        // SAFETY: a live number to fill and a text with its end.
        let found =
            unsafe { CM_Locate_DevNodeW(&raw mut device, name.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
        if found != CR_SUCCESS {
            return None;
        }
        let mut value = [0u8; 8];
        let (mut kind, mut len) = (0u32, units(value.len()));
        // SAFETY: a constant key, and live places for the type and the
        // value, with the room for it in bytes.
        let got = unsafe {
            CM_Get_DevNode_PropertyW(
                device,
                ptr::from_ref(&DEVPKEY_Device_LastArrivalDate),
                &raw mut kind,
                value.as_mut_ptr(),
                &raw mut len,
                0,
            )
        };
        let time = u64::from_le_bytes(value);
        let known = got == CR_SUCCESS
            && kind == DEVPROP_TYPE_FILETIME
            && len == units(value.len())
            && time != 0;
        known.then_some(time)
    }

    /// How often the card in the drive behind `file` was changed.
    fn count_in(file: &File) -> std::result::Result<Option<u32>, Option<i32>> {
        ask(file, Query::MediaCount)
            .map(|answer| disk::media_count(&answer))
            .map_err(|error| error.raw_os_error())
    }

    /// A drive whose card can be changed, open for reading.
    pub(crate) struct CardReader(pub(crate) File);

    impl Reader for CardReader {
        fn count(&self) -> Count {
            count_of(count_in(&self.0))
        }

        fn size(&self) -> Option<u64> {
            let (sector, count) = geometry(&self.0)?;
            count.checked_mul(u64::from(sector))
        }

        fn count_of_error(&self, error: &io::Error) -> Count {
            count_of(Err(error.raw_os_error()))
        }

        fn pause(&self) {
            thread::sleep(BETWEEN_TRIES);
        }
    }

    /// Whether `file` is the disk with the number `number`.
    pub(crate) fn is_disk(file: &File, number: u32) -> std::result::Result<bool, Unknown> {
        match number_of(file) {
            Ok(there) => Ok(there == number),
            Err(error) if error.raw_os_error().is_some_and(is_absent) => Ok(false),
            Err(_) => Err(Unknown),
        }
    }

    /// The size of a sector and the number of sectors of the disk behind
    /// `file`; `None` for anything else, and for an empty card reader.
    pub(crate) fn geometry(file: &File) -> Option<(u32, u64)> {
        let (sector, size) = disk::geometry(&ask(file, Query::Geometry).ok()?)?;
        Some((sector, size.checked_div(u64::from(sector))?))
    }

    fn identity(
        interface: &str,
        file: &File,
        description: &Description,
    ) -> std::result::Result<Identity, Unknown> {
        let instance = instance_of(interface).ok_or(Unknown)?;
        let arrived = arrival_of(&instance).ok_or(Unknown)?;
        let medium = if description.removable {
            medium_of(&|| count_in(file), &|| thread::sleep(BETWEEN_TRIES))?
        } else {
            Medium::Present(None)
        };
        let number = number_of(file).map_err(|_| Unknown)?;
        Ok(Identity::new(number, medium, instance, arrived))
    }

    /// The disk with the number `number`, as the system knows it now; `None`
    /// when it knows no such disk.
    pub(crate) fn identify(number: u32) -> std::result::Result<Option<Identity>, Unknown> {
        let mut doubtful = false;
        for interface in interfaces()? {
            let there = open_to_ask(&interface).and_then(|file| Ok((number_of(&file)?, file)));
            match there {
                Ok((there, file)) if there == number => {
                    let description = describe(&file).map_err(|_| Unknown)?;
                    return identity(&interface, &file, &description).map(Some);
                }
                Ok(_) => {}
                Err(error) => doubtful |= !error.raw_os_error().is_some_and(is_absent),
            }
        }
        if doubtful { Err(Unknown) } else { Ok(None) }
    }

    /// The names of all volumes, without a `\` at the end.
    fn volumes() -> Vec<String> {
        struct Search(HANDLE);
        impl Drop for Search {
            fn drop(&mut self) {
                // SAFETY: a search that was started and is closed once.
                unsafe { FindVolumeClose(self.0) };
            }
        }

        let mut out = Vec::new();
        let mut name = [0u16; 128];
        let len = units(name.len());
        // SAFETY: a live buffer with its length.
        let search = unsafe { FindFirstVolumeW(name.as_mut_ptr(), len) };
        if search == INVALID_HANDLE_VALUE {
            return out;
        }
        let search = Search(search);
        loop {
            let found = texts(&name).into_iter().next().unwrap_or_default();
            out.push(found.trim_end_matches('\\').to_owned());
            // SAFETY: an open search, and a live buffer with its length.
            if unsafe { FindNextVolumeW(search.0, name.as_mut_ptr(), len) } == 0 {
                return out;
            }
        }
    }

    /// The numbers of the drives the volume named `volume` lies on.
    fn drives_of(volume: &str) -> io::Result<Vec<u32>> {
        let answer = ask(&open_to_ask(volume)?, Query::Extents)?;
        disk::extents(&answer).ok_or_else(|| io::ErrorKind::InvalidData.into())
    }

    /// The letters and folders the volume named `volume` is reached by.
    fn mounts_of(volume: &str) -> Vec<String> {
        let name = wide(&format!("{volume}\\"));
        let mut list = vec![0u16; 4096];
        let mut len = 0u32;
        // SAFETY: a text with its end, a live buffer with its length, and a
        // live number to fill.
        let got = unsafe {
            GetVolumePathNamesForVolumeNameW(
                name.as_ptr(),
                list.as_mut_ptr(),
                units(list.len()),
                &raw mut len,
            )
        };
        if got == 0 { Vec::new() } else { texts(&list) }
    }

    /// The name and the filesystem of the volume named `volume`; `None` when
    /// Windows recognises none.
    fn label_of(volume: &str) -> Option<(String, String)> {
        let root = wide(&format!("{volume}\\"));
        let (mut label, mut filesystem) = ([0u16; 261], [0u16; 261]);
        let mut before: THREAD_ERROR_MODE = 0;
        // Without this Windows would show a message of its own for a card
        // that was just pulled out.
        // SAFETY: a live place for the mode before, which is put back below.
        unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, &raw mut before) };
        // SAFETY: a text with its end and two live buffers with their
        // lengths; the other answers are not asked for.
        let got = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                label.as_mut_ptr(),
                units(label.len()),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                filesystem.as_mut_ptr(),
                units(filesystem.len()),
            )
        };
        // SAFETY: the mode this thread had before; nothing is asked for.
        unsafe { SetThreadErrorMode(before, ptr::null_mut()) };
        let first = |list: &[u16]| texts(list).into_iter().next().unwrap_or_default();
        (got != 0).then(|| (first(&label), first(&filesystem)))
    }

    /// The external drives that are connected and hold a card or disk.
    pub(crate) fn list() -> Result<Vec<Drive>> {
        let interfaces = interfaces().map_err(|_| "the drives could not be listed")?;
        let volumes: Vec<(String, Vec<u32>)> = volumes()
            .into_iter()
            .filter_map(|volume| {
                let drives = drives_of(&volume).ok()?;
                Some((volume, drives))
            })
            .collect();
        let mut out = Vec::new();
        for interface in interfaces {
            let Ok(file) = open_to_ask(&interface) else {
                continue;
            };
            let Ok(description) = describe(&file) else {
                continue;
            };
            if !description.is_external() {
                continue;
            }
            // An empty reader has no size. It is not waited for: many have
            // several slots, and the list is asked for often.
            let Some((sector, count)) = geometry(&file) else {
                continue;
            };
            // One that cannot be told from the next cannot be scanned.
            let Ok(identity) = identity(&interface, &file, &description) else {
                continue;
            };
            let own: Vec<&str> = volumes
                .iter()
                .filter(|(_, drives)| drives.contains(&identity.chain))
                .map(|(volume, _)| volume.as_str())
                .collect();
            let named = own.iter().find_map(|volume| label_of(volume));
            let some = |text: String| (!text.is_empty()).then_some(text);
            let (label, filesystem) = named.unwrap_or_default();
            let penalty = ask(&file, Query::SeekPenalty).ok();
            out.push(Drive {
                device: disk::path_of(identity.chain),
                size: count.saturating_mul(u64::from(sector)),
                kind: kind_of(&description),
                name: description.name,
                solid_state: penalty
                    .and_then(|answer| disk::seek_penalty(&answer))
                    .map(|penalty| !penalty),
                filesystem: some(filesystem),
                volume: some(label),
                mounts: own.iter().flat_map(|volume| mounts_of(volume)).collect(),
                registry_id: identity.id,
            });
        }
        out.sort_by(|a, b| a.device.cmp(&b.device));
        Ok(out)
    }

    fn bus_of(number: u32) -> Option<Bus> {
        let file = open_to_ask(disk::path_of(number)).ok()?;
        (number_of(&file).ok()? == number).then_some(())?;
        Some(describe(&file).ok()?.bus)
    }

    /// Whether `folder` is on the drive with the number `source`. An error
    /// when that cannot be said.
    pub(crate) fn folder_is_on(source: &u32, folder: &Path) -> Result<bool> {
        let folder = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(folder)
            .map_err(|e| format!("{UNKNOWN_DRIVE}: {e}"))?;
        open_folder_is_on(source, &folder)
    }

    /// As [`folder_is_on`], for a folder that is open.
    pub(crate) fn open_folder_is_on(source: &u32, folder: &File) -> Result<bool> {
        let unknown = |error: io::Error| format!("{UNKNOWN_DRIVE}: {error}");
        let volume = ajian_io::volume_of(folder).map_err(unknown)?;
        let drives = drives_of(&volume).map_err(unknown)?;
        disk::shares_drive(*source, &drives, &bus_of)
            .ok_or_else(|| format!("{UNKNOWN_DRIVE}: not a drive of its own"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn every_disk_has_a_number_of_its_own_that_stays() {
            let mut seen = Vec::new();
            for interface in interfaces().unwrap() {
                let number = number_of(&open_to_ask(&interface).unwrap()).unwrap();
                let Ok(Some(one)) = identify(number) else {
                    println!("skipped: {interface} does not say when it arrived");
                    continue;
                };
                assert_eq!(one.chain, number);
                assert_eq!(identify(number).unwrap(), Some(one.clone()));
                assert!(!seen.contains(&one.id));
                seen.push(one.id);
            }
            println!("{} disks", seen.len());
            assert!(matches!(identify(9999), Ok(None)));
            // What the list offers can be found again.
            for drive in list().unwrap() {
                println!("{drive:?}");
                assert!(seen.contains(&drive.registry_id));
            }
        }

        #[test]
        fn a_folder_is_on_the_drive_of_its_volume() {
            let folder = std::env::temp_dir();
            let open = OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(&folder)
                .unwrap();
            let volume = ajian_io::volume_of(&open).unwrap();
            assert!(volumes().contains(&volume), "{volume}");
            assert!(!mounts_of(&volume).is_empty());
            assert!(label_of(&volume).is_some());
            for drive in drives_of(&volume).unwrap() {
                assert_eq!(folder_is_on(&drive, &folder), Ok(true));
                assert_eq!(open_folder_is_on(&drive, &open), Ok(true));
            }
            // Not on a drive that is not there; or not known, on a computer
            // whose own drive is no real hardware.
            assert_ne!(folder_is_on(&9999, &folder), Ok(true));
        }

        #[test]
        fn a_network_folder_is_not_placed() {
            // This computer's own drive by way of the network.
            let share = Path::new(r"\\localhost\C$\Windows");
            if share.is_dir() {
                let refused = folder_is_on(&9999, share).unwrap_err();
                assert!(refused.starts_with(UNKNOWN_DRIVE), "{refused}");
            } else {
                println!("skipped: the share is not reachable");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drive_is_known_by_its_place_its_arrival_and_its_card() {
        let id = |instance: &str, arrived, count| {
            Identity::new(1, Medium::Present(count), instance.to_owned(), arrived).id
        };
        let one = id("USBSTOR\\A", 10, Some(1));
        assert_eq!(one, id("USBSTOR\\A", 10, Some(1)));
        // A twin in another port, the same one plugged in again, and
        // another card in the same reader.
        for other in [
            id("USBSTOR\\B", 10, Some(1)),
            id("USBSTOR\\A", 11, Some(1)),
            id("USBSTOR\\A", 10, Some(2)),
            id("USBSTOR\\A", 10, None),
        ] {
            assert_ne!(one, other);
        }
        assert!(i64::try_from(one).is_ok() && one > 0);
    }

    #[test]
    fn the_kind_comes_from_the_connection_and_the_name() {
        let kind = |name: &str, bus, removable| {
            kind_of(&Description {
                name: name.to_owned(),
                bus,
                removable,
            })
        };
        assert_eq!(kind("", Bus::Card, true), DriveKind::SdCard);
        for name in [
            "Generic- SD/MMC",
            "Mass Storage Card Reader",
            "Multi microSD",
        ] {
            assert_eq!(kind(name, Bus::External, true), DriveKind::SdCard, "{name}");
        }
        assert_eq!(kind("WD SDX 5", Bus::External, false), DriveKind::External);
        assert_eq!(kind("Ultra", Bus::External, true), DriveKind::UsbStick);
        assert_eq!(
            kind("My Passport", Bus::External, false),
            DriveKind::External
        );
    }

    #[test]
    fn lists_of_texts_end_where_they_say() {
        let list: Vec<u16> = "one\0two\0\0rest\0".encode_utf16().collect();
        assert_eq!(texts(&list), ["one", "two"]);
        assert_eq!(texts(&[0, 0]), [""; 0]);
        let open: Vec<u16> = "E:\\".encode_utf16().collect();
        assert_eq!(texts(&open), ["E:\\"]);
    }

    #[test]
    fn a_missing_card_a_missing_answer_and_a_lost_drive_differ() {
        let medium = |answers: &[Result<Option<u32>, Option<i32>>]| {
            let asked = std::cell::Cell::new(0usize);
            let next = || {
                let at = asked.replace(asked.get() + 1);
                answers[at.min(answers.len() - 1)]
            };
            (medium_of(&next, &|| ()), asked.get())
        };
        let present = Medium::Present(Some(3));
        assert!(matches!(medium(&[Ok(Some(3))]), (Ok(found), 1) if found == present));
        // One that is only starting, and one that stays empty.
        let starting = [Err(Some(21)), Err(Some(21)), Ok(Some(3))];
        assert!(matches!(medium(&starting), (Ok(found), 3) if found == present));
        assert!(matches!(medium(&[Err(Some(21))]), (Ok(Medium::Absent), 16)));
        assert!(matches!(
            medium(&[Err(Some(1112))]),
            (Ok(Medium::Absent), 1)
        ));
        for unknown in [Ok(None), Err(Some(1)), Err(Some(433)), Err(None)] {
            assert!(matches!(medium(&[unknown]), (Err(Unknown), 1)));
        }
        // "The media has changed" is asked again, but not for ever.
        let changed = [Err(Some(1110)), Err(Some(1110)), Ok(Some(3))];
        assert!(matches!(medium(&changed), (Ok(found), 3) if found == present));
        assert!(matches!(medium(&[Err(Some(1110))]), (Err(Unknown), 4)));
        // Bad sectors, a failed device and a busy one say nothing yet.
        for code in [21, 23, 27, 31, 121, 1117] {
            assert!(!is_disconnect(code) && !is_absent(code), "{code}");
        }
        for code in [433, 1110, 1167, 1617] {
            assert!(is_disconnect(code) && is_absent(code), "{code}");
        }
        assert!(is_absent(2) && !is_disconnect(2));
    }

    #[test]
    fn a_failed_question_about_the_card_never_counts_as_the_same_card() {
        assert_eq!(count_of(Ok(Some(4))), Count::Is(4));
        // There is no medium, or the drive was pulled out.
        for code in [55, 433, 1112, 1167, 1617] {
            assert_eq!(count_of(Err(Some(code))), Count::Gone, "{code}");
        }
        assert_eq!(count_of(Err(Some(21))), Count::NotReady);
        for other in [Ok(None), Err(Some(1)), Err(Some(1117)), Err(None)] {
            assert!(matches!(count_of(other), Count::Failed(_)));
        }
        // Only a suspicion: the drive may have started anew.
        assert_eq!(count_of(Err(Some(1110))), Count::Changed);
    }
}
