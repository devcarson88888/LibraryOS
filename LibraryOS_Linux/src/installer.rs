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
const FAT_FAT_SECTORS: u32 = 1009;
const FAT_FSINFO_SECTOR: u32 = 1;
const FAT_BACKUP_SECTOR: u32 = 6;
const FAT_BACKUP_FSINFO_SECTOR: u32 = 7;
const FAT_ROOT_CLUSTER: u32 = 2;
const FAT_EFI_CLUSTER: u32 = 3;
const FAT_BOOT_CLUSTER: u32 = 4;
const FAT_LIBOS_CLUSTER: u32 = 5;
const FAT_LIBOS_DIRECTORY_CLUSTERS: u32 = 5;
const FAT_DIRECTORY_CLUSTERS: u32 = 3 + FAT_LIBOS_DIRECTORY_CLUSTERS;
const FAT_DATA_START_SECTOR: u32 = FAT_RESERVED_SECTORS + FAT_COPIES * FAT_FAT_SECTORS;
const FAT_DATA_CLUSTERS: u32 =
    (PARTITION_SECTORS - FAT_DATA_START_SECTOR) / FAT_SECTORS_PER_CLUSTER;
const FAT_FIRST_FILE_CLUSTER: u32 = FAT_ROOT_CLUSTER + FAT_DIRECTORY_CLUSTERS;
const MAX_DISKS: usize = 32;
const MAX_FILES: usize = 64;
const INPUT_LENGTH: usize = 64;
const IO_BUFFER_SIZE: usize = 64 * 1024;

#[repr(align(4096))]
struct AlignedBuffer([u8; IO_BUFFER_SIZE]);

static mut IO_BUFFER: AlignedBuffer = AlignedBuffer([0; IO_BUFFER_SIZE]);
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
struct DiskEntry {
    disk: Disk,
    rejection: Option<&'static str>,
}

const EMPTY_DISK_ENTRY: DiskEntry = DiskEntry {
    disk: EMPTY_DISK,
    rejection: Some("unavailable"),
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
    console::write(b"Installs a 64 MiB FAT32 EFI System Partition on an empty disk.\r\n");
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
             Attach a separate blank target disk and run install again.\r\n",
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
    let mut expected = [0u8; INPUT_LENGTH];
    let mut expected_length = 0;
    for &byte in b"ERASE " {
        expected[expected_length] = byte;
        expected_length += 1;
    }
    append_decimal(&mut expected, &mut expected_length, selected.number as u64);
    if input_buffer()[..confirmation_length] != expected[..expected_length] {
        return Err("confirmation did not match; nothing was written");
    }

    let plan = Plan::from_vfs()?;
    console::write(b"Installing LibraryOS...\r\n");
    write_installation(selected, &plan)?;
    console::write(b"LibraryOS: installation complete\r\n");
    console::write(b"Remove the installation media and boot from the target disk.\r\n");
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
        let rejection = if handle == context.source_handle || is_libraryos_boot_disk(disk) {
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
        entries[count] = DiskEntry { disk, rejection };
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
    let status = unsafe {
        ((*disk.protocol).read_blocks)(
            disk.protocol,
            disk.media.media_id,
            lba,
            SECTOR_SIZE,
            core::ptr::addr_of_mut!(IO_BUFFER.0).cast(),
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
}

impl Plan {
    fn empty() -> Self {
        Self {
            files: [EMPTY_FILE; MAX_FILES],
            count: 0,
            next_cluster: FAT_FIRST_FILE_CLUSTER,
        }
    }

    fn from_vfs() -> Result<Self, &'static str> {
        let mut plan = Self::empty();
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
        Ok(plan)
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
        if end > FAT_DATA_CLUSTERS + 2 {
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

fn write_installation(disk: Disk, plan: &Plan) -> Result<(), &'static str> {
    let mut sector = [0u8; SECTOR_SIZE];
    build_bpb(&mut sector);
    write_sector(disk, PARTITION_LBA as u64, &sector)?;
    if !sector_matches(disk, PARTITION_LBA as u64, &sector) {
        return Err("target disk did not retain the EFI filesystem");
    }

    let mut fsinfo = [0u8; SECTOR_SIZE];
    build_fsinfo(plan, &mut fsinfo);
    write_sector(
        disk,
        PARTITION_LBA as u64 + FAT_FSINFO_SECTOR as u64,
        &fsinfo,
    )?;
    write_sector(
        disk,
        PARTITION_LBA as u64 + FAT_BACKUP_SECTOR as u64,
        &sector,
    )?;
    write_sector(
        disk,
        PARTITION_LBA as u64 + FAT_BACKUP_FSINFO_SECTOR as u64,
        &fsinfo,
    )?;

    write_fat(disk, plan)?;
    for cluster in FAT_ROOT_CLUSTER..=FAT_LIBOS_CLUSTER + FAT_LIBOS_DIRECTORY_CLUSTERS - 1 {
        for index in 0..FAT_SECTORS_PER_CLUSTER {
            build_directory_sector(plan, cluster, index, &mut sector);
            write_sector(disk, data_lba(cluster) + index as u64, &sector)?;
        }
    }
    for file in &plan.files[..plan.count] {
        write_file(disk, *file)?;
    }
    flush(disk)?;

    build_mbr(&mut sector);
    write_sector(disk, 0, &sector)?;
    flush(disk)?;
    if !sector_matches(disk, 0, &sector) {
        return Err("target disk did not retain the partition table");
    }
    Ok(())
}

fn write_fat(disk: Disk, plan: &Plan) -> Result<(), &'static str> {
    let buffer = unsafe { &mut *(&raw mut IO_BUFFER.0) };
    let total_bytes = FAT_FAT_SECTORS as usize * SECTOR_SIZE;
    for copy in 0..FAT_COPIES {
        let fat_lba = PARTITION_LBA as u64
            + FAT_RESERVED_SECTORS as u64
            + copy as u64 * FAT_FAT_SECTORS as u64;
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
                disk,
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

fn write_file(disk: Disk, file: PlannedFile) -> Result<(), &'static str> {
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
        let lba = data_lba(file.first_cluster)
            + (written / FAT_CLUSTER_BYTES) as u64 * FAT_SECTORS_PER_CLUSTER as u64;
        write_sectors(disk, lba, sectors, &buffer[..count])?;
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

fn data_lba(cluster: u32) -> u64 {
    PARTITION_LBA as u64
        + FAT_DATA_START_SECTOR as u64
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

fn build_bpb(sector: &mut [u8; SECTOR_SIZE]) {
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
    put_u32(&mut sector[28..32], PARTITION_LBA);
    put_u32(&mut sector[32..36], PARTITION_SECTORS);
    put_u32(&mut sector[36..40], FAT_FAT_SECTORS);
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

fn build_fsinfo(plan: &Plan, sector: &mut [u8; SECTOR_SIZE]) {
    sector.fill(0);
    put_u32(&mut sector[0..4], 0x4161_5252);
    put_u32(&mut sector[484..488], 0x6141_7272);
    let allocated = FAT_DIRECTORY_CLUSTERS + plan.next_cluster - FAT_FIRST_FILE_CLUSTER;
    put_u32(&mut sector[488..492], FAT_DATA_CLUSTERS - allocated);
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

#[cfg(test)]
mod tests {
    use super::{
        build_bpb, build_directory_sector, build_fat_sector, build_fsinfo, build_mbr, fat_name,
        is_libraryos_volume, media_rejection, parse_number, partition_table_is_empty,
        put_fat_entry, Plan, DISK_SECTORS, EMPTY_DISK, FAT_BACKUP_SECTOR, FAT_DATA_CLUSTERS,
        FAT_DATA_START_SECTOR, FAT_DIRECTORY_CLUSTERS, FAT_FAT_SECTORS, FAT_FSINFO_SECTOR,
        FAT_LIBOS_CLUSTER, FAT_RESERVED_SECTORS, FAT_ROOT_CLUSTER, PARTITION_LBA,
        PARTITION_SECTORS, SECTOR_SIZE,
    };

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

        build_bpb(&mut sector);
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
        assert_eq!(&sector[36..40], &FAT_FAT_SECTORS.to_le_bytes());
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

        build_bpb(&mut sector);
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
        let mut plan = Plan::empty();
        plan.add_file(b"BOOTX64.EFI", &[0; 5000]).unwrap();
        plan.add_file(b"INIT", &[0; 2048]).unwrap();
        assert_eq!(plan.files[0].first_cluster, 10);
        assert_eq!(plan.files[0].clusters, 10);
        assert_eq!(plan.files[1].first_cluster, 20);
        assert_eq!(plan.next_cluster, 24);
        let mut full = Plan::empty();
        full.next_cluster = FAT_DATA_CLUSTERS + 2;
        assert!(full.add_file(b"INIT", &[0; 2048]).is_err());
    }

    #[test]
    fn fat_directory_and_file_chains_are_consistent() {
        let mut plan = Plan::empty();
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

        build_fsinfo(&plan, &mut sector);
        assert_eq!(&sector[0..4], &0x4161_5252_u32.to_le_bytes());
        assert_eq!(&sector[484..488], &0x6141_7272_u32.to_le_bytes());
        assert_eq!(
            u32::from_le_bytes(sector[488..492].try_into().unwrap()),
            FAT_DATA_CLUSTERS - FAT_DIRECTORY_CLUSTERS - 18
        );
        assert_eq!(
            u32::from_le_bytes(sector[492..496].try_into().unwrap()),
            plan.next_cluster
        );
        assert_eq!(&sector[508..512], &0xAA55_0000_u32.to_le_bytes());
    }

    #[test]
    fn libos_directory_continues_across_clusters() {
        let mut plan = Plan::empty();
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
        assert!(FAT_DATA_START_SECTOR < PARTITION_SECTORS);
    }

    #[test]
    fn live_vfs_files_become_the_install_plan() {
        let plan = Plan::from_vfs().unwrap();
        assert_eq!(plan.count, 3);
        assert_eq!(plan.files[0].name, *b"BOOTX64 EFI");
        assert_eq!(plan.files[1].name, *b"INIT       ");
        assert_eq!(plan.files[2].name, *b"LD      SO ");
        assert_eq!(plan.files[2].data, b"LD");
    }
}
