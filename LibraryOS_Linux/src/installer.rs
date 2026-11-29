use crate::uefi::{
    BlockIoMedia, BlockIoProtocol, BootServices, LoadedImage, SimpleTextInputProtocol,
    BLOCK_IO_PROTOCOL_GUID, EFI_SUCCESS, EFI_UNSUPPORTED, LOADED_IMAGE_GUID,
};
use crate::{console, keyboard, vfs};
use core::ffi::c_void;

const SECTOR_SIZE: usize = 512;
const PARTITION_LBA: u32 = 2048;
const PARTITION_SECTORS: u32 = 64 * 1024 * 1024 / SECTOR_SIZE as u32;
const DISK_SECTORS: u64 = PARTITION_LBA as u64 + PARTITION_SECTORS as u64;
const FAT_RESERVED_SECTORS: u32 = 32;
const FAT_COPIES: u32 = 2;
const FAT_SECTORS_PER_CLUSTER: u32 = 1;
const FAT_CLUSTER_BYTES: usize = SECTOR_SIZE * FAT_SECTORS_PER_CLUSTER as usize;
const FAT_FSINFO_SECTOR: u32 = 1;
const FAT_BACKUP_SECTOR: u32 = 6;
const FAT_BACKUP_FSINFO_SECTOR: u32 = 7;
const FAT_ROOT_CLUSTER: u32 = 2;
const FAT_EFI_CLUSTER: u32 = 3;
const FAT_BOOT_CLUSTER: u32 = 4;
const FAT_LIBOS_CLUSTER: u32 = 5;
const FAT_LIBOS_DIRECTORY_CLUSTERS: u32 = 5;
const FAT_DIRECTORY_CLUSTERS: u32 = 3 + FAT_LIBOS_DIRECTORY_CLUSTERS;
const FAT_FIRST_FILE_CLUSTER: u32 = FAT_ROOT_CLUSTER + FAT_DIRECTORY_CLUSTERS;
const MAX_DISKS: usize = 32;
const MAX_VOLUMES: usize = MAX_DISKS * 4;
const MAX_FILES: usize = 64;
const INPUT_LENGTH: usize = 64;
const IO_BUFFER_SIZE: usize = 64 * 1024;

#[repr(align(4096))]
struct AlignedBuffer([u8; IO_BUFFER_SIZE]);

static mut IO_BUFFER: AlignedBuffer = AlignedBuffer([0; IO_BUFFER_SIZE]);
static mut COMPARE_BUFFER: AlignedBuffer = AlignedBuffer([0; IO_BUFFER_SIZE]);
static mut INPUT_BUFFER: [u8; INPUT_LENGTH] = [0; INPUT_LENGTH];

#[derive(Clone, Copy)]
struct LiveContext {
    boot_services: *mut BootServices,
    source_handle: *mut c_void,
}

static mut CONTEXT: Option<LiveContext> = None;

pub unsafe fn init(image_handle: *mut c_void, boot_services: *mut BootServices) {
    let mut loaded_image: *mut c_void = core::ptr::null_mut();
    let status =
        ((*boot_services).handle_protocol())(image_handle, &LOADED_IMAGE_GUID, &mut loaded_image);
    if status != EFI_SUCCESS || loaded_image.is_null() {
        CONTEXT = None;
        return;
    }
    CONTEXT = Some(LiveContext {
        boot_services,
        source_handle: (*(loaded_image as *const LoadedImage)).device_handle,
    });
}

pub fn deinit() {
    unsafe {
        CONTEXT = None;
    }
}

#[derive(Clone, Copy)]
struct Disk {
    number: usize,
    protocol: *mut BlockIoProtocol,
    media: BlockIoMedia,
}

const EMPTY_DISK: Disk = Disk {
    number: 0,
    protocol: core::ptr::null_mut(),
    media: BlockIoMedia {
        media_id: 0,
        removable_media: false,
        media_present: false,
        logical_partition: false,
        read_only: false,
        write_caching: false,
        block_size: 0,
        io_align: 0,
        last_block: 0,
        lowest_aligned_lba: 0,
        logical_blocks_per_physical_block: 0,
        optimal_transfer_length_granularity: 0,
    },
};

#[derive(Clone, Copy)]
struct Target {
    disk: Disk,
    start_lba: u64,
    sectors: u64,
    whole_disk: bool,
}

#[derive(Clone, Copy)]
struct Volume {
    number: usize,
    disk: Disk,
    partition: usize,
    start_lba: u64,
    sectors: u64,
}

const EMPTY_VOLUME: Volume = Volume {
    number: 0,
    disk: EMPTY_DISK,
    partition: 0,
    start_lba: 0,
    sectors: 0,
};

#[derive(Clone, Copy)]
struct VolumeEntry {
    volume: Volume,
    rejection: Option<&'static str>,
}

const EMPTY_VOLUME_ENTRY: VolumeEntry = VolumeEntry {
    volume: EMPTY_VOLUME,
    rejection: Some("unavailable"),
};

#[derive(Clone, Copy)]
struct FatLayout {
    fat_sectors: u32,
    data_start_sector: u32,
    data_clusters: u32,
}

#[derive(Clone, Copy)]
struct DiskEntry {
    disk: Disk,
    rejection: Option<&'static str>,
    protected: bool,
}

const EMPTY_DISK_ENTRY: DiskEntry = DiskEntry {
    disk: EMPTY_DISK,
    rejection: Some("unavailable"),
    protected: false,
};

pub fn run(con_in: *mut SimpleTextInputProtocol) -> i64 {
    let Some(context) = context() else {
        console::write(b"install: available only in the live UEFI shell\r\n");
        return 1;
    };
    match install(context, con_in) {
        Ok(()) => 0,
        Err(message) => {
            console::write(b"install: ");
            console::write(message.as_bytes());
            console::write(b"\r\n");
            1
        }
    }
}

fn context() -> Option<LiveContext> {
    unsafe { (&raw const CONTEXT).read() }
}

fn install(context: LiveContext, con_in: *mut SimpleTextInputProtocol) -> Result<(), &'static str> {
    console::write(b"\r\nLibraryOS installation interface\r\n");
    console::write(b"1. volume  Install to an empty EFI volume; preserve other partitions\r\n");
    console::write(b"2. disk    Install to an empty whole disk; erase its partition table\r\n");
    console::write(b"Select volume, disk, or cancel: ");
    let Some(selection_length) = read_line(con_in) else {
        return Err("cancelled");
    };
    let selection = &input_buffer()[..selection_length];
    if selection.eq_ignore_ascii_case(b"cancel") {
        return Err("cancelled");
    }
    if selection.eq_ignore_ascii_case(b"volume")
        || selection.eq_ignore_ascii_case(b"v")
        || selection == b"1"
    {
        install_volume(context, con_in)
    } else if selection.eq_ignore_ascii_case(b"disk")
        || selection.eq_ignore_ascii_case(b"d")
        || selection == b"2"
    {
        install_disk(context, con_in)
    } else {
        Err("invalid installation mode")
    }
}

fn install_disk(
    context: LiveContext,
    con_in: *mut SimpleTextInputProtocol,
) -> Result<(), &'static str> {
    console::write(b"Whole-disk mode creates a 64 MiB FAT32 EFI System Partition.\r\n");
    let (entries, count) = enumerate_disks(context)?;
    print_disk_report(&entries[..count]);
    let target_count = entries[..count]
        .iter()
        .filter(|entry| entry.rejection.is_none())
        .count();
    if target_count == 0 {
        console::write(
            b"No empty writable whole disk was found.\r\n\
             Existing system disks and the LibraryOS boot disk are never overwritten.\r\n\
             Attach a separate blank target disk or select volume mode.\r\n",
        );
        return Err("no installation target");
    }

    console::write(b"Available target disks:\r\n");
    for entry in &entries[..count] {
        if entry.rejection.is_some() {
            continue;
        }
        console::write(b"  ");
        console::write_number(entry.disk.number as u64);
        console::write(b": ");
        console::write_number(disk_byte_count(entry.disk) / (1024 * 1024));
        console::write(b" MiB, ");
        console::write_number(entry.disk.media.block_size as u64);
        console::write(b"-byte blocks\r\n");
    }
    console::write(b"All existing data on the selected disk will be destroyed.\r\n");
    console::write(b"Select a disk number, or type cancel: ");
    let Some(selection_length) = read_line(con_in) else {
        return Err("cancelled");
    };
    let selection = &input_buffer()[..selection_length];
    if selection.eq_ignore_ascii_case(b"cancel") {
        return Err("cancelled");
    }
    let selected = parse_number(selection)
        .and_then(|number| {
            entries[..count]
                .iter()
                .find(|entry| entry.rejection.is_none() && entry.disk.number == number)
        })
        .map(|entry| entry.disk)
        .ok_or("invalid disk selection")?;

    console::write(b"Type ERASE ");
    console::write_number(selected.number as u64);
    console::write(b" exactly to confirm: ");
    let Some(confirmation_length) = read_line(con_in) else {
        return Err("cancelled");
    };
    if !confirmation_matches(
        &input_buffer()[..confirmation_length],
        b"ERASE ",
        selected.number,
    ) {
        return Err("confirmation did not match; nothing was written");
    }

    let target = Target {
        disk: selected,
        start_lba: PARTITION_LBA as u64,
        sectors: PARTITION_SECTORS as u64,
        whole_disk: true,
    };
    let (plan, layout) = Plan::from_vfs(target.sectors)?;
    console::write(b"Installing LibraryOS...\r\n");
    write_installation(target, layout, &plan)?;
    console::write(b"LibraryOS: installation complete\r\n");
    console::write(b"Remove the installation media and boot from the target disk.\r\n");
    Ok(())
}

fn install_volume(
    context: LiveContext,
    con_in: *mut SimpleTextInputProtocol,
) -> Result<(), &'static str> {
    console::write(b"Volume mode preserves the MBR and all unrelated partitions.\r\n");
    let (disks, disk_count) = enumerate_disks(context)?;
    let (entries, count) = enumerate_volumes(&disks[..disk_count]);
    print_volume_report(&entries[..count]);
    let target_count = entries[..count]
        .iter()
        .filter(|entry| entry.rejection.is_none())
        .count();
    if target_count == 0 {
        console::write(
            b"No empty writable EFI System volume was found.\r\n\
             Select an existing empty FAT32 EFI partition; volumes with data are never overwritten.\r\n",
        );
        return Err("no installation target");
    }

    console::write(b"Available target volumes:\r\n");
    for entry in &entries[..count] {
        if entry.rejection.is_some() {
            continue;
        }
        print_volume_summary(entry.volume);
        console::write(b" - eligible\r\n");
    }
    console::write(b"Only the selected volume will be erased.\r\n");
    console::write(b"Select a volume number, or type cancel: ");
    let Some(selection_length) = read_line(con_in) else {
        return Err("cancelled");
    };
    let selection = &input_buffer()[..selection_length];
    if selection.eq_ignore_ascii_case(b"cancel") {
        return Err("cancelled");
    }
    let selected = parse_number(selection)
        .and_then(|number| {
            entries[..count]
                .iter()
                .find(|entry| entry.rejection.is_none() && entry.volume.number == number)
                .map(|entry| entry.volume)
        })
        .ok_or("invalid volume selection")?;

    console::write(b"Type ERASE VOLUME ");
    console::write_number(selected.number as u64);
    console::write(b" exactly to confirm: ");
    let Some(confirmation_length) = read_line(con_in) else {
        return Err("cancelled");
    };
    if !confirmation_matches(
        &input_buffer()[..confirmation_length],
        b"ERASE VOLUME ",
        selected.number,
    ) {
        return Err("confirmation did not match; nothing was written");
    }

    let target = Target {
        disk: selected.disk,
        start_lba: selected.start_lba,
        sectors: selected.sectors,
        whole_disk: false,
    };
    let (plan, layout) = Plan::from_vfs(target.sectors)?;
    console::write(b"Installing LibraryOS...\r\n");
    write_installation(target, layout, &plan)?;
    console::write(b"LibraryOS: installation complete\r\n");
    console::write(b"Remove the installation media and boot from the target EFI volume.\r\n");
    Ok(())
}

fn enumerate_disks(context: LiveContext) -> Result<([DiskEntry; MAX_DISKS], usize), &'static str> {
    let boot_services = unsafe { &mut *context.boot_services };
    let mut handle_count = 0usize;
    let mut handles: *mut c_void = core::ptr::null_mut();
    let status = unsafe {
        (boot_services.locate_handle_buffer())(
            2,
            &BLOCK_IO_PROTOCOL_GUID,
            core::ptr::null_mut(),
            &mut handle_count,
            &mut handles,
        )
    };
    if status != EFI_SUCCESS {
        return if handle_count == 0 {
            Ok(([EMPTY_DISK_ENTRY; MAX_DISKS], 0))
        } else {
            Err("cannot enumerate UEFI disks")
        };
    }
    if handles.is_null() {
        return Ok(([EMPTY_DISK_ENTRY; MAX_DISKS], 0));
    }
    if handle_count > MAX_DISKS {
        unsafe {
            (boot_services.free_pool())(handles);
        }
        return Err("too many UEFI disk handles");
    }

    let mut entries = [EMPTY_DISK_ENTRY; MAX_DISKS];
    let mut count = 0usize;
    for index in 0..handle_count {
        let handle = unsafe { *handles.cast::<*mut c_void>().add(index) };
        if handle.is_null() {
            continue;
        }
        let mut protocol_pointer: *mut c_void = core::ptr::null_mut();
        let status = unsafe {
            (boot_services.handle_protocol())(
                handle,
                &BLOCK_IO_PROTOCOL_GUID,
                &mut protocol_pointer,
            )
        };
        if status != EFI_SUCCESS || protocol_pointer.is_null() {
            continue;
        }
        let protocol = protocol_pointer as *mut BlockIoProtocol;
        let media_pointer = unsafe { (*protocol).media };
        if media_pointer.is_null() {
            continue;
        }
        let media = unsafe { *media_pointer };
        if media.logical_partition {
            continue;
        }
        let disk = Disk {
            number: count + 1,
            protocol,
            media,
        };
        let protected = handle == context.source_handle || is_libraryos_boot_disk(disk);
        let rejection = if protected {
            Some("LibraryOS boot media; protected")
        } else {
            media_rejection(media).or_else(|| match partition_table_state(disk) {
                PartitionTableState::Empty => None,
                PartitionTableState::Existing => {
                    Some("existing partition table; not an empty disk")
                }
                PartitionTableState::Unreadable => Some("cannot read the partition table"),
            })
        };
        entries[count] = DiskEntry {
            disk,
            rejection,
            protected,
        };
        count += 1;
    }
    unsafe {
        (boot_services.free_pool())(handles);
    }
    Ok((entries, count))
}

fn print_disk_report(entries: &[DiskEntry]) {
    if entries.is_empty() {
        console::write(b"UEFI exposed no whole-disk Block I/O handles.\r\n");
        return;
    }
    console::write(b"Detected UEFI whole disks:\r\n");
    for entry in entries {
        console::write(b"  ");
        console::write_number(entry.disk.number as u64);
        console::write(b": ");
        console::write_number(disk_byte_count(entry.disk) / (1024 * 1024));
        console::write(b" MiB, ");
        console::write_number(entry.disk.media.block_size as u64);
        console::write(b"-byte blocks");
        if let Some(reason) = entry.rejection {
            console::write(b" - ");
            console::write(reason.as_bytes());
        } else {
            console::write(b" - eligible");
        }
        console::write(b"\r\n");
    }
}

fn enumerate_volumes(disks: &[DiskEntry]) -> ([VolumeEntry; MAX_VOLUMES], usize) {
    let mut entries = [EMPTY_VOLUME_ENTRY; MAX_VOLUMES];
    let mut count = 0usize;
    for disk_entry in disks {
        if media_rejection(disk_entry.disk.media).is_some() || !read_disk_sector(disk_entry.disk, 0)
        {
            continue;
        }
        let mbr = io_buffer_sector();
        if mbr[510..512] != [0x55, 0xAA] {
            continue;
        }
        let partitions = core::array::from_fn(|index| mbr_partition(&mbr, index));
        let gpt = partitions
            .iter()
            .flatten()
            .any(|(partition_type, _, _)| *partition_type == 0xEE)
            || (read_disk_sector(disk_entry.disk, 1) && io_buffer_sector()[..8] == *b"EFI PART");
        for index in 0..4 {
            let Some((partition_type, start_lba, sectors)) = partitions[index] else {
                continue;
            };
            if count == MAX_VOLUMES {
                return (entries, count);
            }
            let volume = Volume {
                number: count + 1,
                disk: disk_entry.disk,
                partition: index + 1,
                start_lba: u64::from(start_lba),
                sectors: u64::from(sectors),
            };
            let rejection = if disk_entry.protected {
                Some("LibraryOS boot media; protected")
            } else if let Some(reason) = media_rejection(disk_entry.disk.media) {
                Some(reason)
            } else if gpt {
                Some("GPT disk detected; volume installer supports MBR only")
            } else if partition_type != 0xEF {
                Some("not an EFI System partition")
            } else if !partition_bounds_valid(
                disk_byte_count(disk_entry.disk) / SECTOR_SIZE as u64,
                volume.start_lba,
                volume.sectors,
            ) {
                Some("invalid partition bounds")
            } else if mbr_partition_overlaps(&partitions, index) {
                Some("partition overlaps another MBR partition")
            } else if fat_layout(volume.sectors).is_none() {
                Some("installation volume is too large or unsupported")
            } else {
                match fat32_volume_state(volume.disk, volume.start_lba, volume.sectors) {
                    Fat32State::Empty => None,
                    Fat32State::NonEmpty => Some("volume contains data"),
                    Fat32State::Unformatted => Some("not a FAT32 volume"),
                    Fat32State::Invalid => Some("invalid FAT32 filesystem"),
                    Fat32State::Unreadable => Some("cannot read the volume"),
                }
            };
            entries[count] = VolumeEntry { volume, rejection };
            count += 1;
        }
    }
    (entries, count)
}

fn print_volume_report(entries: &[VolumeEntry]) {
    if entries.is_empty() {
        console::write(b"No MBR partitions were found on the detected disks.\r\n");
        return;
    }
    console::write(b"Detected MBR volumes:\r\n");
    for entry in entries {
        print_volume_summary(entry.volume);
        console::write(b" - ");
        if let Some(reason) = entry.rejection {
            console::write(reason.as_bytes());
        } else {
            console::write(b"eligible empty FAT32 EFI volume");
        }
        console::write(b"\r\n");
    }
}

fn print_volume_summary(volume: Volume) {
    console::write(b"  ");
    console::write_number(volume.number as u64);
    console::write(b": disk ");
    console::write_number(volume.disk.number as u64);
    console::write(b", partition ");
    console::write_number(volume.partition as u64);
    console::write(b", ");
    console::write_number(volume.sectors.saturating_mul(SECTOR_SIZE as u64) / (1024 * 1024));
    console::write(b" MiB");
}

fn mbr_partition(sector: &[u8; SECTOR_SIZE], index: usize) -> Option<(u8, u32, u32)> {
    if index >= 4 {
        return None;
    }
    let entry = &sector[446 + index * 16..462 + index * 16];
    if entry[4] == 0 {
        return None;
    }
    Some((
        entry[4],
        read_le_u32(&entry[8..12]),
        read_le_u32(&entry[12..16]),
    ))
}

fn partition_bounds_valid(disk_sectors: u64, start_lba: u64, sectors: u64) -> bool {
    start_lba != 0
        && sectors != 0
        && start_lba
            .checked_add(sectors)
            .is_some_and(|end| end <= disk_sectors)
}

fn mbr_partition_overlaps(partitions: &[Option<(u8, u32, u32)>; 4], index: usize) -> bool {
    let Some((_, start_lba, sectors)) = partitions.get(index).copied().flatten() else {
        return false;
    };
    let start_lba = u64::from(start_lba);
    let end_lba = start_lba + u64::from(sectors);
    for (other_index, partition) in partitions.iter().enumerate() {
        if other_index == index {
            continue;
        }
        let Some((_, other_start, other_sectors)) = *partition else {
            continue;
        };
        if other_start == 0 || other_sectors == 0 {
            continue;
        }
        let other_start = u64::from(other_start);
        let other_end = other_start + u64::from(other_sectors);
        if start_lba < other_end && other_start < end_lba {
            return true;
        }
    }
    false
}

fn media_rejection(media: BlockIoMedia) -> Option<&'static str> {
    if !media.media_present {
        Some("media not present")
    } else if media.read_only {
        Some("read-only")
    } else if media.block_size != SECTOR_SIZE as u32 {
        Some("unsupported block size; 512-byte sectors required")
    } else if media.io_align > 4096 {
        Some("unsupported I/O alignment")
    } else if media.last_block.saturating_add(1) < DISK_SECTORS {
        Some("smaller than 64 MiB")
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PartitionTableState {
    Empty,
    Existing,
    Unreadable,
}

fn partition_table_state(disk: Disk) -> PartitionTableState {
    if !read_disk_sector(disk, 0) {
        return PartitionTableState::Unreadable;
    }
    if partition_table_is_empty(&io_buffer_sector()) {
        PartitionTableState::Empty
    } else {
        PartitionTableState::Existing
    }
}

fn is_libraryos_boot_disk(disk: Disk) -> bool {
    if !read_disk_sector(disk, 0) {
        return false;
    }
    let mbr = io_buffer_sector();
    if mbr[510..512] != [0x55, 0xAA] {
        return false;
    }
    for index in 0..4 {
        let entry = &mbr[446 + index * 16..462 + index * 16];
        if entry[4] == 0 {
            continue;
        }
        let start = u32::from_le_bytes(entry[8..12].try_into().unwrap());
        if start != 0
            && read_disk_sector(disk, u64::from(start))
            && is_libraryos_volume(&io_buffer_sector())
        {
            return true;
        }
    }
    false
}

fn read_disk_sector(disk: Disk, lba: u64) -> bool {
    let buffer = unsafe { core::ptr::addr_of_mut!(IO_BUFFER.0).cast() };
    read_disk_blocks(disk, lba, 1, buffer)
}

fn read_disk_blocks(disk: Disk, lba: u64, sectors: usize, buffer: *mut u8) -> bool {
    let Some(buffer_size) = sectors.checked_mul(SECTOR_SIZE) else {
        return false;
    };
    if buffer.is_null() || buffer_size == 0 {
        return false;
    }
    let status = unsafe {
        ((*disk.protocol).read_blocks)(
            disk.protocol,
            disk.media.media_id,
            lba,
            buffer_size,
            buffer.cast(),
        )
    };
    status == EFI_SUCCESS
}

fn io_buffer_sector() -> [u8; SECTOR_SIZE] {
    let mut sector = [0u8; SECTOR_SIZE];
    unsafe {
        core::ptr::copy_nonoverlapping(
            core::ptr::addr_of!(IO_BUFFER.0).cast::<u8>(),
            sector.as_mut_ptr(),
            SECTOR_SIZE,
        );
    }
    sector
}

fn partition_table_is_empty(sector: &[u8]) -> bool {
    sector[446..510].iter().all(|byte| *byte == 0)
}

fn is_libraryos_volume(sector: &[u8]) -> bool {
    sector[3..11] == *b"LIBRARY " && sector[82..90] == *b"FAT32   "
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fat32State {
    Empty,
    NonEmpty,
    Unformatted,
    Invalid,
    Unreadable,
}

#[derive(Clone, Copy)]
struct Fat32Geometry {
    sectors_per_cluster: u32,
    reserved_sectors: u32,
    fat_count: u32,
    fat_sectors: u32,
    data_start_sector: u32,
    data_clusters: u32,
    root_cluster: u32,
}

fn fat_layout(total_sectors: u64) -> Option<FatLayout> {
    if total_sectors < PARTITION_SECTORS as u64 || total_sectors > u32::MAX as u64 {
        return None;
    }
    let total_sectors = total_sectors as u32;
    let mut fat_sectors = 1u32;
    for _ in 0..64 {
        let data_start_sector = FAT_RESERVED_SECTORS + FAT_COPIES.checked_mul(fat_sectors)?;
        if data_start_sector >= total_sectors {
            return None;
        }
        let data_clusters = (total_sectors - data_start_sector) / FAT_SECTORS_PER_CLUSTER;
        if data_clusters < 65_525 {
            return None;
        }
        let entries = u64::from(data_clusters) + 2;
        let needed = entries.checked_mul(4)?.div_ceil(SECTOR_SIZE as u64);
        if needed <= u64::from(fat_sectors) && data_clusters < 0x0FFF_FFF5 {
            return Some(FatLayout {
                fat_sectors,
                data_start_sector,
                data_clusters,
            });
        }
        fat_sectors = u32::try_from(needed).ok()?;
    }
    None
}

fn fat32_volume_state(disk: Disk, start_lba: u64, partition_sectors: u64) -> Fat32State {
    if !read_disk_sector(disk, start_lba) {
        return Fat32State::Unreadable;
    }
    let boot_sector = io_buffer_sector();
    if boot_sector.iter().all(|byte| *byte == 0) {
        return Fat32State::Unformatted;
    }
    let Some(geometry) = parse_fat32_geometry(&boot_sector, partition_sectors) else {
        return Fat32State::Invalid;
    };

    let mut root_allocated = false;
    let fat_bytes = geometry.fat_sectors as usize * SECTOR_SIZE;
    let mut written = 0usize;
    while written < fat_bytes {
        let count = (fat_bytes - written).min(IO_BUFFER_SIZE);
        let sectors = count / SECTOR_SIZE;
        let sector_index = (written / SECTOR_SIZE) as u32;
        let fat_lba = start_lba + geometry.reserved_sectors as u64 + u64::from(sector_index);
        let first = unsafe { &mut *(&raw mut IO_BUFFER.0) };
        if !read_disk_blocks(disk, fat_lba, sectors, first.as_mut_ptr()) {
            return Fat32State::Unreadable;
        }
        if geometry.fat_count == 2 {
            let second_lba = fat_lba + geometry.fat_sectors as u64;
            let second = unsafe { &mut *(&raw mut COMPARE_BUFFER.0) };
            if !read_disk_blocks(disk, second_lba, sectors, second.as_mut_ptr())
                || first[..count] != second[..count]
            {
                return Fat32State::Invalid;
            }
        }

        let first_cluster = sector_index * (SECTOR_SIZE as u32 / 4);
        for slot in 0..count / 4 {
            let cluster = first_cluster + slot as u32;
            if cluster < 2 {
                continue;
            }
            if cluster >= geometry.data_clusters + 2 {
                break;
            }
            let entry = read_le_u32(&first[slot * 4..slot * 4 + 4]) & 0x0FFF_FFFF;
            if entry == 0 {
                continue;
            }
            if cluster == geometry.root_cluster && entry == 0x0FFF_FFFF {
                root_allocated = true;
                continue;
            }
            return Fat32State::NonEmpty;
        }
        written += count;
    }
    if !root_allocated {
        return Fat32State::Invalid;
    }

    for index in 0..geometry.sectors_per_cluster {
        let root_lba = start_lba
            + geometry.data_start_sector as u64
            + (geometry.root_cluster - 2) as u64 * geometry.sectors_per_cluster as u64
            + index as u64;
        if !read_disk_sector(disk, root_lba) {
            return Fat32State::Unreadable;
        }
        if !fat32_directory_sector_is_empty(&io_buffer_sector()) {
            return Fat32State::NonEmpty;
        }
    }
    Fat32State::Empty
}

fn parse_fat32_geometry(
    sector: &[u8; SECTOR_SIZE],
    partition_sectors: u64,
) -> Option<Fat32Geometry> {
    if sector[510..512] != [0x55, 0xAA]
        || read_le_u16(&sector[11..13]) != SECTOR_SIZE as u16
        || read_le_u16(&sector[17..19]) != 0
        || read_le_u16(&sector[22..24]) != 0
    {
        return None;
    }
    let sectors_per_cluster = u32::from(sector[13]);
    let reserved_sectors = u32::from(read_le_u16(&sector[14..16]));
    let fat_count = u32::from(sector[16]);
    let extended_flags = read_le_u16(&sector[40..42]);
    let total_sectors = if read_le_u16(&sector[19..21]) == 0 {
        read_le_u32(&sector[32..36])
    } else {
        u32::from(read_le_u16(&sector[19..21]))
    };
    let fat_sectors = read_le_u32(&sector[36..40]);
    let root_cluster = read_le_u32(&sector[44..48]);
    if sectors_per_cluster == 0
        || !sectors_per_cluster.is_power_of_two()
        || reserved_sectors == 0
        || fat_count == 0
        || fat_count > 2
        || extended_flags != 0
        || total_sectors == 0
        || u64::from(total_sectors) > partition_sectors
        || fat_sectors == 0
        || root_cluster < 2
    {
        return None;
    }
    let data_start_sector = reserved_sectors + fat_count.checked_mul(fat_sectors)?;
    if data_start_sector >= total_sectors {
        return None;
    }
    let data_clusters = (total_sectors - data_start_sector) / sectors_per_cluster;
    let fat_entries = u64::from(fat_sectors) * (SECTOR_SIZE as u64 / 4);
    if !(65_525..0x0FFF_FFF5).contains(&data_clusters)
        || root_cluster >= data_clusters + 2
        || fat_entries < u64::from(data_clusters + 2)
    {
        return None;
    }
    Some(Fat32Geometry {
        sectors_per_cluster,
        reserved_sectors,
        fat_count,
        fat_sectors,
        data_start_sector,
        data_clusters,
        root_cluster,
    })
}

fn fat32_directory_sector_is_empty(sector: &[u8; SECTOR_SIZE]) -> bool {
    for entry in sector.as_chunks::<32>().0 {
        if entry[0] == 0 {
            return true;
        }
        if entry[0] == 0xE5 {
            continue;
        }
        if entry[..11] == *b".          " || entry[..11] == *b"..         " {
            continue;
        }
        if entry[11] & 0x08 != 0 {
            continue;
        }
        return false;
    }
    true
}

fn disk_byte_count(disk: Disk) -> u64 {
    disk.media
        .last_block
        .saturating_add(1)
        .saturating_mul(disk.media.block_size as u64)
}

fn input_buffer() -> &'static [u8; INPUT_LENGTH] {
    unsafe { &*(&raw const INPUT_BUFFER) }
}

fn read_line(con_in: *mut SimpleTextInputProtocol) -> Option<usize> {
    let mut keyboard = keyboard::Keyboard::new();
    if con_in.is_null() {
        keyboard.init();
    }
    let buffer = unsafe { &mut *(&raw mut INPUT_BUFFER) };
    buffer.fill(0);
    let mut length = 0usize;
    loop {
        let byte = if con_in.is_null() {
            keyboard.poll().or_else(console::serial_read_byte)
        } else {
            keyboard
                .poll_uefi(con_in)
                .or_else(console::serial_read_byte)
        };
        let Some(byte) = byte else {
            continue;
        };
        match byte {
            b'\r' | b'\n' => {
                console::write(b"\r\n");
                return Some(length);
            }
            3 => {
                console::write(b"^C\r\n");
                return None;
            }
            8 | 127 => {
                if length != 0 {
                    length -= 1;
                    console::write(b"\x08 \x08");
                }
            }
            32..=126 if length < INPUT_LENGTH => {
                buffer[length] = byte;
                length += 1;
                console::write(&[byte]);
            }
            _ => {}
        }
    }
}

fn parse_number(bytes: &[u8]) -> Option<usize> {
    if bytes.is_empty() {
        return None;
    }
    let mut value = 0usize;
    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add((byte - b'0') as usize)?;
    }
    Some(value)
}

fn append_decimal(buffer: &mut [u8], length: &mut usize, mut value: u64) {
    let mut digits = [0u8; 20];
    let mut index = digits.len();
    loop {
        index -= 1;
        digits[index] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    for &digit in &digits[index..] {
        buffer[*length] = digit;
        *length += 1;
    }
}

fn confirmation_matches(input: &[u8], prefix: &[u8], number: usize) -> bool {
    let mut expected = [0u8; INPUT_LENGTH];
    let mut length = 0usize;
    expected[..prefix.len()].copy_from_slice(prefix);
    length += prefix.len();
    append_decimal(&mut expected, &mut length, number as u64);
    input == &expected[..length]
}

#[derive(Clone, Copy)]
struct PlannedFile {
    name: [u8; 11],
    data: &'static [u8],
    first_cluster: u32,
    clusters: u32,
}

const EMPTY_FILE: PlannedFile = PlannedFile {
    name: [0; 11],
    data: &[],
    first_cluster: 0,
    clusters: 0,
};

struct Plan {
    files: [PlannedFile; MAX_FILES],
    count: usize,
    next_cluster: u32,
    data_clusters: u32,
}

impl Plan {
    fn empty(data_clusters: u32) -> Self {
        Self {
            files: [EMPTY_FILE; MAX_FILES],
            count: 0,
            next_cluster: FAT_FIRST_FILE_CLUSTER,
            data_clusters,
        }
    }

    fn from_vfs(total_sectors: u64) -> Result<(Self, FatLayout), &'static str> {
        let layout =
            fat_layout(total_sectors).ok_or("installation volume is too small or unsupported")?;
        let mut plan = Self::empty(layout.data_clusters);
        let boot = vfs::lookup(b"/EFI/BOOT/BOOTX64.EFI").ok_or("boot EFI file is missing")?;
        plan.add_file(b"BOOTX64.EFI", boot)?;
        let init = vfs::lookup(b"/LIBOS/INIT").ok_or("init ELF is missing")?;
        plan.add_file(b"INIT", init)?;

        let (entries, entry_count) =
            vfs::directory_entries(b"/LIBOS").ok_or("LIBOS directory is missing")?;
        for entry in &entries[..entry_count] {
            if entry.directory || entry.name[..entry.name_length].eq_ignore_ascii_case(b"INIT") {
                continue;
            }
            let mut path = [0u8; 256];
            path[..7].copy_from_slice(b"/LIBOS/");
            let end = 7 + entry.name_length;
            path[7..end].copy_from_slice(&entry.name[..entry.name_length]);
            let data = vfs::lookup(&path[..end]).ok_or("cannot read a LIBOS file")?;
            plan.add_file(&entry.name[..entry.name_length], data)?;
        }
        Ok((plan, layout))
    }

    fn add_file(&mut self, name: &[u8], data: &'static [u8]) -> Result<(), &'static str> {
        if self.count == MAX_FILES {
            return Err("too many installation files");
        }
        let name = fat_name(name)?;
        if self.files[..self.count]
            .iter()
            .any(|file| file.name == name)
        {
            return Err("duplicate FAT file name");
        }
        let clusters = data.len().div_ceil(FAT_CLUSTER_BYTES) as u32;
        let end = self
            .next_cluster
            .checked_add(clusters)
            .ok_or("installation file layout overflow")?;
        if end > self.data_clusters + 2 {
            return Err("installation files do not fit in the ESP");
        }
        self.files[self.count] = PlannedFile {
            name,
            data,
            first_cluster: self.next_cluster,
            clusters,
        };
        self.count += 1;
        self.next_cluster = end;
        Ok(())
    }
}

fn fat_name(name: &[u8]) -> Result<[u8; 11], &'static str> {
    let (stem, extension) = name
        .split_once(|&byte| byte == b'.')
        .unwrap_or((name, &[][..]));
    if stem.is_empty() || stem.len() > 8 || extension.len() > 3 {
        return Err("installation file is not FAT 8.3 compatible");
    }
    let mut output = [b' '; 11];
    for (index, &byte) in stem.iter().enumerate() {
        if !byte.is_ascii_alphanumeric() && !matches!(byte, b'_' | b'-' | b'$' | b'~') {
            return Err("installation file has an invalid FAT name");
        }
        output[index] = byte.to_ascii_uppercase();
    }
    for (index, &byte) in extension.iter().enumerate() {
        if !byte.is_ascii_alphanumeric() && !matches!(byte, b'_' | b'-' | b'$' | b'~') {
            return Err("installation file has an invalid FAT name");
        }
        output[8 + index] = byte.to_ascii_uppercase();
    }
    Ok(output)
}

fn write_installation(target: Target, layout: FatLayout, plan: &Plan) -> Result<(), &'static str> {
    let mut sector = [0u8; SECTOR_SIZE];
    build_bpb(&mut sector, target.start_lba, target.sectors, layout);
    write_sector(target.disk, target.start_lba, &sector)?;
    if !sector_matches(target.disk, target.start_lba, &sector) {
        return Err("target volume did not retain the EFI filesystem");
    }

    let mut fsinfo = [0u8; SECTOR_SIZE];
    build_fsinfo(plan, layout, &mut fsinfo);
    write_sector(
        target.disk,
        target.start_lba + FAT_FSINFO_SECTOR as u64,
        &fsinfo,
    )?;
    write_sector(
        target.disk,
        target.start_lba + FAT_BACKUP_SECTOR as u64,
        &sector,
    )?;
    write_sector(
        target.disk,
        target.start_lba + FAT_BACKUP_FSINFO_SECTOR as u64,
        &fsinfo,
    )?;

    write_fat(target, layout, plan)?;
    for cluster in FAT_ROOT_CLUSTER..=FAT_LIBOS_CLUSTER + FAT_LIBOS_DIRECTORY_CLUSTERS - 1 {
        for index in 0..FAT_SECTORS_PER_CLUSTER {
            build_directory_sector(plan, cluster, index, &mut sector);
            write_sector(
                target.disk,
                data_lba(target, layout, cluster) + index as u64,
                &sector,
            )?;
        }
    }
    for file in &plan.files[..plan.count] {
        write_file(target, layout, *file)?;
    }
    flush(target.disk)?;

    if target.whole_disk {
        build_mbr(&mut sector);
        write_sector(target.disk, 0, &sector)?;
        flush(target.disk)?;
        if !sector_matches(target.disk, 0, &sector) {
            return Err("target disk did not retain the partition table");
        }
    }
    Ok(())
}

fn write_fat(target: Target, layout: FatLayout, plan: &Plan) -> Result<(), &'static str> {
    let buffer = unsafe { &mut *(&raw mut IO_BUFFER.0) };
    let total_bytes = layout.fat_sectors as usize * SECTOR_SIZE;
    for copy in 0..FAT_COPIES {
        let fat_lba = target.start_lba
            + FAT_RESERVED_SECTORS as u64
            + copy as u64 * layout.fat_sectors as u64;
        let mut written = 0usize;
        while written < total_bytes {
            let count = (total_bytes - written).min(IO_BUFFER_SIZE);
            for index in 0..count / SECTOR_SIZE {
                let begin = index * SECTOR_SIZE;
                build_fat_sector(
                    plan,
                    (written / SECTOR_SIZE + index) as u32,
                    &mut buffer[begin..begin + SECTOR_SIZE],
                );
            }
            write_sectors(
                target.disk,
                fat_lba + (written / SECTOR_SIZE) as u64,
                count / SECTOR_SIZE,
                &buffer[..count],
            )?;
            written += count;
        }
    }
    Ok(())
}

fn sector_matches(disk: Disk, lba: u64, expected: &[u8; SECTOR_SIZE]) -> bool {
    let buffer = unsafe { &mut *(&raw mut IO_BUFFER.0) };
    buffer.fill(0xA5);
    let status = unsafe {
        ((*disk.protocol).read_blocks)(
            disk.protocol,
            disk.media.media_id,
            lba,
            SECTOR_SIZE,
            buffer.as_ptr() as *mut c_void,
        )
    };
    status == EFI_SUCCESS
        && unsafe {
            IO_BUFFER.0[..SECTOR_SIZE]
                .iter()
                .zip(expected)
                .all(|(actual, expected)| *actual == *expected)
        }
}

fn write_file(target: Target, layout: FatLayout, file: PlannedFile) -> Result<(), &'static str> {
    let total_bytes = file.clusters as usize * FAT_CLUSTER_BYTES;
    let mut written = 0usize;
    while written < total_bytes {
        let count = (total_bytes - written).min(IO_BUFFER_SIZE);
        let buffer = unsafe { &mut *(&raw mut IO_BUFFER.0) };
        buffer[..count].fill(0);
        let source_end = (written + count).min(file.data.len());
        if written < source_end {
            buffer[..source_end - written].copy_from_slice(&file.data[written..source_end]);
        }
        let sectors = count / SECTOR_SIZE;
        let lba = data_lba(target, layout, file.first_cluster)
            + (written / FAT_CLUSTER_BYTES) as u64 * FAT_SECTORS_PER_CLUSTER as u64;
        write_sectors(target.disk, lba, sectors, &buffer[..count])?;
        written += count;
    }
    Ok(())
}

fn write_sector(disk: Disk, lba: u64, sector: &[u8; SECTOR_SIZE]) -> Result<(), &'static str> {
    let buffer = unsafe { &mut *(&raw mut IO_BUFFER.0) };
    buffer[..SECTOR_SIZE].copy_from_slice(sector);
    write_sectors(disk, lba, 1, &buffer[..SECTOR_SIZE])
}

fn write_sectors(disk: Disk, lba: u64, sectors: usize, buffer: &[u8]) -> Result<(), &'static str> {
    if buffer.len() != sectors * SECTOR_SIZE {
        return Err("internal installation buffer size mismatch");
    }
    if disk.media.io_align > 1
        && !(buffer.as_ptr() as usize).is_multiple_of(disk.media.io_align as usize)
    {
        return Err("installation buffer is not aligned for the target disk");
    }
    let status = unsafe {
        ((*disk.protocol).write_blocks)(
            disk.protocol,
            disk.media.media_id,
            lba,
            buffer.len(),
            buffer.as_ptr() as *mut c_void,
        )
    };
    if status == EFI_SUCCESS {
        Ok(())
    } else {
        Err("target disk write failed")
    }
}

fn flush(disk: Disk) -> Result<(), &'static str> {
    let status = unsafe { ((*disk.protocol).flush_blocks)(disk.protocol) };
    if status == EFI_SUCCESS || status == EFI_UNSUPPORTED {
        Ok(())
    } else {
        Err("target disk flush failed")
    }
}

fn data_lba(target: Target, layout: FatLayout, cluster: u32) -> u64 {
    target.start_lba
        + layout.data_start_sector as u64
        + (cluster - 2) as u64 * FAT_SECTORS_PER_CLUSTER as u64
}

fn build_mbr(sector: &mut [u8; SECTOR_SIZE]) {
    sector.fill(0);
    let entry = &mut sector[446..462];
    entry[0] = 0x80;
    entry[1..4].copy_from_slice(&lba_to_chs(PARTITION_LBA));
    entry[4] = 0xEF;
    entry[5..8].copy_from_slice(&lba_to_chs((DISK_SECTORS - 1) as u32));
    put_u32(&mut entry[8..12], PARTITION_LBA);
    put_u32(&mut entry[12..16], PARTITION_SECTORS);
    sector[510] = 0x55;
    sector[511] = 0xAA;
}

fn build_bpb(
    sector: &mut [u8; SECTOR_SIZE],
    start_lba: u64,
    total_sectors: u64,
    layout: FatLayout,
) {
    sector.fill(0);
    sector[0..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
    sector[3..11].copy_from_slice(b"LIBRARY ");
    put_u16(&mut sector[11..13], SECTOR_SIZE as u16);
    sector[13] = FAT_SECTORS_PER_CLUSTER as u8;
    put_u16(&mut sector[14..16], FAT_RESERVED_SECTORS as u16);
    sector[16] = FAT_COPIES as u8;
    sector[21] = 0xF8;
    put_u16(&mut sector[24..26], 63);
    put_u16(&mut sector[26..28], 255);
    put_u32(&mut sector[28..32], start_lba as u32);
    put_u32(&mut sector[32..36], total_sectors as u32);
    put_u32(&mut sector[36..40], layout.fat_sectors);
    put_u32(&mut sector[44..48], FAT_ROOT_CLUSTER);
    put_u16(&mut sector[48..50], FAT_FSINFO_SECTOR as u16);
    put_u16(&mut sector[50..52], FAT_BACKUP_SECTOR as u16);
    sector[64] = 0x80;
    sector[66] = 0x29;
    put_u32(&mut sector[67..71], 0x4C49_4252);
    sector[71..82].copy_from_slice(b"LIBRARYOS  ");
    sector[82..90].copy_from_slice(b"FAT32   ");
    sector[510] = 0x55;
    sector[511] = 0xAA;
}

fn build_fsinfo(plan: &Plan, layout: FatLayout, sector: &mut [u8; SECTOR_SIZE]) {
    sector.fill(0);
    put_u32(&mut sector[0..4], 0x4161_5252);
    put_u32(&mut sector[484..488], 0x6141_7272);
    let allocated = FAT_DIRECTORY_CLUSTERS + plan.next_cluster - FAT_FIRST_FILE_CLUSTER;
    put_u32(&mut sector[488..492], layout.data_clusters - allocated);
    put_u32(&mut sector[492..496], plan.next_cluster);
    put_u32(&mut sector[508..512], 0xAA55_0000);
}

fn build_fat_sector(plan: &Plan, sector_index: u32, sector: &mut [u8]) {
    sector.fill(0);
    let first_cluster = sector_index * (SECTOR_SIZE as u32 / 4);
    let mut set_entry = |cluster: u32, value: u32| {
        if cluster >= first_cluster && cluster < first_cluster + SECTOR_SIZE as u32 / 4 {
            let offset = (cluster - first_cluster) as usize * 4;
            put_u32(&mut sector[offset..offset + 4], value);
        }
    };
    set_entry(0, 0x0FFF_FFF8);
    set_entry(1, 0x0FFF_FFFF);
    for cluster in FAT_ROOT_CLUSTER..=FAT_BOOT_CLUSTER {
        set_entry(cluster, 0x0FFF_FFFF);
    }
    for cluster in FAT_LIBOS_CLUSTER..FAT_LIBOS_CLUSTER + FAT_LIBOS_DIRECTORY_CLUSTERS {
        let value = if cluster + 1 == FAT_LIBOS_CLUSTER + FAT_LIBOS_DIRECTORY_CLUSTERS {
            0x0FFF_FFFF
        } else {
            cluster + 1
        };
        set_entry(cluster, value);
    }
    for file in &plan.files[..plan.count] {
        for index in 0..file.clusters {
            let value = if index + 1 == file.clusters {
                0x0FFF_FFFF
            } else {
                file.first_cluster + index + 1
            };
            set_entry(file.first_cluster + index, value);
        }
    }
}

fn build_directory_sector(
    plan: &Plan,
    cluster: u32,
    sector_index: u32,
    sector: &mut [u8; SECTOR_SIZE],
) {
    sector.fill(0);
    let first_entry = if (FAT_LIBOS_CLUSTER..FAT_LIBOS_CLUSTER + FAT_LIBOS_DIRECTORY_CLUSTERS)
        .contains(&cluster)
    {
        (cluster - FAT_LIBOS_CLUSTER) as usize * 16
    } else {
        sector_index as usize * 16
    };
    for slot in 0..16 {
        let entry_index = first_entry + slot;
        let offset = slot * 32;
        match cluster {
            FAT_ROOT_CLUSTER => match entry_index {
                0 => put_fat_entry(
                    &mut sector[offset..offset + 32],
                    *b"LIBRARYOS  ",
                    0x08,
                    0,
                    0,
                ),
                1 => put_fat_entry(
                    &mut sector[offset..offset + 32],
                    *b".          ",
                    0x10,
                    FAT_ROOT_CLUSTER,
                    0,
                ),
                2 => put_fat_entry(
                    &mut sector[offset..offset + 32],
                    *b"..         ",
                    0x10,
                    0,
                    0,
                ),
                3 => put_fat_entry(
                    &mut sector[offset..offset + 32],
                    *b"EFI        ",
                    0x10,
                    FAT_EFI_CLUSTER,
                    0,
                ),
                4 => put_fat_entry(
                    &mut sector[offset..offset + 32],
                    *b"LIBOS      ",
                    0x10,
                    FAT_LIBOS_CLUSTER,
                    0,
                ),
                _ => {}
            },
            FAT_EFI_CLUSTER => match entry_index {
                0 => put_fat_entry(
                    &mut sector[offset..offset + 32],
                    *b".          ",
                    0x10,
                    FAT_EFI_CLUSTER,
                    0,
                ),
                1 => put_fat_entry(
                    &mut sector[offset..offset + 32],
                    *b"..         ",
                    0x10,
                    FAT_ROOT_CLUSTER,
                    0,
                ),
                2 => put_fat_entry(
                    &mut sector[offset..offset + 32],
                    *b"BOOT       ",
                    0x10,
                    FAT_BOOT_CLUSTER,
                    0,
                ),
                _ => {}
            },
            FAT_BOOT_CLUSTER => match entry_index {
                0 => put_fat_entry(
                    &mut sector[offset..offset + 32],
                    *b".          ",
                    0x10,
                    FAT_BOOT_CLUSTER,
                    0,
                ),
                1 => put_fat_entry(
                    &mut sector[offset..offset + 32],
                    *b"..         ",
                    0x10,
                    FAT_EFI_CLUSTER,
                    0,
                ),
                2 => put_fat_entry(
                    &mut sector[offset..offset + 32],
                    plan.files[0].name,
                    0x20,
                    plan.files[0].first_cluster,
                    plan.files[0].data.len() as u32,
                ),
                _ => {}
            },
            _ => match entry_index {
                0 if cluster == FAT_LIBOS_CLUSTER => put_fat_entry(
                    &mut sector[offset..offset + 32],
                    *b".          ",
                    0x10,
                    FAT_LIBOS_CLUSTER,
                    0,
                ),
                1 if cluster == FAT_LIBOS_CLUSTER => put_fat_entry(
                    &mut sector[offset..offset + 32],
                    *b"..         ",
                    0x10,
                    FAT_ROOT_CLUSTER,
                    0,
                ),
                _ => {
                    let file_index = entry_index - 1;
                    if file_index < plan.count {
                        let file = plan.files[file_index];
                        put_fat_entry(
                            &mut sector[offset..offset + 32],
                            file.name,
                            0x20,
                            file.first_cluster,
                            file.data.len() as u32,
                        );
                    }
                }
            },
        }
    }
}

fn put_fat_entry(entry: &mut [u8], name: [u8; 11], attributes: u8, cluster: u32, size: u32) {
    entry.fill(0);
    entry[0..11].copy_from_slice(&name);
    entry[11] = attributes;
    put_u16(&mut entry[20..22], (cluster >> 16) as u16);
    put_u16(&mut entry[26..28], cluster as u16);
    put_u32(&mut entry[28..32], size);
}

fn lba_to_chs(lba: u32) -> [u8; 3] {
    const SECTORS_PER_TRACK: u32 = 63;
    const HEADS: u32 = 255;
    let cylinder = lba / (SECTORS_PER_TRACK * HEADS);
    if cylinder > 1023 {
        return [0xFE, 0xFF, 0xFF];
    }
    let remainder = lba % (SECTORS_PER_TRACK * HEADS);
    let head = remainder / SECTORS_PER_TRACK;
    let sector = remainder % SECTORS_PER_TRACK + 1;
    [
        head as u8,
        ((cylinder >> 2) as u8 & 0xC0) | sector as u8,
        cylinder as u8,
    ]
}

fn put_u16(output: &mut [u8], value: u16) {
    output[..2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(output: &mut [u8], value: u32) {
    output[..4].copy_from_slice(&value.to_le_bytes());
}

fn read_le_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes(bytes[..2].try_into().unwrap())
}

fn read_le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::{
        build_bpb, build_directory_sector, build_fat_sector, build_fsinfo, build_mbr,
        confirmation_matches, fat32_directory_sector_is_empty, fat32_volume_state, fat_layout,
        fat_name, is_libraryos_volume, mbr_partition, mbr_partition_overlaps, media_rejection,
        parse_fat32_geometry, parse_number, partition_bounds_valid, partition_table_is_empty,
        put_fat_entry, put_u32, Disk, Fat32State, Plan, DISK_SECTORS, EMPTY_DISK,
        FAT_BACKUP_SECTOR, FAT_DIRECTORY_CLUSTERS, FAT_FSINFO_SECTOR, FAT_LIBOS_CLUSTER,
        FAT_RESERVED_SECTORS, FAT_ROOT_CLUSTER, PARTITION_LBA, PARTITION_SECTORS, SECTOR_SIZE,
    };
    use crate::uefi::{BlockIoMedia, BlockIoProtocol, EFI_ERROR, EFI_SUCCESS};
    use std::collections::HashMap;

    fn test_layout() -> super::FatLayout {
        fat_layout(PARTITION_SECTORS as u64).unwrap()
    }

    #[test]
    fn fat_names_are_uppercase_8_3() {
        assert_eq!(fat_name(b"bootx64.efi").unwrap(), *b"BOOTX64 EFI");
        assert_eq!(fat_name(b"LD.SO").unwrap(), *b"LD      SO ");
        assert!(fat_name(b"toolongname").is_err());
        assert!(fat_name(b"bad/name").is_err());
    }

    #[test]
    fn mbr_and_bpb_match_the_packager_layout() {
        let mut sector = [0u8; SECTOR_SIZE];
        build_mbr(&mut sector);
        assert_eq!(&sector[446..450], &[0x80, 0x20, 0x21, 0x00]);
        assert_eq!(&sector[450..454], &[0xEF, 0x49, 0x01, 0x08]);
        assert_eq!(&sector[454..458], &PARTITION_LBA.to_le_bytes());
        assert_eq!(&sector[458..462], &PARTITION_SECTORS.to_le_bytes());
        assert_eq!(&sector[510..512], &[0x55, 0xAA]);

        build_bpb(
            &mut sector,
            PARTITION_LBA as u64,
            PARTITION_SECTORS as u64,
            test_layout(),
        );
        assert_eq!(&sector[11..13], &(SECTOR_SIZE as u16).to_le_bytes());
        assert_eq!(sector[13], 1);
        assert_eq!(
            &sector[14..16],
            &(FAT_RESERVED_SECTORS as u16).to_le_bytes()
        );
        assert_eq!(sector[16], 2);
        assert_eq!(&sector[17..19], &[0, 0]);
        assert_eq!(&sector[22..24], &[0, 0]);
        assert_eq!(&sector[28..32], &PARTITION_LBA.to_le_bytes());
        assert_eq!(&sector[32..36], &PARTITION_SECTORS.to_le_bytes());
        assert_eq!(&sector[36..40], &test_layout().fat_sectors.to_le_bytes());
        assert_eq!(&sector[44..48], &FAT_ROOT_CLUSTER.to_le_bytes());
        assert_eq!(&sector[48..50], &(FAT_FSINFO_SECTOR as u16).to_le_bytes());
        assert_eq!(&sector[50..52], &(FAT_BACKUP_SECTOR as u16).to_le_bytes());
        assert_eq!(&sector[82..90], b"FAT32   ");
    }

    #[test]
    fn installer_recognizes_empty_tables_and_libraryos_volumes() {
        let mut sector = [0u8; SECTOR_SIZE];
        assert!(partition_table_is_empty(&sector));
        sector[450] = 0xEE;
        assert!(!partition_table_is_empty(&sector));

        build_bpb(
            &mut sector,
            PARTITION_LBA as u64,
            PARTITION_SECTORS as u64,
            test_layout(),
        );
        assert!(is_libraryos_volume(&sector));
        sector[82] = b'X';
        assert!(!is_libraryos_volume(&sector));
    }

    #[test]
    fn media_rejection_explains_unsupported_targets() {
        let mut media = EMPTY_DISK.media;
        assert_eq!(media_rejection(media), Some("media not present"));
        media.media_present = true;
        media.block_size = SECTOR_SIZE as u32;
        media.io_align = 4096;
        media.last_block = DISK_SECTORS - 1;
        assert_eq!(media_rejection(media), None);

        media.read_only = true;
        assert_eq!(media_rejection(media), Some("read-only"));
        media.read_only = false;
        media.block_size = 4096;
        assert_eq!(
            media_rejection(media),
            Some("unsupported block size; 512-byte sectors required")
        );
        media.block_size = SECTOR_SIZE as u32;
        media.io_align = 8192;
        assert_eq!(media_rejection(media), Some("unsupported I/O alignment"));
        media.io_align = 4096;
        media.last_block = DISK_SECTORS - 2;
        assert_eq!(media_rejection(media), Some("smaller than 64 MiB"));
    }

    #[test]
    fn plan_allocates_contiguous_clusters_and_rejects_overflow() {
        let mut plan = Plan::empty(test_layout().data_clusters);
        plan.add_file(b"BOOTX64.EFI", &[0; 5000]).unwrap();
        plan.add_file(b"INIT", &[0; 2048]).unwrap();
        assert_eq!(plan.files[0].first_cluster, 10);
        assert_eq!(plan.files[0].clusters, 10);
        assert_eq!(plan.files[1].first_cluster, 20);
        assert_eq!(plan.next_cluster, 24);
        let mut full = Plan::empty(test_layout().data_clusters);
        full.next_cluster = full.data_clusters + 2;
        assert!(full.add_file(b"INIT", &[0; 2048]).is_err());
    }

    #[test]
    fn fat_directory_and_file_chains_are_consistent() {
        let mut plan = Plan::empty(test_layout().data_clusters);
        plan.add_file(b"BOOTX64.EFI", &[0; 5000]).unwrap();
        plan.add_file(b"INIT", &[0; 2048]).unwrap();
        plan.add_file(b"LD.SO", &[0; 2048]).unwrap();
        let mut sector = [0u8; SECTOR_SIZE];
        build_fat_sector(&plan, 0, &mut sector);
        let entry = |cluster: usize| {
            u32::from_le_bytes(sector[cluster * 4..cluster * 4 + 4].try_into().unwrap())
        };
        assert_eq!(entry(0), 0x0FFF_FFF8);
        assert_eq!(entry(1), 0x0FFF_FFFF);
        for cluster in 2..=4 {
            assert_eq!(entry(cluster), 0x0FFF_FFFF);
        }
        assert_eq!(entry(5), 6);
        assert_eq!(entry(9), 0x0FFF_FFFF);
        assert_eq!(entry(10), 11);
        assert_eq!(entry(19), 0x0FFF_FFFF);
        assert_eq!(entry(20), 21);
        assert_eq!(entry(23), 0x0FFF_FFFF);
        assert_eq!(entry(24), 25);
        assert_eq!(entry(27), 0x0FFF_FFFF);

        build_directory_sector(&plan, FAT_ROOT_CLUSTER, 0, &mut sector);
        assert_eq!(&sector[0..11], b"LIBRARYOS  ");
        assert_eq!(&sector[96..107], b"EFI        ");
        assert_eq!(&sector[128..139], b"LIBOS      ");
        build_directory_sector(&plan, FAT_LIBOS_CLUSTER, 0, &mut sector);
        assert_eq!(&sector[64..75], b"INIT       ");
        assert_eq!(&sector[96..107], b"LD      SO ");

        build_fsinfo(&plan, test_layout(), &mut sector);
        assert_eq!(&sector[0..4], &0x4161_5252_u32.to_le_bytes());
        assert_eq!(&sector[484..488], &0x6141_7272_u32.to_le_bytes());
        assert_eq!(
            u32::from_le_bytes(sector[488..492].try_into().unwrap()),
            test_layout().data_clusters - FAT_DIRECTORY_CLUSTERS - 18
        );
        assert_eq!(
            u32::from_le_bytes(sector[492..496].try_into().unwrap()),
            plan.next_cluster
        );
        assert_eq!(&sector[508..512], &0xAA55_0000_u32.to_le_bytes());
    }

    #[test]
    fn libos_directory_continues_across_clusters() {
        let mut plan = Plan::empty(test_layout().data_clusters);
        plan.add_file(b"BOOTX64.EFI", &[0; 5000]).unwrap();
        plan.add_file(b"INIT", &[0; 2048]).unwrap();
        for index in 0..15 {
            let name = [b'A' + index as u8, b'.', b'S', b'O'];
            plan.add_file(&name, &[0; 16]).unwrap();
        }

        let mut sector = [0u8; SECTOR_SIZE];
        build_directory_sector(&plan, FAT_LIBOS_CLUSTER, 0, &mut sector);
        assert_eq!(&sector[15 * 32..15 * 32 + 11], &plan.files[14].name);

        build_directory_sector(&plan, FAT_LIBOS_CLUSTER + 1, 1, &mut sector);
        assert_eq!(&sector[0..11], &plan.files[15].name);
        assert_eq!(&sector[32..43], &plan.files[16].name);
        assert_eq!(&sector[64..96], &[0; 32]);
    }

    #[test]
    fn directory_cluster_fields_are_32_bit() {
        let mut entry = [0u8; 32];
        put_fat_entry(&mut entry, *b"INIT       ", 0x20, 0x1234_5678, 42);
        assert_eq!(&entry[20..22], &0x1234_u16.to_le_bytes());
        assert_eq!(&entry[26..28], &0x5678_u16.to_le_bytes());
        assert_eq!(&entry[28..32], &42_u32.to_le_bytes());
    }

    #[test]
    fn numeric_selection_rejects_invalid_input() {
        assert_eq!(parse_number(b"12"), Some(12));
        assert_eq!(parse_number(b""), None);
        assert_eq!(parse_number(b"1x"), None);
        assert_eq!(
            DISK_SECTORS,
            PARTITION_LBA as u64 + PARTITION_SECTORS as u64
        );
        assert!(test_layout().data_start_sector < PARTITION_SECTORS);
    }

    #[test]
    fn mbr_partitions_require_valid_nonoverlapping_bounds() {
        let mut sector = [0u8; SECTOR_SIZE];
        assert_eq!(mbr_partition(&sector, 0), None);
        sector[450] = 0xEF;
        put_u32(&mut sector[454..458], 2048);
        put_u32(&mut sector[458..462], 4096);
        assert_eq!(mbr_partition(&sector, 0), Some((0xEF, 2048, 4096)));
        assert_eq!(mbr_partition(&sector, 1), None);
        assert_eq!(mbr_partition(&sector, 4), None);

        let partitions = [
            Some((0xEF, 2048, 4096)),
            Some((0x07, 6144, 4096)),
            None,
            None,
        ];
        assert!(!mbr_partition_overlaps(&partitions, 0));
        assert!(!mbr_partition_overlaps(&partitions, 1));
        let overlapping = [
            Some((0xEF, 2048, 4096)),
            Some((0x07, 6143, 4096)),
            None,
            None,
        ];
        assert!(mbr_partition_overlaps(&overlapping, 0));
        assert!(mbr_partition_overlaps(&overlapping, 1));

        assert!(partition_bounds_valid(8192, 2048, 4096));
        assert!(!partition_bounds_valid(8192, 0, 4096));
        assert!(!partition_bounds_valid(8192, 2048, 0));
        assert!(!partition_bounds_valid(8192, 4097, 4096));
        assert!(!partition_bounds_valid(u64::MAX, u64::MAX, 1));
    }

    #[test]
    fn dynamic_fat_layout_covers_small_and_near_limit_volumes() {
        assert!(fat_layout(PARTITION_SECTORS as u64 - 1).is_none());
        assert!(fat_layout(u32::MAX as u64 + 1).is_none());

        let small = test_layout();
        assert!(small.data_start_sector < PARTITION_SECTORS);
        assert!(small.fat_sectors >= 1008);
        assert!(small.data_clusters >= 65_525);
        let large = fat_layout(PARTITION_SECTORS as u64 * 2).unwrap();
        assert!(large.fat_sectors > small.fat_sectors);
        assert!(large.data_clusters > small.data_clusters);
        assert!(large.data_start_sector < PARTITION_SECTORS * 2);

        let near_limit = fat_layout(272_629_700).unwrap();
        assert!(near_limit.data_clusters < 0x0FFF_FFF5);
        assert!(near_limit.data_clusters >= 65_525);
        let entries = u64::from(near_limit.data_clusters) + 2;
        assert!(entries * 4 <= u64::from(near_limit.fat_sectors) * SECTOR_SIZE as u64);
    }

    #[test]
    fn fat32_geometry_rejects_inconsistent_or_unsupported_bpbs() {
        let layout = test_layout();
        let mut sector = [0u8; SECTOR_SIZE];
        build_bpb(
            &mut sector,
            PARTITION_LBA as u64,
            PARTITION_SECTORS as u64,
            layout,
        );
        let geometry = parse_fat32_geometry(&sector, PARTITION_SECTORS as u64).unwrap();
        assert_eq!(geometry.fat_count, 2);
        assert_eq!(geometry.fat_sectors, layout.fat_sectors);
        assert_eq!(geometry.data_start_sector, layout.data_start_sector);
        assert_eq!(geometry.data_clusters, layout.data_clusters);

        let mut invalid = sector;
        invalid[510] = 0;
        assert!(parse_fat32_geometry(&invalid, PARTITION_SECTORS as u64).is_none());
        invalid = sector;
        invalid[16] = 3;
        assert!(parse_fat32_geometry(&invalid, PARTITION_SECTORS as u64).is_none());
        invalid = sector;
        invalid[40] = 1;
        assert!(parse_fat32_geometry(&invalid, PARTITION_SECTORS as u64).is_none());
        invalid = sector;
        put_u32(&mut invalid[36..40], layout.fat_sectors / 2);
        assert!(parse_fat32_geometry(&invalid, PARTITION_SECTORS as u64).is_none());
        invalid = sector;
        put_u32(&mut invalid[44..48], layout.data_clusters + 2);
        assert!(parse_fat32_geometry(&invalid, PARTITION_SECTORS as u64).is_none());
        invalid = sector;
        put_u32(&mut invalid[32..36], PARTITION_SECTORS.saturating_add(1));
        assert!(parse_fat32_geometry(&invalid, PARTITION_SECTORS as u64).is_none());
    }

    #[test]
    fn empty_fat32_detection_rejects_files_allocations_and_divergent_copies() {
        use std::ffi::c_void;

        struct MockDisk {
            sectors: HashMap<u64, [u8; SECTOR_SIZE]>,
            fail_lba: Option<u64>,
        }

        static mut MOCK_DISK: Option<MockDisk> = None;
        let mock_mut = || -> &'static mut MockDisk {
            unsafe {
                (&raw mut MOCK_DISK)
                    .as_mut()
                    .and_then(|slot| slot.as_mut())
                    .unwrap()
            }
        };

        unsafe extern "win64" fn read_blocks(
            _protocol: *mut BlockIoProtocol,
            _media_id: u32,
            lba: u64,
            buffer_size: usize,
            buffer: *mut c_void,
        ) -> usize {
            if buffer_size % SECTOR_SIZE != 0 {
                return EFI_ERROR;
            }
            let mock = unsafe {
                (&raw mut MOCK_DISK)
                    .as_mut()
                    .and_then(|slot| slot.as_mut())
                    .unwrap()
            };
            if mock.fail_lba == Some(lba) {
                return EFI_ERROR;
            }
            let output = buffer.cast::<u8>();
            for index in 0..buffer_size / SECTOR_SIZE {
                let sector = mock
                    .sectors
                    .get(&(lba + index as u64))
                    .copied()
                    .unwrap_or([0; SECTOR_SIZE]);
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        sector.as_ptr(),
                        output.add(index * SECTOR_SIZE),
                        SECTOR_SIZE,
                    );
                }
            }
            EFI_SUCCESS
        }

        unsafe extern "win64" fn reset(_protocol: *mut BlockIoProtocol, _extended: bool) -> usize {
            EFI_SUCCESS
        }

        unsafe extern "win64" fn write_blocks(
            _protocol: *mut BlockIoProtocol,
            _media_id: u32,
            _lba: u64,
            _buffer_size: usize,
            _buffer: *mut c_void,
        ) -> usize {
            EFI_ERROR
        }

        unsafe extern "win64" fn flush_blocks(_protocol: *mut BlockIoProtocol) -> usize {
            EFI_SUCCESS
        }

        const START_LBA: u64 = 4096;
        let layout = test_layout();
        let mut boot_sector = [0u8; SECTOR_SIZE];
        build_bpb(
            &mut boot_sector,
            START_LBA,
            PARTITION_SECTORS as u64,
            layout,
        );
        let mut fat_sector = [0u8; SECTOR_SIZE];
        put_u32(&mut fat_sector[0..4], 0x0FFF_FFF8);
        put_u32(&mut fat_sector[4..8], 0x0FFF_FFFF);
        put_u32(&mut fat_sector[8..12], 0x0FFF_FFFF);
        let fat_lba = START_LBA + FAT_RESERVED_SECTORS as u64;
        let second_fat_lba = fat_lba + layout.fat_sectors as u64;
        let root_lba = START_LBA + layout.data_start_sector as u64;
        let mock = MockDisk {
            sectors: HashMap::from([
                (START_LBA, boot_sector),
                (fat_lba, fat_sector),
                (second_fat_lba, fat_sector),
                (root_lba, [0; SECTOR_SIZE]),
            ]),
            fail_lba: None,
        };
        let mut media = EMPTY_DISK.media;
        media.media_present = true;
        media.block_size = SECTOR_SIZE as u32;
        media.media_id = 1;
        let mut protocol = BlockIoProtocol {
            revision: 0,
            media: &mut media,
            reset,
            read_blocks,
            write_blocks,
            flush_blocks,
        };
        let disk = Disk {
            number: 1,
            protocol: &mut protocol,
            media: BlockIoMedia {
                media_id: 1,
                ..media
            },
        };
        unsafe {
            MOCK_DISK = Some(mock);
        }
        let state = || fat32_volume_state(disk, START_LBA, PARTITION_SECTORS as u64);
        assert_eq!(state(), Fat32State::Empty);

        let set_fat_entry = |cluster: u32, value: u32, copy: u64| {
            let mock = mock_mut();
            let lba = fat_lba + copy * layout.fat_sectors as u64;
            let mut sector = mock.sectors[&lba];
            put_u32(
                &mut sector[cluster as usize * 4..cluster as usize * 4 + 4],
                value,
            );
            mock.sectors.insert(lba, sector);
        };

        let mut root = [0u8; SECTOR_SIZE];
        put_fat_entry(&mut root[..32], *b"INIT       ", 0x20, 10, 1);
        mock_mut().sectors.insert(root_lba, root);
        assert_eq!(state(), Fat32State::NonEmpty);
        mock_mut().sectors.insert(root_lba, [0; SECTOR_SIZE]);

        set_fat_entry(10, 0x0FFF_FFFF, 0);
        set_fat_entry(10, 0x0FFF_FFFF, 1);
        assert_eq!(state(), Fat32State::NonEmpty);
        set_fat_entry(10, 0, 1);
        assert_eq!(state(), Fat32State::Invalid);
        set_fat_entry(10, 0, 0);
        set_fat_entry(FAT_ROOT_CLUSTER, 0, 0);
        set_fat_entry(FAT_ROOT_CLUSTER, 0, 1);
        assert_eq!(state(), Fat32State::Invalid);
        set_fat_entry(FAT_ROOT_CLUSTER, 0x0FFF_FFFF, 0);
        set_fat_entry(FAT_ROOT_CLUSTER, 0x0FFF_FFFF, 1);

        let mut invalid_boot = boot_sector;
        invalid_boot[40] = 1;
        mock_mut().sectors.insert(START_LBA, invalid_boot);
        assert_eq!(state(), Fat32State::Invalid);
        mock_mut().sectors.insert(START_LBA, [0; SECTOR_SIZE]);
        assert_eq!(state(), Fat32State::Unformatted);
        mock_mut().fail_lba = Some(START_LBA);
        assert_eq!(state(), Fat32State::Unreadable);
    }

    #[test]
    fn fat32_directory_and_volume_confirmation_are_conservative() {
        let mut sector = [0u8; SECTOR_SIZE];
        assert!(fat32_directory_sector_is_empty(&sector));
        sector[0] = 0xE5;
        put_fat_entry(&mut sector[32..64], *b".          ", 0x10, 2, 0);
        put_fat_entry(&mut sector[64..96], *b"..         ", 0x10, 0, 0);
        put_fat_entry(&mut sector[96..128], *b"EMPTYVOL   ", 0x08, 0, 0);
        assert!(fat32_directory_sector_is_empty(&sector));
        sector[128] = 0;
        put_fat_entry(&mut sector[160..192], *b"INIT       ", 0x20, 10, 1);
        assert!(fat32_directory_sector_is_empty(&sector));
        put_fat_entry(&mut sector[..32], *b"INIT       ", 0x20, 10, 1);
        assert!(!fat32_directory_sector_is_empty(&sector));

        assert!(confirmation_matches(b"ERASE VOLUME 2", b"ERASE VOLUME ", 2));
        assert!(confirmation_matches(
            b"ERASE VOLUME 12",
            b"ERASE VOLUME ",
            12
        ));
        assert!(confirmation_matches(b"ERASE 2", b"ERASE ", 2));
        assert!(!confirmation_matches(
            b"erase volume 2",
            b"ERASE VOLUME ",
            2
        ));
        assert!(!confirmation_matches(
            b"ERASE VOLUME 2 ",
            b"ERASE VOLUME ",
            2
        ));
        assert!(!confirmation_matches(
            b"ERASE VOLUME 2\r",
            b"ERASE VOLUME ",
            2
        ));
        assert!(!confirmation_matches(
            b"ERASE VOLUME 3",
            b"ERASE VOLUME ",
            2
        ));
        assert!(!confirmation_matches(b"ERASE VOLUME ", b"ERASE VOLUME ", 2));
    }

    #[test]
    fn live_vfs_files_become_the_install_plan() {
        let (plan, _) = Plan::from_vfs(PARTITION_SECTORS as u64).unwrap();
        assert_eq!(plan.count, 3);
        assert_eq!(plan.files[0].name, *b"BOOTX64 EFI");
        assert_eq!(plan.files[1].name, *b"INIT       ");
        assert_eq!(plan.files[2].name, *b"LD      SO ");
        assert_eq!(plan.files[2].data, b"LD");
    }
}
