use crate::uefi::{
    BlockIoMedia, BlockIoProtocol, BootServices, DevicePath, LoadedImage, SimpleTextInputProtocol,
    BLOCK_IO_PROTOCOL_GUID, DEVICE_PATH_PROTOCOL_GUID, EFI_SUCCESS, EFI_UNSUPPORTED,
    LOADED_IMAGE_GUID,
};
use crate::{console, keyboard, upgrade, vfs};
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
const MAX_GPT_PARTITIONS: usize = 128;
const MAX_VOLUMES: usize = 256;
const GPT_ENTRY_SIZE: usize = 128;
const GPT_EFI_SYSTEM_TYPE: [u8; 16] = [
    0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B,
];
const MAX_FILES: usize = 64;
const MAX_DIRECTORY_CLUSTERS: usize = 256;
const INPUT_LENGTH: usize = 64;
const IO_BUFFER_SIZE: usize = 64 * 1024;

#[repr(align(4096))]
struct AlignedBuffer([u8; IO_BUFFER_SIZE]);

static mut IO_BUFFER: AlignedBuffer = AlignedBuffer([0; IO_BUFFER_SIZE]);
static mut COMPARE_BUFFER: AlignedBuffer = AlignedBuffer([0; IO_BUFFER_SIZE]);
static mut INPUT_BUFFER: [u8; INPUT_LENGTH] = [0; INPUT_LENGTH];

#[derive(Clone, Copy, PartialEq, Eq)]
enum SerialEscape {
    None,
    Escape,
    Csi,
}

struct InstallerInput {
    con_in: *mut SimpleTextInputProtocol,
    keyboard: keyboard::Keyboard,
    serial_escape: SerialEscape,
    serial_idle: usize,
}

impl InstallerInput {
    fn new(con_in: *mut SimpleTextInputProtocol) -> Self {
        let mut keyboard = keyboard::Keyboard::new();
        if con_in.is_null() {
            keyboard.init();
        }
        Self {
            con_in,
            keyboard,
            serial_escape: SerialEscape::None,
            serial_idle: 0,
        }
    }

    fn poll(&mut self) -> Option<keyboard::KeyEvent> {
        let event = if self.con_in.is_null() {
            self.keyboard.poll_event()
        } else {
            self.keyboard.poll_event_uefi(self.con_in)
        };
        if event.is_some() {
            return event;
        }
        self.poll_serial()
    }

    fn poll_serial(&mut self) -> Option<keyboard::KeyEvent> {
        loop {
            if let Some(byte) = console::serial_read_byte() {
                return self.decode_serial(byte);
            }
            if self.serial_escape == SerialEscape::None {
                return None;
            }
            self.serial_idle += 1;
            if self.serial_idle >= 512 {
                self.serial_escape = SerialEscape::None;
                self.serial_idle = 0;
                return Some(keyboard::KeyEvent::Escape);
            }
            unsafe { crate::arch::x86_64::pause() };
        }
    }

    fn decode_serial(&mut self, byte: u8) -> Option<keyboard::KeyEvent> {
        self.serial_idle = 0;
        match self.serial_escape {
            SerialEscape::None => {
                if byte == 0x1b {
                    self.serial_escape = SerialEscape::Escape;
                    None
                } else {
                    Some(keyboard::KeyEvent::Byte(byte))
                }
            }
            SerialEscape::Escape => {
                self.serial_escape = if byte == b'[' {
                    SerialEscape::Csi
                } else {
                    SerialEscape::None
                };
                (byte != b'[').then_some(keyboard::KeyEvent::Byte(byte))
            }
            SerialEscape::Csi => {
                self.serial_escape = SerialEscape::None;
                match byte {
                    b'A' => Some(keyboard::KeyEvent::Up),
                    b'B' => Some(keyboard::KeyEvent::Down),
                    b'C' => Some(keyboard::KeyEvent::Right),
                    b'D' => Some(keyboard::KeyEvent::Left),
                    b'H' => Some(keyboard::KeyEvent::Home),
                    b'F' => Some(keyboard::KeyEvent::End),
                    _ => None,
                }
            }
        }
    }

    fn read_line(
        &mut self,
        layout: console::InstallerLayout,
        row: usize,
        column: usize,
        columns: usize,
    ) -> Option<usize> {
        let buffer = unsafe { &mut *(&raw mut INPUT_BUFFER) };
        buffer.fill(0);
        let mut length = 0usize;
        console::installer_input(layout, row, column, &buffer[..length], columns);
        loop {
            let Some(event) = self.poll() else {
                continue;
            };
            match event {
                keyboard::KeyEvent::Byte(b'\r' | b'\n') => {
                    console::write(b"\r\n");
                    return Some(length);
                }
                keyboard::KeyEvent::Byte(3) | keyboard::KeyEvent::Escape => {
                    console::write(b"^C\r\n");
                    return None;
                }
                keyboard::KeyEvent::Byte(8 | 127) => {
                    if length != 0 {
                        length -= 1;
                        console::write(b"\x08 \x08");
                    }
                }
                keyboard::KeyEvent::Byte(byte @ 32..=126) if length < INPUT_LENGTH => {
                    buffer[length] = byte;
                    length += 1;
                    console::write(&[byte]);
                }
                _ => {}
            }
            console::installer_input(layout, row, column, &buffer[..length], columns);
        }
    }

    fn wait_for_enter(&mut self) {
        loop {
            match self.poll() {
                Some(keyboard::KeyEvent::Byte(b'\r' | b'\n'))
                | Some(keyboard::KeyEvent::Byte(3))
                | Some(keyboard::KeyEvent::Escape) => return,
                _ => {}
            }
        }
    }
}

#[derive(Clone, Copy)]
struct LiveContext {
    boot_services: *mut BootServices,
    source_handle: *mut c_void,
    source_protocol: *mut BlockIoProtocol,
    source_partition: Option<(u64, u64)>,
    source_unmapped: bool,
    source_sectors: Option<u64>,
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
    let source_handle = (*(loaded_image as *const LoadedImage)).device_handle;
    let source_partition = source_partition_range(boot_services, source_handle);
    let mut source_protocol: *mut c_void = core::ptr::null_mut();
    let source_status = ((*boot_services).handle_protocol())(
        source_handle,
        &BLOCK_IO_PROTOCOL_GUID,
        &mut source_protocol,
    );
    let source_unmapped = source_status == EFI_SUCCESS
        && !source_protocol.is_null()
        && unsafe { !(*(source_protocol as *mut BlockIoProtocol)).media.is_null() }
        && unsafe { (*(*(source_protocol as *mut BlockIoProtocol)).media).logical_partition }
        && source_partition.is_none();
    let source_sectors = if source_status == EFI_SUCCESS && !source_protocol.is_null() {
        let media = unsafe { (*(source_protocol as *mut BlockIoProtocol)).media };
        (!media.is_null()).then(|| unsafe { (*media).last_block.saturating_add(1) })
    } else {
        None
    };
    CONTEXT = Some(LiveContext {
        boot_services,
        source_handle,
        source_protocol: source_protocol as *mut BlockIoProtocol,
        source_partition,
        source_unmapped,
        source_sectors,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum PartitionTable {
    Mbr,
    Gpt,
}

#[derive(Clone, Copy)]
struct Volume {
    disk: Disk,
    partition: usize,
    start_lba: u64,
    sectors: u64,
    table: PartitionTable,
}

const EMPTY_VOLUME: Volume = Volume {
    disk: EMPTY_DISK,
    partition: 0,
    start_lba: 0,
    sectors: 0,
    table: PartitionTable::Mbr,
};

#[derive(Clone, Copy)]
struct VolumeEntry {
    volume: Volume,
    state: Fat32State,
    rejection: Option<&'static str>,
}

const EMPTY_VOLUME_ENTRY: VolumeEntry = VolumeEntry {
    volume: EMPTY_VOLUME,
    state: Fat32State::Invalid,
    rejection: Some("unavailable"),
};

#[derive(Clone, Copy)]
struct VolumeDiskReport {
    disk: Disk,
    table: Option<PartitionTable>,
    volumes: usize,
    eligible: usize,
    rejection: Option<&'static str>,
}

#[derive(Clone, Copy)]
struct GptHeader {
    current_lba: u64,
    disk_guid: [u8; 16],
    first_usable_lba: u64,
    last_usable_lba: u64,
    entries_lba: u64,
    entry_count: u32,
    entry_size: u32,
    entries_crc: u32,
}

#[derive(Clone, Copy)]
struct GptPartition {
    partition_type: [u8; 16],
    unique_guid: [u8; 16],
    first_lba: u64,
    last_lba: u64,
}

const EMPTY_GPT_PARTITION: GptPartition = GptPartition {
    partition_type: [0; 16],
    unique_guid: [0; 16],
    first_lba: 0,
    last_lba: 0,
};

#[derive(Clone, Copy)]
struct GptTable {
    header: GptHeader,
    backup_header: GptHeader,
    partitions: [GptPartition; MAX_GPT_PARTITIONS],
}

#[derive(Clone, Copy)]
struct GptCleanup {
    primary_header_lba: u64,
    primary_entries_lba: u64,
    backup_entries_lba: u64,
    backup_header_lba: u64,
    array_sectors: usize,
}

impl GptCleanup {
    fn from_table(table: &GptTable) -> Self {
        let entry_bytes = table.header.entry_count as usize * table.header.entry_size as usize;
        Self {
            primary_header_lba: table.header.current_lba,
            primary_entries_lba: table.header.entries_lba,
            backup_entries_lba: table.backup_header.entries_lba,
            backup_header_lba: table.backup_header.current_lba,
            array_sectors: entry_bytes.div_ceil(SECTOR_SIZE),
        }
    }

    fn overlaps(self, start_lba: u64, sectors: u64) -> bool {
        let end_lba = start_lba.saturating_add(sectors);
        [
            (self.primary_header_lba, 1),
            (self.primary_entries_lba, self.array_sectors as u64),
            (self.backup_entries_lba, self.array_sectors as u64),
            (self.backup_header_lba, 1),
        ]
        .into_iter()
        .any(|(lba, count)| lba < end_lba && start_lba < lba.saturating_add(count))
    }
}

#[derive(Clone, Copy)]
struct FatLayout {
    fat_sectors: u32,
    data_start_sector: u32,
    data_clusters: u32,
}

#[derive(Clone, Copy)]
struct DiskEntry {
    disk: Disk,
    table: PartitionTableState,
    gpt_cleanup: Option<GptCleanup>,
    rejection: Option<&'static str>,
    protected: bool,
    system_esp: bool,
}

const EMPTY_DISK_ENTRY: DiskEntry = DiskEntry {
    disk: EMPTY_DISK,
    table: PartitionTableState::Empty,
    gpt_cleanup: None,
    rejection: Some("unavailable"),
    protected: false,
    system_esp: false,
};

#[derive(Clone, Copy)]
enum InstallSource {
    Live,
    Upgrade(upgrade::Package<'static>),
}

pub fn run(con_in: *mut SimpleTextInputProtocol) -> i64 {
    let Some(context) = context() else {
        console::write(b"install: available only in the live UEFI shell\r\n");
        return 1;
    };
    let mut input = InstallerInput::new(con_in);
    let layout = console::installer_begin(b"LibraryOS installer");
    let result = install(context, &mut input, layout, InstallSource::Live);
    console::installer_end();
    match result {
        Ok(()) => 0,
        Err(message) => {
            console::write(b"install: ");
            console::write(message.as_bytes());
            console::write(b"\r\n");
            1
        }
    }
}

pub fn run_upgrade(
    con_in: *mut SimpleTextInputProtocol,
    package: upgrade::Package<'static>,
) -> i64 {
    let Some(context) = context() else {
        console::write(b"upgrade: available only in the live UEFI shell\r\n");
        return 1;
    };
    let mut input = InstallerInput::new(con_in);
    let layout = console::installer_begin(b"LibraryOS upgrade");
    let result = (|| {
        let selected_disk = select_disk(context, &mut input, layout)?;
        match install_volume(
            selected_disk,
            &mut input,
            layout,
            InstallSource::Upgrade(package),
        )? {
            InstallerStep::Complete => Ok(()),
            InstallerStep::Back => Err("cancelled"),
        }
    })();
    console::installer_end();
    match result {
        Ok(()) => 0,
        Err(message) => {
            console::write(b"upgrade: ");
            console::write(message.as_bytes());
            console::write(b"\r\n");
            1
        }
    }
}

fn context() -> Option<LiveContext> {
    unsafe { (&raw const CONTEXT).read() }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InstallerStep {
    Complete,
    Back,
}

fn install(
    context: LiveContext,
    input: &mut InstallerInput,
    layout: console::InstallerLayout,
    source: InstallSource,
) -> Result<(), &'static str> {
    console::write(b"\r\nLibraryOS installer\r\n");
    let mut selected_disk = select_disk(context, input, layout)?;
    loop {
        console::write(b"[2/3] Choose installation type\r\n");
        console::write(b"[1] EFI partition    Keep other partitions (recommended)\r\n");
        console::write(b"[2] Entire disk      Erase all partitions (advanced)\r\n");
        console::write(b"Select installation type [1]: ");
        let mode = match choose_index(
            input,
            layout,
            2,
            |index| index == 0 || (!selected_disk.protected && !selected_disk.system_esp),
            parse_installation_mode,
            |selected, line| draw_mode_page(layout, selected_disk, selected, line),
            true,
        )
        .ok_or("cancelled")?
        {
            MenuChoice::Back => {
                selected_disk = select_disk(context, input, layout)?;
                continue;
            }
            MenuChoice::Cancel => return Err("cancelled"),
            MenuChoice::Selected(index) => index,
        };

        let result = if mode == 0 {
            install_volume(selected_disk, input, layout, source)
        } else {
            install_disk(selected_disk, input, layout)
        };
        match result? {
            InstallerStep::Complete => return Ok(()),
            InstallerStep::Back => {}
        }
    }
}

fn select_disk(
    context: LiveContext,
    input: &mut InstallerInput,
    layout: console::InstallerLayout,
) -> Result<DiskEntry, &'static str> {
    let (entries, count) = enumerate_disks(context)?;
    print_disk_report(&entries[..count]);
    if !entries[..count]
        .iter()
        .any(|entry| entry.rejection.is_none())
    {
        console::write(b"No safe writable installation disk is available.\r\n");
        console::write(b"Attach a separate non-system disk and retry.\r\n");
        draw_disk_page(layout, &entries[..count], 0, &[]);
        return Err("no installation target");
    }

    console::write(b"Select disk number, or type cancel: ");
    let selected = match choose_index(
        input,
        layout,
        count,
        |index| entries[index].rejection.is_none(),
        |bytes| {
            parse_number(bytes).and_then(|number| {
                entries[..count]
                    .iter()
                    .position(|entry| entry.disk.number == number && entry.rejection.is_none())
            })
        },
        |selected, line| draw_disk_page(layout, &entries[..count], selected, line),
        false,
    )
    .ok_or("cancelled")?
    {
        MenuChoice::Selected(index) => index,
        MenuChoice::Back | MenuChoice::Cancel => return Err("cancelled"),
    };
    Ok(entries[selected])
}

fn install_disk(
    selected: DiskEntry,
    input: &mut InstallerInput,
    layout: console::InstallerLayout,
) -> Result<InstallerStep, &'static str> {
    if selected.protected || selected.system_esp {
        return Err("system EFI disk is protected; choose EFI partition mode");
    }
    if selected
        .gpt_cleanup
        .is_some_and(|cleanup| cleanup.overlaps(PARTITION_LBA as u64, DISK_SECTORS))
    {
        return Err("GPT metadata overlaps the new installation area");
    }
    let target = Target {
        disk: selected.disk,
        start_lba: PARTITION_LBA as u64,
        sectors: PARTITION_SECTORS as u64,
        whole_disk: true,
    };
    let (plan, fat_layout) = Plan::from_source(InstallSource::Live, target.sectors)?;

    console::write(b"[3/3] Review and confirm\r\n");
    console::write(b"  disk ");
    console::write_number(selected.disk.number as u64);
    console::write(b", ");
    print_capacity(selected.disk.media.last_block.saturating_add(1));
    console::write(b", ");
    console::write(match selected.table {
        PartitionTableState::Empty => b"empty",
        PartitionTableState::Mbr => b"MBR",
        PartitionTableState::Gpt => b"GPT",
        PartitionTableState::Invalid | PartitionTableState::Unreadable => b"unreadable",
    });
    console::write(b"\r\n  New layout: MBR + 64 MiB FAT32 EFI System Partition\r\n");
    console::write(b"  All existing partitions and data on this disk will be destroyed.\r\n");
    if selected.table == PartitionTableState::Gpt {
        console::write(b"  Existing GPT metadata will be removed.\r\n");
    }
    console::write(b"Type ERASE DISK ");
    console::write_number(selected.disk.number as u64);
    console::write(b" exactly to confirm: ");
    draw_disk_review(layout, selected, &[]);
    let Some(confirmation_length) = input.read_line(
        layout,
        layout.rows.saturating_sub(4),
        2,
        layout.columns.saturating_sub(4),
    ) else {
        return Err("cancelled");
    };
    if !confirmation_matches(
        &input_buffer()[..confirmation_length],
        b"ERASE DISK ",
        selected.disk.number,
    ) {
        return Err("confirmation did not match; nothing was written");
    }

    console::write(b"Installing LibraryOS...\r\n");
    draw_progress(layout, b"Preparing FAT32 filesystem");
    write_installation(target, fat_layout, &plan, selected.gpt_cleanup, |stage| {
        draw_progress(layout, stage)
    })?;
    console::write(b"LibraryOS: installation complete\r\n");
    console::write(b"Remove the installation media and boot from the target disk.\r\n");
    draw_completion(layout, selected.disk.number, None);
    input.wait_for_enter();
    Ok(InstallerStep::Complete)
}

fn install_volume(
    selected_disk: DiskEntry,
    input: &mut InstallerInput,
    layout: console::InstallerLayout,
    source: InstallSource,
) -> Result<InstallerStep, &'static str> {
    let upgrading = matches!(source, InstallSource::Upgrade(_));
    console::write(b"Partition mode keeps the partition table and other partitions unchanged.\r\n");
    let mut entries = [EMPTY_VOLUME_ENTRY; MAX_VOLUMES];
    let mut count = 0usize;
    let report = enumerate_disk_volumes(&selected_disk, &mut entries, &mut count);
    console::write(b"[3/3] Select EFI partition\r\n");
    print_selected_volume_report(report, &entries[..count]);
    if let Some(reason) = report.rejection {
        console::write(b"Disk scan: ");
        console::write(reason.as_bytes());
        console::write(b"\r\n");
    }
    let target_count = entries[..count]
        .iter()
        .filter(|entry| entry.rejection.is_none())
        .count();
    if target_count == 0 {
        console::write(b"No installable EFI partition is available on this disk.\r\n");
        console::write(b"Windows ESPs and unreadable or invalid volumes are protected.\r\n");
        console::write(b"Use entire-disk mode only for a dedicated non-system disk.\r\n");
        draw_volume_page(layout, report, &entries[..count], 0, &[]);
        return Err("no installation target");
    }

    console::write(b"Select EFI partition number, or type cancel: ");
    let selected_index = match choose_index(
        input,
        layout,
        count,
        |index| entries[index].rejection.is_none(),
        |bytes| {
            parse_number(bytes).and_then(|number| {
                entries[..count]
                    .iter()
                    .position(|entry| entry.volume.partition == number && entry.rejection.is_none())
            })
        },
        |selected, line| draw_volume_page(layout, report, &entries[..count], selected, line),
        false,
    )
    .ok_or("cancelled")?
    {
        MenuChoice::Selected(index) => index,
        MenuChoice::Back => return Ok(InstallerStep::Back),
        MenuChoice::Cancel => return Err("cancelled"),
    };
    let selected = entries[selected_index];

    let target = Target {
        disk: selected.volume.disk,
        start_lba: selected.volume.start_lba,
        sectors: selected.volume.sectors,
        whole_disk: false,
    };
    let (plan, fat_layout) = Plan::from_source(source, target.sectors)?;

    console::write(b"Review and confirm\r\n");
    print_volume_summary(selected.volume);
    console::write(b" - only this partition will be formatted\r\n");
    if selected.state != Fat32State::Empty {
        console::write(b"All files on this partition will be lost.\r\n");
    }
    console::write(b"Type ERASE DISK ");
    console::write_number(selected.volume.disk.number as u64);
    console::write(b" PARTITION ");
    console::write_number(selected.volume.partition as u64);
    console::write(b" exactly to confirm: ");
    draw_volume_review(layout, selected, &[]);
    let Some(confirmation_length) = input.read_line(
        layout,
        layout.rows.saturating_sub(4),
        2,
        layout.columns.saturating_sub(4),
    ) else {
        return Err("cancelled");
    };
    if !volume_confirmation_matches(
        &input_buffer()[..confirmation_length],
        selected.volume.disk.number,
        selected.volume.partition,
    ) {
        return Err("confirmation did not match; nothing was written");
    }

    console::write(if upgrading {
        b"Upgrading LibraryOS...\r\n"
    } else {
        b"Installing LibraryOS...\r\n"
    });
    draw_progress(layout, b"Preparing FAT32 filesystem");
    write_installation(target, fat_layout, &plan, None, |stage| {
        draw_progress(layout, stage)
    })?;
    console::write(if upgrading {
        b"LibraryOS: upgrade complete\r\n"
    } else {
        b"LibraryOS: installation complete\r\n"
    });
    console::write(b"Remove the installation media and boot from the target EFI volume.\r\n");
    draw_completion(
        layout,
        selected.volume.disk.number,
        Some(selected.volume.partition),
    );
    input.wait_for_enter();
    Ok(InstallerStep::Complete)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuChoice {
    Selected(usize),
    Back,
    Cancel,
}

fn choose_index<Available, Parse, Redraw>(
    input: &mut InstallerInput,
    layout: console::InstallerLayout,
    count: usize,
    mut available: Available,
    mut parse: Parse,
    mut redraw: Redraw,
    toggle_on_space: bool,
) -> Option<MenuChoice>
where
    Available: FnMut(usize) -> bool,
    Parse: FnMut(&[u8]) -> Option<usize>,
    Redraw: FnMut(usize, &[u8]),
{
    if count == 0 {
        return None;
    }
    let mut selected = (0..count).find(|&index| available(index)).unwrap_or(0);
    let mut line = [0u8; INPUT_LENGTH];
    let mut length = 0usize;
    redraw(selected, &line[..length]);
    console::installer_input(
        layout,
        layout.rows.saturating_sub(4),
        2,
        &line[..length],
        layout.columns.saturating_sub(4),
    );
    loop {
        let Some(event) = input.poll() else {
            continue;
        };
        match event {
            keyboard::KeyEvent::Up => selected = move_focus(selected, count, false, &mut available),
            keyboard::KeyEvent::Down => {
                selected = move_focus(selected, count, true, &mut available)
            }
            keyboard::KeyEvent::Byte(b' ') if toggle_on_space => {
                selected = move_focus(selected, count, true, &mut available);
                length = 0;
            }
            keyboard::KeyEvent::Byte(3) => return Some(MenuChoice::Cancel),
            keyboard::KeyEvent::Escape => return Some(MenuChoice::Back),
            keyboard::KeyEvent::Byte(b'\r' | b'\n') => {
                if line[..length].eq_ignore_ascii_case(b"cancel") {
                    return Some(MenuChoice::Cancel);
                }
                if length == 0 {
                    if available(selected) {
                        return Some(MenuChoice::Selected(selected));
                    }
                } else if let Some(index) = parse(&line[..length]) {
                    if index < count && available(index) {
                        return Some(MenuChoice::Selected(index));
                    }
                }
                console::write(b"Invalid selection; choose an available option.\r\n");
                length = 0;
            }
            keyboard::KeyEvent::Byte(8 | 127) => {
                length = length.saturating_sub(1);
            }
            keyboard::KeyEvent::Byte(byte @ 32..=126) if length < INPUT_LENGTH => {
                line[length] = byte;
                length += 1;
                console::write(&[byte]);
            }
            _ => {}
        }
        redraw(selected, &line[..length]);
        console::installer_input(
            layout,
            layout.rows.saturating_sub(4),
            2,
            &line[..length],
            layout.columns.saturating_sub(4),
        );
    }
}

fn move_focus<Available>(
    mut selected: usize,
    count: usize,
    forward: bool,
    available: &mut Available,
) -> usize
where
    Available: FnMut(usize) -> bool,
{
    for _ in 0..count {
        selected = if forward {
            (selected + 1) % count
        } else {
            (selected + count - 1) % count
        };
        if available(selected) {
            break;
        }
    }
    selected
}

fn parse_installation_mode(bytes: &[u8]) -> Option<usize> {
    if bytes.eq_ignore_ascii_case(b"partition") || bytes.eq_ignore_ascii_case(b"p") || bytes == b"1"
    {
        Some(0)
    } else if bytes.eq_ignore_ascii_case(b"disk")
        || bytes.eq_ignore_ascii_case(b"d")
        || bytes == b"2"
    {
        Some(1)
    } else {
        None
    }
}

fn ui_heading(layout: console::InstallerLayout, title: &[u8], subtitle: &[u8]) {
    console::installer_clear(layout);
    let mut writer = console::InstallerWriter::new(layout, 0, 2, console::InstallerStyle::Selected);
    writer.text(title);
    writer = console::InstallerWriter::new(layout, 2, 2, console::InstallerStyle::Dim);
    writer.text(subtitle);
}

fn ui_capacity(writer: &mut console::InstallerWriter, sectors: u64) {
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;
    let bytes = sectors.saturating_mul(SECTOR_SIZE as u64);
    if bytes >= GIB {
        writer.number(bytes / GIB);
        writer.text(b".");
        writer.number((bytes % GIB) * 10 / GIB);
        writer.text(b" GiB");
    } else {
        writer.number(bytes.div_ceil(MIB).max(1));
        writer.text(b" MiB");
    }
}

fn visible_window(selected: usize, count: usize, visible: usize) -> usize {
    if visible == 0 || count <= visible {
        0
    } else {
        selected.min(count - visible)
    }
}

fn draw_disk_page(
    layout: console::InstallerLayout,
    entries: &[DiskEntry],
    selected: usize,
    _line: &[u8],
) {
    ui_heading(
        layout,
        b"Select target disk",
        b"Choose a separate non-system disk. Protected disks cannot be selected.",
    );
    let mut header = console::InstallerWriter::new(layout, 4, 4, console::InstallerStyle::Dim);
    header.text(b"DISK   CAPACITY    TABLE     STATUS");
    let visible = layout.rows.saturating_sub(11).max(1);
    let start = visible_window(selected, entries.len(), visible);
    for (row, entry) in entries.iter().enumerate().skip(start).take(visible) {
        let screen_row = 6 + row;
        if row == selected {
            console::installer_highlight(layout, screen_row, layout.columns.saturating_sub(4));
        }
        let mut writer =
            console::InstallerWriter::new(layout, screen_row, 6, console::InstallerStyle::Normal);
        writer.number(entry.disk.number as u64);
        writer.text(b"     ");
        ui_capacity(&mut writer, entry.disk.media.last_block.saturating_add(1));
        writer.text(b"      ");
        writer.text(match entry.table {
            PartitionTableState::Empty => b"empty",
            PartitionTableState::Mbr => b"MBR",
            PartitionTableState::Gpt => b"GPT",
            PartitionTableState::Invalid | PartitionTableState::Unreadable => b"unknown",
        });
        writer.text(b"      ");
        if let Some(reason) = entry.rejection {
            writer.style(console::InstallerStyle::Error);
            writer.text(reason.as_bytes());
        } else if entry.system_esp {
            writer.style(console::InstallerStyle::Warning);
            writer.text(b"EFI partition mode only");
        } else {
            writer.style(console::InstallerStyle::Success);
            writer.text(b"available");
        }
    }
    console::installer_footer(
        layout,
        b"[ Esc ] Cancel",
        b"[ Up/Down ] Select  [ Enter ] Continue",
    );
}

fn draw_mode_page(
    layout: console::InstallerLayout,
    disk: DiskEntry,
    selected: usize,
    _line: &[u8],
) {
    ui_heading(
        layout,
        b"Storage configuration",
        b"Choose how LibraryOS should use the selected disk.",
    );
    let mut summary = console::InstallerWriter::new(layout, 4, 4, console::InstallerStyle::Normal);
    summary.text(b"Disk ");
    summary.number(disk.disk.number as u64);
    summary.text(b"  ");
    ui_capacity(&mut summary, disk.disk.media.last_block.saturating_add(1));
    summary.text(b"  ");
    summary.text(match disk.table {
        PartitionTableState::Empty => b"empty",
        PartitionTableState::Mbr => b"MBR",
        PartitionTableState::Gpt => b"GPT",
        PartitionTableState::Invalid | PartitionTableState::Unreadable => b"unknown",
    });

    for (index, row) in [7usize, 11].into_iter().enumerate() {
        if index == selected {
            console::installer_highlight(layout, row, layout.columns.saturating_sub(4));
        }
        let mut writer =
            console::InstallerWriter::new(layout, row, 6, console::InstallerStyle::Selected);
        writer.text(if index == selected { b"[X] " } else { b"[ ] " });
        writer.text(if index == 0 {
            b"EFI partition"
        } else {
            b"Entire disk"
        });
        let mut description =
            console::InstallerWriter::new(layout, row + 1, 10, console::InstallerStyle::Dim);
        if index == 0 {
            description.text(b"Keep the partition table and all other partitions (recommended)");
        } else if disk.protected || disk.system_esp {
            description.style(console::InstallerStyle::Warning);
            description.text(b"Unavailable: this is the current boot or system EFI disk");
        } else {
            description.text(b"Erase all partitions and data; create a new 64 MiB FAT32 ESP");
        }
    }
    console::installer_footer(
        layout,
        b"[ Esc ] Back",
        b"[ Up/Down ] Choose  [ Space ] Toggle  [ Enter ] Continue",
    );
}

fn draw_volume_page(
    layout: console::InstallerLayout,
    report: VolumeDiskReport,
    entries: &[VolumeEntry],
    selected: usize,
    _line: &[u8],
) {
    ui_heading(
        layout,
        b"Select EFI partition",
        b"Only the selected EFI partition will be formatted. Other partitions stay unchanged.",
    );
    let mut summary = console::InstallerWriter::new(layout, 4, 4, console::InstallerStyle::Normal);
    summary.text(b"Disk ");
    summary.number(report.disk.number as u64);
    summary.text(b"  ");
    if let Some(table) = report.table {
        summary.text(match table {
            PartitionTable::Gpt => b"GPT",
            PartitionTable::Mbr => b"MBR",
        });
        summary.text(b"  ");
    }
    summary.number(report.eligible as u64);
    summary.text(b" installable EFI partition(s)");
    if let Some(reason) = report.rejection {
        summary.style(console::InstallerStyle::Warning);
        summary.text(b"  ");
        summary.text(reason.as_bytes());
    }

    let mut header = console::InstallerWriter::new(layout, 6, 4, console::InstallerStyle::Dim);
    header.text(b"PARTITION   TABLE   CAPACITY    STATUS");
    let visible = layout.rows.saturating_sub(13).max(1);
    let start = visible_window(selected, entries.len(), visible);
    for (row, entry) in entries.iter().enumerate().skip(start).take(visible) {
        let screen_row = 8 + row;
        if row == selected {
            console::installer_highlight(layout, screen_row, layout.columns.saturating_sub(4));
        }
        let mut writer =
            console::InstallerWriter::new(layout, screen_row, 6, console::InstallerStyle::Normal);
        writer.number(entry.volume.partition as u64);
        writer.text(b"          ");
        writer.text(match entry.volume.table {
            PartitionTable::Gpt => b"GPT",
            PartitionTable::Mbr => b"MBR",
        });
        writer.text(b"      ");
        ui_capacity(&mut writer, entry.volume.sectors);
        writer.text(b"      ");
        if let Some(reason) = entry.rejection {
            writer.style(console::InstallerStyle::Warning);
            writer.text(reason.as_bytes());
        } else {
            writer.style(console::InstallerStyle::Success);
            writer.text(match entry.state {
                Fat32State::Empty => b"empty - selectable",
                Fat32State::Unformatted => b"unformatted - will be formatted",
                Fat32State::NonEmpty => b"contains data - will be formatted",
                Fat32State::LibraryOS => b"LibraryOS - will be reinstalled",
                Fat32State::Windows => b"protected",
                Fat32State::Invalid => b"protected",
                Fat32State::Unreadable => b"protected",
            });
        }
    }
    console::installer_footer(
        layout,
        b"[ Esc ] Back",
        b"[ Up/Down ] Select  [ Enter ] Continue",
    );
}

fn draw_disk_review(layout: console::InstallerLayout, selected: DiskEntry, _line: &[u8]) {
    ui_heading(
        layout,
        b"Review and confirm",
        b"Check the target carefully. Nothing is written until confirmation matches exactly.",
    );
    let mut writer = console::InstallerWriter::new(layout, 4, 4, console::InstallerStyle::Normal);
    writer.text(b"Target disk: ");
    writer.number(selected.disk.number as u64);
    writer.text(b"  ");
    ui_capacity(
        &mut writer,
        selected.disk.media.last_block.saturating_add(1),
    );
    writer.text(b"  ");
    writer.text(match selected.table {
        PartitionTableState::Empty => b"empty",
        PartitionTableState::Mbr => b"MBR",
        PartitionTableState::Gpt => b"GPT",
        PartitionTableState::Invalid | PartitionTableState::Unreadable => b"unknown",
    });
    let mut layout_writer =
        console::InstallerWriter::new(layout, 6, 4, console::InstallerStyle::Normal);
    layout_writer.text(b"New layout: MBR + 64 MiB FAT32 EFI System Partition");
    let mut warning = console::InstallerWriter::new(layout, 8, 4, console::InstallerStyle::Warning);
    warning.text(b"All existing partitions and data on this disk will be destroyed.");
    if selected.table == PartitionTableState::Gpt {
        console::InstallerWriter::new(layout, 9, 4, console::InstallerStyle::Warning)
            .text(b"Existing GPT metadata will be removed.");
    }
    let mut prompt = console::InstallerWriter::new(
        layout,
        layout.rows.saturating_sub(6),
        2,
        console::InstallerStyle::Selected,
    );
    prompt.text(b"Type ERASE DISK ");
    prompt.number(selected.disk.number as u64);
    prompt.text(b" exactly to confirm:");
    console::installer_footer(layout, b"[ Esc ] Cancel", b"[ Enter ] Confirm");
}

fn draw_volume_review(layout: console::InstallerLayout, selected: VolumeEntry, _line: &[u8]) {
    ui_heading(
        layout,
        b"Review and confirm",
        b"Only this EFI partition will be formatted. Nothing is written before confirmation.",
    );
    let mut writer = console::InstallerWriter::new(layout, 4, 4, console::InstallerStyle::Normal);
    writer.text(b"Target: disk ");
    writer.number(selected.volume.disk.number as u64);
    writer.text(b", partition ");
    writer.number(selected.volume.partition as u64);
    writer.text(b"  ");
    writer.text(match selected.volume.table {
        PartitionTable::Gpt => b"GPT",
        PartitionTable::Mbr => b"MBR",
    });
    writer.text(b"  ");
    ui_capacity(&mut writer, selected.volume.sectors);
    let mut status = console::InstallerWriter::new(layout, 6, 4, console::InstallerStyle::Normal);
    status.text(b"Filesystem: ");
    status.text(match selected.state {
        Fat32State::Empty => b"empty",
        Fat32State::Unformatted => b"unformatted",
        Fat32State::NonEmpty => b"contains data",
        Fat32State::LibraryOS => b"existing LibraryOS",
        Fat32State::Windows => b"protected Windows EFI",
        Fat32State::Invalid => b"invalid",
        Fat32State::Unreadable => b"unreadable",
    });
    if selected.state != Fat32State::Empty {
        let mut warning =
            console::InstallerWriter::new(layout, 8, 4, console::InstallerStyle::Warning);
        warning.text(b"All files on this partition will be lost.");
    }
    let mut prompt = console::InstallerWriter::new(
        layout,
        layout.rows.saturating_sub(6),
        2,
        console::InstallerStyle::Selected,
    );
    prompt.text(b"Type ERASE DISK ");
    prompt.number(selected.volume.disk.number as u64);
    prompt.text(b" PARTITION ");
    prompt.number(selected.volume.partition as u64);
    prompt.text(b" exactly to confirm:");
    console::installer_footer(layout, b"[ Esc ] Cancel", b"[ Enter ] Confirm");
}

fn draw_progress(layout: console::InstallerLayout, stage: &[u8]) {
    ui_heading(
        layout,
        b"Installing LibraryOS",
        b"Please keep the system powered on until installation finishes.",
    );
    let mut writer = console::InstallerWriter::new(layout, 6, 4, console::InstallerStyle::Success);
    writer.text(b"> ");
    writer.text(stage);
    console::installer_footer(
        layout,
        b"Do not remove the target disk",
        b"Installation in progress",
    );
}

fn draw_completion(layout: console::InstallerLayout, disk: usize, partition: Option<usize>) {
    ui_heading(
        layout,
        b"Installation complete",
        b"LibraryOS was installed successfully.",
    );
    let mut writer = console::InstallerWriter::new(layout, 5, 4, console::InstallerStyle::Success);
    writer.text(b"Target: disk ");
    writer.number(disk as u64);
    if let Some(partition) = partition {
        writer.text(b", partition ");
        writer.number(partition as u64);
    }
    let mut instructions =
        console::InstallerWriter::new(layout, 8, 4, console::InstallerStyle::Normal);
    instructions.text(b"Remove the installation media and boot from the target disk.");
    console::InstallerWriter::new(layout, 10, 4, console::InstallerStyle::Normal)
        .text(b"The target starts in the live UEFI shell; run-init enters kernel mode.");
    console::installer_footer(layout, b"[ Enter ] Return to shell", b"Done");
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
        let current_boot = is_current_boot_disk(context, handle, disk);
        let media_reason = media_rejection(media);
        let (table, gpt_cleanup, table_reason) = if media_reason.is_some() {
            (PartitionTableState::Unreadable, None, media_reason)
        } else {
            match classify_partition_table(disk) {
                Ok((table, cleanup)) => (table, cleanup, None),
                Err(reason) => (PartitionTableState::Invalid, None, Some(reason)),
            }
        };
        let protected_esp = table_reason.is_none() && !current_boot && disk_has_protected_esp(disk);
        let rejection = if current_boot {
            Some("current boot media; protected")
        } else if let Some(reason) = media_reason {
            Some(reason)
        } else {
            table_reason
        };
        entries[count] = DiskEntry {
            disk,
            table,
            gpt_cleanup,
            rejection,
            protected: current_boot,
            system_esp: protected_esp,
        };
        count += 1;
    }
    unsafe {
        (boot_services.free_pool())(handles);
    }
    Ok((entries, count))
}

fn print_disk_report(entries: &[DiskEntry]) {
    console::write(b"[1/3] Select target disk\r\n");
    if entries.is_empty() {
        console::write(b"  No readable disks were detected.\r\n");
        return;
    }
    for entry in entries {
        console::write(b"  ");
        console::write_number(entry.disk.number as u64);
        console::write(b": ");
        print_capacity(entry.disk.media.last_block.saturating_add(1));
        if let Some(reason) = entry.rejection {
            console::write(b" - ");
            console::write(reason.as_bytes());
        } else {
            console::write(b", ");
            console::write(match entry.table {
                PartitionTableState::Empty => b"empty",
                PartitionTableState::Mbr => b"MBR",
                PartitionTableState::Gpt => b"GPT",
                PartitionTableState::Invalid | PartitionTableState::Unreadable => b"unknown",
            });
            console::write(if entry.system_esp {
                b" - EFI partition mode only"
            } else {
                b" - available"
            });
        }
        console::write(b"\r\n");
    }
}

fn enumerate_disk_volumes(
    disk_entry: &DiskEntry,
    entries: &mut [VolumeEntry; MAX_VOLUMES],
    count: &mut usize,
) -> VolumeDiskReport {
    let mut report = VolumeDiskReport {
        disk: disk_entry.disk,
        table: None,
        volumes: 0,
        eligible: 0,
        rejection: None,
    };
    if let Some(reason) = media_rejection(disk_entry.disk.media) {
        report.rejection = Some(reason);
        return report;
    }
    if !read_disk_sector(disk_entry.disk, 0) {
        report.rejection = Some("cannot read the partition table");
        return report;
    }
    let mbr = io_buffer_sector();
    if mbr[510..512] != [0x55, 0xAA] {
        report.rejection = Some("no valid GPT or MBR partition table");
        return report;
    }
    let partitions: [Option<(u8, u32, u32)>; 4] =
        core::array::from_fn(|index| mbr_partition(&mbr, index));
    let gpt = partitions
        .iter()
        .flatten()
        .any(|(partition_type, _, _)| *partition_type == 0xEE)
        || (read_disk_sector(disk_entry.disk, 1) && io_buffer_sector()[..8] == *b"EFI PART");
    if gpt {
        report.table = Some(PartitionTable::Gpt);
        let table = match parse_gpt_disk(disk_entry.disk) {
            Ok(table) => table,
            Err(reason) => {
                report.rejection = Some(reason);
                return report;
            }
        };
        for (index, partition) in table
            .partitions
            .iter()
            .enumerate()
            .take(table.header.entry_count as usize)
        {
            if partition.partition_type == [0; 16] {
                continue;
            }
            let volume = Volume {
                disk: disk_entry.disk,
                partition: index + 1,
                start_lba: partition.first_lba,
                sectors: partition.last_lba - partition.first_lba + 1,
                table: PartitionTable::Gpt,
            };
            let state = if partition.partition_type == GPT_EFI_SYSTEM_TYPE {
                fat32_volume_state(volume.disk, volume.start_lba, volume.sectors)
            } else {
                Fat32State::Invalid
            };
            let rejection = common_volume_rejection(disk_entry, volume).or_else(|| {
                if partition.partition_type != GPT_EFI_SYSTEM_TYPE {
                    Some("not an EFI System partition")
                } else {
                    state.rejection()
                }
            });
            report.volumes += 1;
            if rejection.is_none() {
                report.eligible += 1;
            }
            if !append_volume_entry(entries, count, volume, state, rejection) {
                report.rejection = Some("too many partitions to display");
                return report;
            }
        }
        return report;
    }

    report.table = Some(PartitionTable::Mbr);
    for index in 0..4 {
        let Some((partition_type, start_lba, sectors)) = partitions[index] else {
            continue;
        };
        let volume = Volume {
            disk: disk_entry.disk,
            partition: index + 1,
            start_lba: u64::from(start_lba),
            sectors: u64::from(sectors),
            table: PartitionTable::Mbr,
        };
        let state = if partition_type == 0xEF
            && partition_bounds_valid(
                disk_byte_count(disk_entry.disk) / SECTOR_SIZE as u64,
                volume.start_lba,
                volume.sectors,
            )
            && !mbr_partition_overlaps(&partitions, index)
        {
            fat32_volume_state(volume.disk, volume.start_lba, volume.sectors)
        } else {
            Fat32State::Invalid
        };
        let rejection = common_volume_rejection(disk_entry, volume).or_else(|| {
            if partition_type != 0xEF {
                Some("not an EFI System partition")
            } else if !partition_bounds_valid(
                disk_byte_count(disk_entry.disk) / SECTOR_SIZE as u64,
                volume.start_lba,
                volume.sectors,
            ) {
                Some("invalid partition bounds")
            } else if mbr_partition_overlaps(&partitions, index) {
                Some("partition overlaps another MBR partition")
            } else {
                state.rejection()
            }
        });
        report.volumes += 1;
        if rejection.is_none() {
            report.eligible += 1;
        }
        if !append_volume_entry(entries, count, volume, state, rejection) {
            report.rejection = Some("too many partitions to display");
            return report;
        }
    }
    report
}

fn append_volume_entry(
    entries: &mut [VolumeEntry; MAX_VOLUMES],
    count: &mut usize,
    volume: Volume,
    state: Fat32State,
    rejection: Option<&'static str>,
) -> bool {
    if *count == MAX_VOLUMES {
        return false;
    }
    entries[*count] = VolumeEntry {
        volume,
        state,
        rejection,
    };
    *count += 1;
    true
}

fn common_volume_rejection(disk_entry: &DiskEntry, volume: Volume) -> Option<&'static str> {
    if disk_entry.protected {
        Some("current boot or system media; protected")
    } else {
        media_rejection(volume.disk.media)
    }
}

fn print_selected_volume_report(report: VolumeDiskReport, entries: &[VolumeEntry]) {
    console::write(b"EFI partitions on disk ");
    console::write_number(report.disk.number as u64);
    console::write(b"\r\n");
    let mut found = false;
    for entry in entries
        .iter()
        .filter(|entry| entry.volume.disk.number == report.disk.number)
    {
        found = true;
        print_volume_summary(entry.volume);
        console::write(b" - ");
        if let Some(reason) = entry.rejection {
            console::write(reason.as_bytes());
        } else {
            console::write(match entry.state {
                Fat32State::Empty => b"empty - selectable",
                Fat32State::Unformatted => b"unformatted - will be formatted",
                Fat32State::NonEmpty => b"contains data - will be formatted",
                Fat32State::LibraryOS => b"LibraryOS - will be reinstalled",
                Fat32State::Windows => b"Windows EFI partition; protected",
                Fat32State::Invalid => b"invalid filesystem; protected",
                Fat32State::Unreadable => b"unreadable; protected",
            });
        }
        console::write(b"\r\n");
    }
    if !found {
        console::write(b"  None\r\n");
    }
}

fn print_volume_summary(volume: Volume) {
    console::write(b"  partition ");
    console::write_number(volume.partition as u64);
    console::write(b", ");
    console::write(match volume.table {
        PartitionTable::Gpt => b"GPT",
        PartitionTable::Mbr => b"MBR",
    });
    console::write(b", ");
    print_capacity(volume.sectors);
    console::write(b", start LBA ");
    console::write_number(volume.start_lba);
}

fn print_capacity(sectors: u64) {
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;
    let bytes = sectors.saturating_mul(SECTOR_SIZE as u64);
    if bytes >= GIB {
        let unit = GIB;
        console::write_number(bytes / unit);
        console::write(b".");
        console::write_number((bytes % unit) * 10 / unit);
        console::write(b" GiB");
    } else {
        console::write_number(bytes.div_ceil(MIB).max(1));
        console::write(b" MiB");
    }
}

fn volume_confirmation_matches(input: &[u8], disk: usize, partition: usize) -> bool {
    let mut expected = [0u8; INPUT_LENGTH];
    let mut length = 0usize;
    expected[..11].copy_from_slice(b"ERASE DISK ");
    length += 11;
    append_decimal(&mut expected, &mut length, disk as u64);
    expected[length..length + 11].copy_from_slice(b" PARTITION ");
    length += 11;
    append_decimal(&mut expected, &mut length, partition as u64);
    input == &expected[..length]
}

fn protective_mbr_valid(sector: &[u8; SECTOR_SIZE], disk_sectors: u64) -> bool {
    if sector[510..512] != [0x55, 0xAA] || disk_sectors < 3 {
        return false;
    }
    let expected_sectors = u32::try_from((disk_sectors - 1).min(u32::MAX as u64)).unwrap();
    let mut protective_entries = 0usize;
    for index in 0..4 {
        let Some((partition_type, start_lba, sectors)) = mbr_partition(sector, index) else {
            let entry = &sector[446 + index * 16..462 + index * 16];
            if entry.iter().any(|byte| *byte != 0) {
                return false;
            }
            continue;
        };
        if partition_type != 0xEE || start_lba != 1 || sectors != expected_sectors {
            return false;
        }
        protective_entries += 1;
    }
    protective_entries == 1
}

fn parse_gpt_header(
    sector: &[u8; SECTOR_SIZE],
    disk_sectors: u64,
    expected_current_lba: u64,
) -> Result<GptHeader, &'static str> {
    if sector[..8] != *b"EFI PART" {
        return Err("missing GPT header signature");
    }
    if read_le_u32(&sector[8..12]) != 0x0001_0000 {
        return Err("unsupported GPT revision");
    }
    let header_size = read_le_u32(&sector[12..16]) as usize;
    if !(92..=SECTOR_SIZE).contains(&header_size) {
        return Err("invalid GPT header size");
    }
    let expected_crc = read_le_u32(&sector[16..20]);
    let mut checked = *sector;
    checked[16..20].fill(0);
    if crc32(&checked[..header_size]) != expected_crc {
        return Err("GPT header CRC mismatch");
    }
    if sector[20..24] != [0; 4] {
        return Err("invalid GPT reserved field");
    }
    let current_lba = read_le_u64(&sector[24..32]);
    let backup_lba = read_le_u64(&sector[32..40]);
    let expected_backup_lba = if expected_current_lba == 1 {
        disk_sectors - 1
    } else {
        1
    };
    if current_lba != expected_current_lba || backup_lba != expected_backup_lba {
        return Err("inconsistent GPT header locations");
    }
    let first_usable_lba = read_le_u64(&sector[40..48]);
    let last_usable_lba = read_le_u64(&sector[48..56]);
    if first_usable_lba > last_usable_lba || last_usable_lba >= expected_current_lba.max(backup_lba)
    {
        return Err("invalid GPT usable LBA range");
    }
    let mut disk_guid = [0; 16];
    disk_guid.copy_from_slice(&sector[56..72]);
    if disk_guid == [0; 16] {
        return Err("missing GPT disk GUID");
    }
    let entries_lba = read_le_u64(&sector[72..80]);
    let entry_count = read_le_u32(&sector[80..84]);
    let entry_size = read_le_u32(&sector[84..88]);
    let entries_crc = read_le_u32(&sector[88..92]);
    if entry_count == 0 || entry_count as usize > MAX_GPT_PARTITIONS {
        return Err("unsupported GPT partition count");
    }
    if entry_size < GPT_ENTRY_SIZE as u32 || !entry_size.is_power_of_two() {
        return Err("invalid GPT partition entry size");
    }
    let entry_bytes = (entry_count as usize)
        .checked_mul(entry_size as usize)
        .ok_or("GPT partition array size overflow")?;
    let array_sectors = entry_bytes.div_ceil(SECTOR_SIZE);
    let array_end = entries_lba.checked_add(array_sectors as u64);
    let array_bounds_valid = if expected_current_lba == 1 {
        entries_lba >= 2 && array_end.is_some_and(|end| end <= first_usable_lba)
    } else {
        entries_lba > last_usable_lba && array_end.is_some_and(|end| end <= expected_current_lba)
    };
    if array_sectors > IO_BUFFER_SIZE / SECTOR_SIZE || !array_bounds_valid {
        return Err("invalid GPT partition array bounds");
    }
    Ok(GptHeader {
        current_lba: expected_current_lba,
        disk_guid,
        first_usable_lba,
        last_usable_lba,
        entries_lba,
        entry_count,
        entry_size,
        entries_crc,
    })
}

fn parse_gpt_disk(disk: Disk) -> Result<GptTable, &'static str> {
    let disk_sectors = disk_byte_count(disk) / SECTOR_SIZE as u64;
    if !read_disk_sector(disk, 0) {
        return Err("cannot read protective MBR");
    }
    if !protective_mbr_valid(&io_buffer_sector(), disk_sectors) {
        return Err("invalid protective MBR");
    }
    if !read_disk_sector(disk, 1) {
        return Err("cannot read primary GPT header");
    }
    let primary = parse_gpt_header(&io_buffer_sector(), disk_sectors, 1)?;
    let entry_bytes = primary.entry_count as usize * primary.entry_size as usize;
    let array_sectors = entry_bytes.div_ceil(SECTOR_SIZE);
    let backup_lba = disk_sectors - 1;
    if !read_disk_sector(disk, backup_lba) {
        return Err("cannot read backup GPT header");
    }
    let backup = parse_gpt_header(&io_buffer_sector(), disk_sectors, backup_lba)?;
    if primary.disk_guid != backup.disk_guid
        || primary.first_usable_lba != backup.first_usable_lba
        || primary.last_usable_lba != backup.last_usable_lba
        || primary.entry_count != backup.entry_count
        || primary.entry_size != backup.entry_size
        || primary.entries_crc != backup.entries_crc
    {
        return Err("primary and backup GPT metadata differ");
    }

    let primary_buffer = unsafe { &mut *(&raw mut IO_BUFFER.0) };
    if !read_disk_blocks(
        disk,
        primary.entries_lba,
        array_sectors,
        primary_buffer.as_mut_ptr(),
    ) {
        return Err("cannot read primary GPT partition array");
    }
    if crc32(&primary_buffer[..entry_bytes]) != primary.entries_crc {
        return Err("primary GPT partition array CRC mismatch");
    }
    let backup_buffer = unsafe { &mut *(&raw mut COMPARE_BUFFER.0) };
    if !read_disk_blocks(
        disk,
        backup.entries_lba,
        array_sectors,
        backup_buffer.as_mut_ptr(),
    ) {
        return Err("cannot read backup GPT partition array");
    }
    if crc32(&backup_buffer[..entry_bytes]) != backup.entries_crc
        || primary_buffer[..entry_bytes] != backup_buffer[..entry_bytes]
    {
        return Err("backup GPT partition array does not match primary");
    }

    let mut table = GptTable {
        header: primary,
        backup_header: backup,
        partitions: [EMPTY_GPT_PARTITION; MAX_GPT_PARTITIONS],
    };
    for (index, slot) in table
        .partitions
        .iter_mut()
        .enumerate()
        .take(primary.entry_count as usize)
    {
        let offset = index * primary.entry_size as usize;
        let entry = &primary_buffer[offset..offset + primary.entry_size as usize];
        let mut partition = EMPTY_GPT_PARTITION;
        partition.partition_type.copy_from_slice(&entry[..16]);
        partition.unique_guid.copy_from_slice(&entry[16..32]);
        partition.first_lba = read_le_u64(&entry[32..40]);
        partition.last_lba = read_le_u64(&entry[40..48]);
        if partition.partition_type == [0; 16] {
            if entry.iter().any(|byte| *byte != 0) {
                return Err("unused GPT partition entry is not empty");
            }
            continue;
        }
        if partition.unique_guid == [0; 16]
            || partition.first_lba < primary.first_usable_lba
            || partition.last_lba > primary.last_usable_lba
            || partition.first_lba > partition.last_lba
        {
            return Err("invalid GPT partition bounds or GUID");
        }
        *slot = partition;
    }
    for first in 0..primary.entry_count as usize {
        if table.partitions[first].partition_type == [0; 16] {
            continue;
        }
        for second in first + 1..primary.entry_count as usize {
            if table.partitions[second].partition_type == [0; 16] {
                continue;
            }
            let first_partition = table.partitions[first];
            let second_partition = table.partitions[second];
            if first_partition.first_lba <= second_partition.last_lba
                && second_partition.first_lba <= first_partition.last_lba
            {
                return Err("overlapping GPT partitions");
            }
        }
    }
    Ok(table)
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PartitionTableState {
    Empty,
    Mbr,
    Gpt,
    Invalid,
    Unreadable,
}

fn classify_partition_table(
    disk: Disk,
) -> Result<(PartitionTableState, Option<GptCleanup>), &'static str> {
    if !read_disk_sector(disk, 0) {
        return Err("cannot read the partition table");
    }
    let mbr = io_buffer_sector();
    let partitions: [Option<(u8, u32, u32)>; 4] =
        core::array::from_fn(|index| mbr_partition(&mbr, index));
    let gpt = partitions
        .iter()
        .flatten()
        .any(|(partition_type, _, _)| *partition_type == 0xEE)
        || (read_disk_sector(disk, 1) && io_buffer_sector()[..8] == *b"EFI PART");
    if gpt {
        let table = parse_gpt_disk(disk)?;
        return Ok((
            PartitionTableState::Gpt,
            Some(GptCleanup::from_table(&table)),
        ));
    }
    if mbr[510..512] != [0x55, 0xAA] {
        return if partition_table_is_empty(&mbr) && mbr[..446].iter().all(|byte| *byte == 0) {
            Ok((PartitionTableState::Empty, None))
        } else {
            Err("invalid MBR partition table")
        };
    }
    let disk_sectors = disk_byte_count(disk) / SECTOR_SIZE as u64;
    for (index, partition) in partitions.iter().enumerate() {
        if let Some((_, start_lba, sectors)) = *partition {
            if !partition_bounds_valid(disk_sectors, u64::from(start_lba), u64::from(sectors))
                || mbr_partition_overlaps(&partitions, index)
            {
                return Err("invalid MBR partition bounds or overlap");
            }
        }
    }
    if partition_table_is_empty(&mbr) {
        Ok((PartitionTableState::Empty, None))
    } else {
        Ok((PartitionTableState::Mbr, None))
    }
}

fn source_partition_range(
    boot_services: *mut BootServices,
    source_handle: *mut c_void,
) -> Option<(u64, u64)> {
    let mut path: *mut c_void = core::ptr::null_mut();
    let status = unsafe {
        ((*boot_services).handle_protocol())(source_handle, &DEVICE_PATH_PROTOCOL_GUID, &mut path)
    };
    if status != EFI_SUCCESS || path.is_null() {
        return None;
    }
    let mut node = path.cast::<u8>();
    for _ in 0..64 {
        let header = unsafe { *(node as *const DevicePath) };
        let length = header.length as usize;
        if !(4..=4096).contains(&length) {
            return None;
        }
        if header.device_type == 0x7F && header.device_subtype == 0xFF {
            return None;
        }
        if header.device_type == 4 && header.device_subtype == 1 && length >= 42 {
            let bytes = unsafe { core::slice::from_raw_parts(node, length) };
            let start = read_le_u64(&bytes[8..16]);
            let sectors = read_le_u64(&bytes[16..24]);
            return (sectors != 0).then_some((start, sectors));
        }
        node = unsafe { node.add(length) };
    }
    None
}

fn is_current_boot_disk(context: LiveContext, handle: *mut c_void, disk: Disk) -> bool {
    if handle == context.source_handle || disk.protocol == context.source_protocol {
        return true;
    }
    context
        .source_partition
        .is_some_and(|(start, sectors)| disk_contains_source_partition(disk, start, sectors))
        || (context.source_unmapped && disk_has_libraryos_esp(disk, context.source_sectors))
}

fn disk_contains_source_partition(disk: Disk, source_start: u64, source_sectors: u64) -> bool {
    if !read_disk_sector(disk, 0) {
        return false;
    }
    let mbr = io_buffer_sector();
    let partitions: [Option<(u8, u32, u32)>; 4] =
        core::array::from_fn(|index| mbr_partition(&mbr, index));
    let gpt = partitions
        .iter()
        .flatten()
        .any(|(partition_type, _, _)| *partition_type == 0xEE)
        || (read_disk_sector(disk, 1) && io_buffer_sector()[..8] == *b"EFI PART");
    if gpt {
        let Ok(table) = parse_gpt_disk(disk) else {
            return false;
        };
        return table.partitions.iter().any(|partition| {
            partition.partition_type != [0; 16]
                && partition.first_lba == source_start
                && partition.last_lba - partition.first_lba + 1 == source_sectors
        });
    }
    partitions.iter().flatten().any(|(_, start, sectors)| {
        u64::from(*start) == source_start && u64::from(*sectors) == source_sectors
    })
}

fn disk_has_protected_esp(disk: Disk) -> bool {
    if !read_disk_sector(disk, 0) {
        return true;
    }
    let mbr = io_buffer_sector();
    let partitions: [Option<(u8, u32, u32)>; 4] =
        core::array::from_fn(|index| mbr_partition(&mbr, index));
    let gpt = partitions
        .iter()
        .flatten()
        .any(|(partition_type, _, _)| *partition_type == 0xEE)
        || (read_disk_sector(disk, 1) && io_buffer_sector()[..8] == *b"EFI PART");
    if gpt {
        let Ok(table) = parse_gpt_disk(disk) else {
            return true;
        };
        return table.partitions.iter().any(|partition| {
            partition.partition_type == GPT_EFI_SYSTEM_TYPE
                && matches!(
                    fat32_volume_state(
                        disk,
                        partition.first_lba,
                        partition.last_lba - partition.first_lba + 1,
                    ),
                    Fat32State::NonEmpty
                        | Fat32State::Windows
                        | Fat32State::Invalid
                        | Fat32State::Unreadable
                )
        });
    }
    partitions.iter().flatten().any(|(kind, start, sectors)| {
        *kind == 0xEF
            && matches!(
                fat32_volume_state(disk, u64::from(*start), u64::from(*sectors)),
                Fat32State::NonEmpty
                    | Fat32State::Windows
                    | Fat32State::Invalid
                    | Fat32State::Unreadable
            )
    })
}

fn disk_has_libraryos_esp(disk: Disk, source_sectors: Option<u64>) -> bool {
    let Some(source_sectors) = source_sectors else {
        return false;
    };
    if !read_disk_sector(disk, 0) {
        return false;
    }
    let mbr = io_buffer_sector();
    let partitions: [Option<(u8, u32, u32)>; 4] =
        core::array::from_fn(|index| mbr_partition(&mbr, index));
    let gpt = partitions
        .iter()
        .flatten()
        .any(|(partition_type, _, _)| *partition_type == 0xEE)
        || (read_disk_sector(disk, 1) && io_buffer_sector()[..8] == *b"EFI PART");
    if gpt {
        let Ok(table) = parse_gpt_disk(disk) else {
            return false;
        };
        return table.partitions.iter().any(|partition| {
            partition.partition_type == GPT_EFI_SYSTEM_TYPE
                && partition.last_lba - partition.first_lba + 1 == source_sectors
                && fat32_volume_state(
                    disk,
                    partition.first_lba,
                    partition.last_lba - partition.first_lba + 1,
                ) == Fat32State::LibraryOS
        });
    }
    partitions.iter().flatten().any(|(kind, start, sectors)| {
        *kind == 0xEF
            && u64::from(*sectors) == source_sectors
            && fat32_volume_state(disk, u64::from(*start), u64::from(*sectors))
                == Fat32State::LibraryOS
    })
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
    LibraryOS,
    Windows,
    Invalid,
    Unreadable,
}

impl Fat32State {
    fn rejection(self) -> Option<&'static str> {
        match self {
            Self::Empty | Self::Unformatted | Self::NonEmpty | Self::LibraryOS => None,
            Self::Windows => Some("Windows EFI volume; protected"),
            Self::Invalid => Some("invalid FAT32 volume"),
            Self::Unreadable => Some("cannot read volume"),
        }
    }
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
    let mut has_data = false;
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
            has_data = true;
        }
        written += count;
    }
    if !root_allocated {
        return Fat32State::Invalid;
    }

    let (efi_cluster, root_has_entries) = match fat32_find_directory(
        disk,
        start_lba,
        geometry,
        geometry.root_cluster,
        b"EFI",
        false,
    ) {
        Ok(result) => result,
        Err(state) => return state,
    };
    if let Some(cluster) = efi_cluster {
        match fat32_find_directory(disk, start_lba, geometry, cluster, b"Microsoft", true) {
            Ok((Some(_), _)) => return Fat32State::Windows,
            Ok((None, _)) => {}
            Err(state) => return state,
        }
    }
    if is_libraryos_volume(&boot_sector) {
        return Fat32State::LibraryOS;
    }
    if has_data || root_has_entries {
        Fat32State::NonEmpty
    } else {
        Fat32State::Empty
    }
}

fn fat32_next_cluster(
    disk: Disk,
    start_lba: u64,
    geometry: Fat32Geometry,
    cluster: u32,
) -> Result<Option<u32>, Fat32State> {
    if !(2..geometry.data_clusters + 2).contains(&cluster) {
        return Err(Fat32State::Invalid);
    }
    let offset = u64::from(cluster) * 4;
    let fat_bytes = u64::from(geometry.fat_sectors) * SECTOR_SIZE as u64;
    if offset + 4 > fat_bytes {
        return Err(Fat32State::Invalid);
    }
    let lba = start_lba + geometry.reserved_sectors as u64 + offset / SECTOR_SIZE as u64;
    if !read_disk_sector(disk, lba) {
        return Err(Fat32State::Unreadable);
    }
    let entry = read_le_u32(&io_buffer_sector()[(offset % SECTOR_SIZE as u64) as usize..][..4])
        & 0x0FFF_FFFF;
    if entry >= 0x0FFF_FFF8 {
        return Ok(None);
    }
    if entry >= 2 && entry < geometry.data_clusters + 2 {
        return Ok(Some(entry));
    }
    Err(Fat32State::Invalid)
}

fn fat32_directory_cluster(entry: &[u8], geometry: Fat32Geometry) -> Option<u32> {
    let cluster =
        (u32::from(read_le_u16(&entry[20..22])) << 16) | u32::from(read_le_u16(&entry[26..28]));
    (2..geometry.data_clusters + 2)
        .contains(&cluster)
        .then_some(cluster)
}

fn fat32_name_matches(name: &[u8], target: &[u8], aliases: bool) -> bool {
    if name.eq_ignore_ascii_case(target) {
        return true;
    }
    aliases
        && name.len() >= 8
        && name[..7].eq_ignore_ascii_case(b"MICROS~")
        && name[7].is_ascii_digit()
}

fn fat32_lfn_checksum(short_name: &[u8]) -> u8 {
    let mut sum = 0u8;
    for &byte in short_name {
        sum = sum.rotate_left(1).wrapping_add(byte);
    }
    sum
}

fn fat32_find_directory(
    disk: Disk,
    start_lba: u64,
    geometry: Fat32Geometry,
    first_cluster: u32,
    target: &[u8],
    aliases: bool,
) -> Result<(Option<u32>, bool), Fat32State> {
    const MAX_LFN_PARTS: usize = 20;
    let mut parts = [[0u8; 13]; MAX_LFN_PARTS];
    let mut sequences = [0u8; MAX_LFN_PARTS];
    let mut part_count = 0usize;
    let mut last_sequence = 0usize;
    let mut next_sequence = 0usize;
    let mut checksum = 0u8;
    let mut has_checksum = false;
    let mut has_entries = false;
    let mut cluster = Some(first_cluster);
    let mut cluster_count = 0usize;

    while let Some(current) = cluster {
        cluster_count += 1;
        if cluster_count > MAX_DIRECTORY_CLUSTERS {
            return Err(Fat32State::Invalid);
        }
        for sector_index in 0..geometry.sectors_per_cluster {
            let lba = start_lba
                + geometry.data_start_sector as u64
                + (current - 2) as u64 * geometry.sectors_per_cluster as u64
                + u64::from(sector_index);
            if !read_disk_sector(disk, lba) {
                return Err(Fat32State::Unreadable);
            }
            let sector = io_buffer_sector();
            for entry in sector.as_chunks::<32>().0 {
                if entry[0] == 0 {
                    return if part_count == 0 {
                        Ok((None, has_entries))
                    } else {
                        Err(Fat32State::Invalid)
                    };
                }
                if entry[0] == 0xE5 {
                    part_count = 0;
                    last_sequence = 0;
                    next_sequence = 0;
                    continue;
                }
                let attributes = entry[11];
                if attributes == 0x0F {
                    let sequence = usize::from(entry[0] & 0x1F);
                    if sequence == 0
                        || sequence > MAX_LFN_PARTS
                        || entry[12] != 0
                        || (last_sequence == 0) != (entry[0] & 0x40 != 0)
                    {
                        return Err(Fat32State::Invalid);
                    }
                    if entry[0] & 0x40 != 0 {
                        part_count = 0;
                        last_sequence = sequence;
                        next_sequence = sequence;
                        checksum = entry[13];
                        has_checksum = true;
                    }
                    if sequence != next_sequence || !has_checksum || checksum != entry[13] {
                        return Err(Fat32State::Invalid);
                    }
                    let mut length = 0usize;
                    for index in 0..13 {
                        let offset = if index < 5 {
                            1 + index * 2
                        } else if index < 11 {
                            14 + (index - 5) * 2
                        } else {
                            28 + (index - 11) * 2
                        };
                        let character = read_le_u16(&entry[offset..offset + 2]);
                        if character == 0 || character == 0xFFFF {
                            break;
                        }
                        parts[sequence - 1][length] = if character <= 0x7F {
                            character as u8
                        } else {
                            0x80
                        };
                        length += 1;
                    }
                    parts[sequence - 1][length..].fill(0);
                    sequences[sequence - 1] = sequence as u8;
                    part_count = part_count.max(sequence);
                    next_sequence = sequence - 1;
                    continue;
                }
                if attributes & 0x08 != 0 {
                    part_count = 0;
                    last_sequence = 0;
                    next_sequence = 0;
                    continue;
                }
                let mut name = [0u8; 64];
                let mut name_length = 0usize;
                if part_count != 0 {
                    if last_sequence != part_count || next_sequence != 0 {
                        return Err(Fat32State::Invalid);
                    }
                    if fat32_lfn_checksum(&entry[..11]) != checksum {
                        return Err(Fat32State::Invalid);
                    }
                    let mut terminated = false;
                    for sequence in 0..part_count {
                        if sequences[sequence] != sequence as u8 + 1 {
                            return Err(Fat32State::Invalid);
                        }
                        for &character in &parts[sequence] {
                            if character == 0 {
                                terminated = true;
                                break;
                            }
                            if name_length == name.len() {
                                return Err(Fat32State::Invalid);
                            }
                            name[name_length] = character;
                            name_length += 1;
                        }
                        if terminated && sequence + 1 != part_count {
                            return Err(Fat32State::Invalid);
                        }
                    }
                } else {
                    for &byte in &entry[..11] {
                        if byte == b' ' {
                            break;
                        }
                        name[name_length] = byte;
                        name_length += 1;
                    }
                }
                let short_name = &name[..name_length];
                if short_name != b"." && short_name != b".." {
                    has_entries = true;
                }
                if attributes & 0x10 != 0 && fat32_name_matches(short_name, target, aliases) {
                    let cluster =
                        fat32_directory_cluster(entry, geometry).ok_or(Fat32State::Invalid)?;
                    return Ok((Some(cluster), true));
                }
                part_count = 0;
                last_sequence = 0;
                next_sequence = 0;
            }
        }
        cluster = fat32_next_cluster(disk, start_lba, geometry, current)?;
    }
    Ok((None, has_entries))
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

fn disk_byte_count(disk: Disk) -> u64 {
    disk.media
        .last_block
        .saturating_add(1)
        .saturating_mul(disk.media.block_size as u64)
}

fn input_buffer() -> &'static [u8; INPUT_LENGTH] {
    unsafe { &*(&raw const INPUT_BUFFER) }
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

    fn from_source(
        source: InstallSource,
        total_sectors: u64,
    ) -> Result<(Self, FatLayout), &'static str> {
        match source {
            InstallSource::Live => Self::from_vfs(total_sectors),
            InstallSource::Upgrade(package) => Self::from_package(package, total_sectors),
        }
    }

    fn from_package(
        package: upgrade::Package<'static>,
        total_sectors: u64,
    ) -> Result<(Self, FatLayout), &'static str> {
        let layout =
            fat_layout(total_sectors).ok_or("upgrade volume is too small or unsupported")?;
        let mut plan = Self::empty(layout.data_clusters);
        let boot = package
            .file(b"BOOTX64.EFI")
            .ok_or("upgrade package is missing BOOTX64.EFI")?;
        plan.add_file(boot.name, boot.data)?;
        let init = package
            .file(b"INIT")
            .ok_or("upgrade package is missing INIT")?;
        plan.add_file(init.name, init.data)?;
        let version = package
            .file(b"VERSION")
            .ok_or("upgrade package is missing VERSION")?;
        plan.add_file(version.name, version.data)?;
        for file in package.files() {
            if file.name.eq_ignore_ascii_case(b"BOOTX64.EFI")
                || file.name.eq_ignore_ascii_case(b"INIT")
                || file.name.eq_ignore_ascii_case(b"VERSION")
            {
                continue;
            }
            plan.add_file(file.name, file.data)?;
        }
        plan.add_file(b"UPDATE.BIN", package.bytes())?;
        Ok((plan, layout))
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

fn write_installation(
    target: Target,
    layout: FatLayout,
    plan: &Plan,
    gpt_cleanup: Option<GptCleanup>,
    mut progress: impl FnMut(&'static [u8]),
) -> Result<(), &'static str> {
    progress(b"Writing FAT32 boot sector");
    let mut sector = [0u8; SECTOR_SIZE];
    build_bpb(&mut sector, target.start_lba, target.sectors, layout);
    write_sector(target.disk, target.start_lba, &sector)?;
    if !sector_matches(target.disk, target.start_lba, &sector) {
        return Err("target volume did not retain the EFI filesystem");
    }

    progress(b"Writing FAT32 metadata");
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

    progress(b"Writing FAT tables");
    write_fat(target, layout, plan)?;
    progress(b"Writing EFI directories");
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
    progress(b"Copying LibraryOS boot files");
    for file in &plan.files[..plan.count] {
        write_file(target, layout, *file)?;
    }
    progress(b"Flushing target disk");
    flush(target.disk)?;

    if target.whole_disk {
        if let Some(cleanup) = gpt_cleanup {
            progress(b"Removing old GPT metadata");
            clear_gpt_metadata(target.disk, cleanup)?;
        }
        progress(b"Writing MBR partition table");
        build_mbr(&mut sector);
        write_sector(target.disk, 0, &sector)?;
        flush(target.disk)?;
        if !sector_matches(target.disk, 0, &sector) {
            return Err("target disk did not retain the partition table");
        }
    }
    progress(b"Verifying installation");
    Ok(())
}

fn clear_gpt_metadata(disk: Disk, cleanup: GptCleanup) -> Result<(), &'static str> {
    let regions = [
        (cleanup.backup_entries_lba, cleanup.array_sectors),
        (cleanup.backup_header_lba, 1),
        (cleanup.primary_entries_lba, cleanup.array_sectors),
        (cleanup.primary_header_lba, 1),
    ];
    let disk_sectors = disk.media.last_block.saturating_add(1);
    for (lba, sectors) in regions {
        if lba >= disk_sectors || sectors as u64 > disk_sectors - lba {
            return Err("GPT cleanup range is outside the target disk");
        }
        let buffer = unsafe { &mut *(&raw mut IO_BUFFER.0) };
        let mut written = 0usize;
        while written < sectors {
            let count = (sectors - written).min(IO_BUFFER_SIZE / SECTOR_SIZE);
            buffer[..count * SECTOR_SIZE].fill(0);
            write_sectors(
                disk,
                lba + written as u64,
                count,
                &buffer[..count * SECTOR_SIZE],
            )?;
            written += count;
        }
    }
    flush(disk)?;
    for (lba, sectors) in regions {
        let compare = unsafe { &mut *(&raw mut COMPARE_BUFFER.0) };
        let mut written = 0usize;
        while written < sectors {
            let count = (sectors - written).min(IO_BUFFER_SIZE / SECTOR_SIZE);
            compare[..count * SECTOR_SIZE].fill(0xA5);
            if !read_disk_blocks(disk, lba + written as u64, count, compare.as_mut_ptr())
                || compare[..count * SECTOR_SIZE].iter().any(|byte| *byte != 0)
            {
                return Err("target disk retained stale GPT metadata");
            }
            written += count;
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

fn read_le_u64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes[..8].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::{
        build_bpb, build_directory_sector, build_fat_sector, build_fsinfo, build_mbr,
        classify_partition_table, clear_gpt_metadata, confirmation_matches, crc32,
        fat32_volume_state, fat_layout, fat_name, is_libraryos_volume, mbr_partition,
        mbr_partition_overlaps, media_rejection, move_focus, parse_fat32_geometry, parse_gpt_disk,
        parse_installation_mode, parse_number, partition_bounds_valid, partition_table_is_empty,
        protective_mbr_valid, put_fat_entry, put_u16, put_u32, volume_confirmation_matches, Disk,
        Fat32State, InstallerInput, PartitionTableState, Plan, DISK_SECTORS, EMPTY_DISK,
        FAT_BACKUP_SECTOR, FAT_DIRECTORY_CLUSTERS, FAT_FSINFO_SECTOR, FAT_LIBOS_CLUSTER,
        FAT_RESERVED_SECTORS, FAT_ROOT_CLUSTER, GPT_EFI_SYSTEM_TYPE, MAX_GPT_PARTITIONS,
        PARTITION_LBA, PARTITION_SECTORS, SECTOR_SIZE,
    };
    use crate::uefi::{BlockIoMedia, BlockIoProtocol, EFI_ERROR, EFI_SUCCESS};
    use std::collections::HashMap;
    use std::sync::Mutex;

    static IO_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn test_layout() -> super::FatLayout {
        fat_layout(PARTITION_SECTORS as u64).unwrap()
    }

    const TEST_GPT_DISK_SECTORS: u64 = 160 * 1024 * 1024 / SECTOR_SIZE as u64;
    const TEST_GPT_ENTRY_COUNT: u32 = MAX_GPT_PARTITIONS as u32;
    const TEST_GPT_ENTRY_SIZE: u32 = 128;
    const TEST_GPT_PRIMARY_ENTRIES_LBA: u64 = 2;
    const TEST_GPT_ARRAY_SECTORS: u64 =
        (TEST_GPT_ENTRY_COUNT as usize * TEST_GPT_ENTRY_SIZE as usize / SECTOR_SIZE) as u64;
    const TEST_GPT_FIRST_USABLE_LBA: u64 = TEST_GPT_PRIMARY_ENTRIES_LBA + TEST_GPT_ARRAY_SECTORS;
    const TEST_GPT_BACKUP_HEADER_LBA: u64 = TEST_GPT_DISK_SECTORS - 1;
    const TEST_GPT_BACKUP_ENTRIES_LBA: u64 = TEST_GPT_BACKUP_HEADER_LBA - TEST_GPT_ARRAY_SECTORS;
    const TEST_GPT_LAST_USABLE_LBA: u64 = TEST_GPT_BACKUP_ENTRIES_LBA - 1;
    const TEST_GPT_MSR_TYPE: [u8; 16] = [
        0x16, 0xE3, 0xC9, 0x3E, 0x5C, 0x0B, 0xB8, 0x4D, 0x81, 0x7D, 0xF9, 0x2D, 0xF0, 0x02, 0x15,
        0xAE,
    ];

    fn put_u64(output: &mut [u8], value: u64) {
        output[..8].copy_from_slice(&value.to_le_bytes());
    }

    fn put_test_lfn(entry: &mut [u8], sequence: u8, last: bool, checksum: u8, name: &[u8]) {
        entry.fill(0);
        entry[0] = sequence | if last { 0x40 } else { 0 };
        entry[11] = 0x0F;
        entry[13] = checksum;
        for (index, character) in name
            .iter()
            .copied()
            .chain(core::iter::repeat(0))
            .take(13)
            .enumerate()
        {
            let offset = if index < 5 {
                1 + index * 2
            } else if index < 11 {
                14 + (index - 5) * 2
            } else {
                28 + (index - 11) * 2
            };
            put_u16(&mut entry[offset..offset + 2], character as u16);
        }
    }

    fn seal_test_gpt_header(header: &mut [u8; SECTOR_SIZE]) {
        header[16..20].fill(0);
        let header_size = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
        let checksum = crc32(&header[..header_size]);
        put_u32(&mut header[16..20], checksum);
    }

    fn test_gpt_header(
        current_lba: u64,
        backup_lba: u64,
        entries_lba: u64,
        entries_crc: u32,
    ) -> [u8; SECTOR_SIZE] {
        let mut header = [0u8; SECTOR_SIZE];
        header[..8].copy_from_slice(b"EFI PART");
        put_u32(&mut header[8..12], 0x0001_0000);
        put_u32(&mut header[12..16], 92);
        put_u64(&mut header[24..32], current_lba);
        put_u64(&mut header[32..40], backup_lba);
        put_u64(&mut header[40..48], TEST_GPT_FIRST_USABLE_LBA);
        put_u64(&mut header[48..56], TEST_GPT_LAST_USABLE_LBA);
        header[56..72].fill(0x5A);
        put_u64(&mut header[72..80], entries_lba);
        put_u32(&mut header[80..84], TEST_GPT_ENTRY_COUNT);
        put_u32(&mut header[84..88], TEST_GPT_ENTRY_SIZE);
        put_u32(&mut header[88..92], entries_crc);
        seal_test_gpt_header(&mut header);
        header
    }

    fn test_gpt_array() -> Vec<u8> {
        let mut array = vec![0u8; TEST_GPT_ENTRY_COUNT as usize * TEST_GPT_ENTRY_SIZE as usize];
        let partitions = [
            (TEST_GPT_MSR_TYPE, 2048u64, 4095u64),
            (GPT_EFI_SYSTEM_TYPE, 8192u64, 139263u64),
            (GPT_EFI_SYSTEM_TYPE, 139264u64, 270335u64),
        ];
        for (index, (partition_type, first_lba, last_lba)) in partitions.into_iter().enumerate() {
            let entry = &mut array[index * TEST_GPT_ENTRY_SIZE as usize..];
            entry[..16].copy_from_slice(&partition_type);
            entry[16..32].fill(0x80 + index as u8);
            put_u64(&mut entry[32..40], first_lba);
            put_u64(&mut entry[40..48], last_lba);
        }
        array
    }

    fn insert_test_gpt_array(
        sectors: &mut HashMap<u64, [u8; SECTOR_SIZE]>,
        start_lba: u64,
        array: &[u8],
    ) {
        for index in 0..TEST_GPT_ARRAY_SECTORS as usize {
            let offset = index * SECTOR_SIZE;
            let mut sector = [0u8; SECTOR_SIZE];
            sector.copy_from_slice(&array[offset..offset + SECTOR_SIZE]);
            sectors.insert(start_lba + index as u64, sector);
        }
    }

    fn replace_test_gpt_arrays(sectors: &mut HashMap<u64, [u8; SECTOR_SIZE]>, array: &[u8]) {
        let entries_crc = crc32(array);
        insert_test_gpt_array(sectors, TEST_GPT_PRIMARY_ENTRIES_LBA, array);
        insert_test_gpt_array(sectors, TEST_GPT_BACKUP_ENTRIES_LBA, array);
        for lba in [1, TEST_GPT_BACKUP_HEADER_LBA] {
            let entries_lba = if lba == 1 {
                TEST_GPT_PRIMARY_ENTRIES_LBA
            } else {
                TEST_GPT_BACKUP_ENTRIES_LBA
            };
            let header = test_gpt_header(
                lba,
                if lba == 1 {
                    TEST_GPT_BACKUP_HEADER_LBA
                } else {
                    1
                },
                entries_lba,
                entries_crc,
            );
            sectors.insert(lba, header);
        }
    }

    fn test_gpt_fixture() -> HashMap<u64, [u8; SECTOR_SIZE]> {
        let mut sectors = HashMap::new();
        let mut mbr = [0u8; SECTOR_SIZE];
        mbr[450] = 0xEE;
        put_u32(&mut mbr[454..458], 1);
        put_u32(&mut mbr[458..462], TEST_GPT_DISK_SECTORS as u32 - 1);
        mbr[510..512].copy_from_slice(&[0x55, 0xAA]);
        sectors.insert(0, mbr);
        let array = test_gpt_array();
        let entries_crc = crc32(&array);
        sectors.insert(
            1,
            test_gpt_header(
                1,
                TEST_GPT_BACKUP_HEADER_LBA,
                TEST_GPT_PRIMARY_ENTRIES_LBA,
                entries_crc,
            ),
        );
        sectors.insert(
            TEST_GPT_BACKUP_HEADER_LBA,
            test_gpt_header(
                TEST_GPT_BACKUP_HEADER_LBA,
                1,
                TEST_GPT_BACKUP_ENTRIES_LBA,
                entries_crc,
            ),
        );
        insert_test_gpt_array(&mut sectors, TEST_GPT_PRIMARY_ENTRIES_LBA, &array);
        insert_test_gpt_array(&mut sectors, TEST_GPT_BACKUP_ENTRIES_LBA, &array);
        sectors
    }

    struct GptMockDisk {
        sectors: HashMap<u64, [u8; SECTOR_SIZE]>,
        fail_lba: Option<u64>,
    }

    static mut GPT_MOCK_DISK: Option<GptMockDisk> = None;

    unsafe extern "win64" fn gpt_mock_read_blocks(
        _protocol: *mut BlockIoProtocol,
        _media_id: u32,
        lba: u64,
        buffer_size: usize,
        buffer: *mut std::ffi::c_void,
    ) -> usize {
        if buffer_size % SECTOR_SIZE != 0 {
            return EFI_ERROR;
        }
        let mock = unsafe {
            (&raw mut GPT_MOCK_DISK)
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

    unsafe extern "win64" fn gpt_mock_reset(
        _protocol: *mut BlockIoProtocol,
        _extended: bool,
    ) -> usize {
        EFI_SUCCESS
    }

    unsafe extern "win64" fn gpt_mock_write_blocks(
        _protocol: *mut BlockIoProtocol,
        _media_id: u32,
        lba: u64,
        buffer_size: usize,
        buffer: *mut std::ffi::c_void,
    ) -> usize {
        if buffer_size % SECTOR_SIZE != 0 {
            return EFI_ERROR;
        }
        let mock = unsafe {
            (&raw mut GPT_MOCK_DISK)
                .as_mut()
                .and_then(|slot| slot.as_mut())
                .unwrap()
        };
        if mock.fail_lba == Some(lba) {
            return EFI_ERROR;
        }
        let source = buffer.cast::<u8>();
        for index in 0..buffer_size / SECTOR_SIZE {
            let mut sector = [0u8; SECTOR_SIZE];
            unsafe {
                core::ptr::copy_nonoverlapping(
                    source.add(index * SECTOR_SIZE),
                    sector.as_mut_ptr(),
                    SECTOR_SIZE,
                );
            }
            mock.sectors.insert(lba + index as u64, sector);
        }
        EFI_SUCCESS
    }

    unsafe extern "win64" fn gpt_mock_flush_blocks(_protocol: *mut BlockIoProtocol) -> usize {
        EFI_SUCCESS
    }

    fn with_gpt_mock_disk<R>(
        sectors: HashMap<u64, [u8; SECTOR_SIZE]>,
        fail_lba: Option<u64>,
        operation: impl FnOnce(Disk) -> R,
    ) -> R {
        let mut media = EMPTY_DISK.media;
        media.media_present = true;
        media.block_size = SECTOR_SIZE as u32;
        media.media_id = 1;
        media.last_block = TEST_GPT_DISK_SECTORS - 1;
        let mut protocol = BlockIoProtocol {
            revision: 0,
            media: &mut media,
            reset: gpt_mock_reset,
            read_blocks: gpt_mock_read_blocks,
            write_blocks: gpt_mock_write_blocks,
            flush_blocks: gpt_mock_flush_blocks,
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
            GPT_MOCK_DISK = Some(GptMockDisk { sectors, fail_lba });
        }
        operation(disk)
    }

    fn parse_test_gpt_disk(
        sectors: HashMap<u64, [u8; SECTOR_SIZE]>,
        fail_lba: Option<u64>,
    ) -> Result<super::GptTable, &'static str> {
        with_gpt_mock_disk(sectors, fail_lba, parse_gpt_disk)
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
    fn gpt_parser_accepts_valid_primary_and_backup_metadata() {
        let _io_guard = IO_TEST_LOCK.lock().unwrap();
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let sectors = test_gpt_fixture();
        assert!(protective_mbr_valid(&sectors[&0], TEST_GPT_DISK_SECTORS));
        let table = parse_test_gpt_disk(sectors, None).unwrap();
        assert_eq!(table.header.entry_count, TEST_GPT_ENTRY_COUNT);
        assert_eq!(table.header.entry_size, TEST_GPT_ENTRY_SIZE);
        assert_eq!(table.header.entries_lba, TEST_GPT_PRIMARY_ENTRIES_LBA);
        assert_eq!(table.header.first_usable_lba, TEST_GPT_FIRST_USABLE_LBA);
        assert_eq!(table.header.last_usable_lba, TEST_GPT_LAST_USABLE_LBA);
        assert_eq!(table.partitions[0].partition_type, TEST_GPT_MSR_TYPE);
        assert_eq!(table.partitions[0].first_lba, 2048);
        assert_eq!(table.partitions[0].last_lba, 4095);
        assert_eq!(table.partitions[1].partition_type, GPT_EFI_SYSTEM_TYPE);
        assert_eq!(table.partitions[1].first_lba, 8192);
        assert_eq!(table.partitions[1].last_lba, 139263);
        assert_eq!(table.partitions[2].partition_type, GPT_EFI_SYSTEM_TYPE);
        assert_eq!(table.partitions[2].first_lba, 139264);
        assert_eq!(table.partitions[2].last_lba, 270335);
        assert_eq!(table.partitions[3].partition_type, [0; 16]);
    }

    #[test]
    fn disk_tables_are_classified_and_gpt_metadata_is_removed() {
        let _io_guard = IO_TEST_LOCK.lock().unwrap();
        with_gpt_mock_disk(HashMap::new(), None, |disk| {
            assert_eq!(
                classify_partition_table(disk).unwrap().0,
                PartitionTableState::Empty
            );
        });

        let mut mbr = [0u8; SECTOR_SIZE];
        mbr[450] = 0xEF;
        put_u32(&mut mbr[454..458], 2048);
        put_u32(&mut mbr[458..462], 131072);
        mbr[510..512].copy_from_slice(&[0x55, 0xAA]);
        with_gpt_mock_disk(HashMap::from([(0, mbr)]), None, |disk| {
            assert_eq!(
                classify_partition_table(disk).unwrap().0,
                PartitionTableState::Mbr
            );
        });

        let mut sectors = test_gpt_fixture();
        let original_mbr = sectors[&0];
        let sentinel = [0x5A; SECTOR_SIZE];
        sectors.insert(2048, sentinel);
        with_gpt_mock_disk(sectors, None, |disk| {
            let (state, cleanup) = classify_partition_table(disk).unwrap();
            assert_eq!(state, PartitionTableState::Gpt);
            let cleanup = cleanup.unwrap();
            assert!(!cleanup.overlaps(PARTITION_LBA as u64, DISK_SECTORS));
            clear_gpt_metadata(disk, cleanup).unwrap();
            let mock = unsafe {
                (&raw mut GPT_MOCK_DISK)
                    .as_mut()
                    .and_then(|slot| slot.as_mut())
                    .unwrap()
            };
            for (lba, count) in [
                (cleanup.primary_header_lba, 1),
                (cleanup.primary_entries_lba, cleanup.array_sectors),
                (cleanup.backup_entries_lba, cleanup.array_sectors),
                (cleanup.backup_header_lba, 1),
            ] {
                for offset in 0..count as u64 {
                    assert_eq!(mock.sectors.get(&(lba + offset)), Some(&[0; SECTOR_SIZE]));
                }
            }
            assert_eq!(mock.sectors[&0], original_mbr);
            assert_eq!(mock.sectors[&2048], sentinel);
        });
    }

    #[test]
    fn gpt_parser_rejects_corrupt_headers_and_partition_arrays() {
        let _io_guard = IO_TEST_LOCK.lock().unwrap();
        let valid = test_gpt_fixture();

        let mut sectors = valid.clone();
        sectors.get_mut(&1).unwrap()[56] ^= 1;
        assert_eq!(
            parse_test_gpt_disk(sectors, None).err(),
            Some("GPT header CRC mismatch")
        );

        let mut sectors = valid.clone();
        sectors.get_mut(&TEST_GPT_BACKUP_HEADER_LBA).unwrap()[56] ^= 1;
        assert_eq!(
            parse_test_gpt_disk(sectors, None).err(),
            Some("GPT header CRC mismatch")
        );

        let mut sectors = valid.clone();
        sectors.get_mut(&TEST_GPT_PRIMARY_ENTRIES_LBA).unwrap()[16] ^= 1;
        assert_eq!(
            parse_test_gpt_disk(sectors, None).err(),
            Some("primary GPT partition array CRC mismatch")
        );

        let mut sectors = valid.clone();
        sectors.get_mut(&TEST_GPT_BACKUP_ENTRIES_LBA).unwrap()[16] ^= 1;
        assert_eq!(
            parse_test_gpt_disk(sectors, None).err(),
            Some("backup GPT partition array does not match primary")
        );

        let mut sectors = valid.clone();
        let mut backup_header = sectors[&TEST_GPT_BACKUP_HEADER_LBA];
        backup_header[56] ^= 1;
        seal_test_gpt_header(&mut backup_header);
        sectors.insert(TEST_GPT_BACKUP_HEADER_LBA, backup_header);
        assert_eq!(
            parse_test_gpt_disk(sectors, None).err(),
            Some("primary and backup GPT metadata differ")
        );
    }

    #[test]
    fn gpt_parser_rejects_invalid_partition_bounds_and_overlaps() {
        let _io_guard = IO_TEST_LOCK.lock().unwrap();
        let mut sectors = test_gpt_fixture();
        let mut array = test_gpt_array();
        let target = 2 * TEST_GPT_ENTRY_SIZE as usize;
        put_u64(
            &mut array[target + 32..target + 40],
            TEST_GPT_FIRST_USABLE_LBA - 1,
        );
        replace_test_gpt_arrays(&mut sectors, &array);
        assert_eq!(
            parse_test_gpt_disk(sectors, None).err(),
            Some("invalid GPT partition bounds or GUID")
        );

        let mut sectors = test_gpt_fixture();
        let mut array = test_gpt_array();
        let target = 2 * TEST_GPT_ENTRY_SIZE as usize;
        put_u64(&mut array[target + 32..target + 40], 8192);
        replace_test_gpt_arrays(&mut sectors, &array);
        assert_eq!(
            parse_test_gpt_disk(sectors, None).err(),
            Some("overlapping GPT partitions")
        );

        let mut sectors = test_gpt_fixture();
        let mut array = test_gpt_array();
        let target = 2 * TEST_GPT_ENTRY_SIZE as usize;
        array[target + 16..target + 32].fill(0);
        replace_test_gpt_arrays(&mut sectors, &array);
        assert_eq!(
            parse_test_gpt_disk(sectors, None).err(),
            Some("invalid GPT partition bounds or GUID")
        );

        let mut sectors = test_gpt_fixture();
        let mut array = test_gpt_array();
        array[3 * TEST_GPT_ENTRY_SIZE as usize + 16] = 1;
        replace_test_gpt_arrays(&mut sectors, &array);
        assert_eq!(
            parse_test_gpt_disk(sectors, None).err(),
            Some("unused GPT partition entry is not empty")
        );
    }

    #[test]
    fn gpt_parser_rejects_invalid_layouts_and_unreadable_sectors() {
        let _io_guard = IO_TEST_LOCK.lock().unwrap();
        let mut mbr = [0u8; SECTOR_SIZE];
        mbr[450] = 0xEE;
        put_u32(&mut mbr[454..458], 1);
        put_u32(&mut mbr[458..462], TEST_GPT_DISK_SECTORS as u32 - 2);
        mbr[510..512].copy_from_slice(&[0x55, 0xAA]);
        assert!(!protective_mbr_valid(&mbr, TEST_GPT_DISK_SECTORS));
        mbr[458..462].copy_from_slice(&(TEST_GPT_DISK_SECTORS as u32 - 1).to_le_bytes());
        mbr[466] = 0x07;
        assert!(!protective_mbr_valid(&mbr, TEST_GPT_DISK_SECTORS));

        let mut sectors = test_gpt_fixture();
        let mut primary_header = sectors[&1];
        put_u32(&mut primary_header[12..16], 91);
        seal_test_gpt_header(&mut primary_header);
        sectors.insert(1, primary_header);
        assert_eq!(
            parse_test_gpt_disk(sectors, None).err(),
            Some("invalid GPT header size")
        );

        let mut sectors = test_gpt_fixture();
        let mut primary_header = sectors[&1];
        put_u32(&mut primary_header[80..84], MAX_GPT_PARTITIONS as u32 + 1);
        seal_test_gpt_header(&mut primary_header);
        sectors.insert(1, primary_header);
        assert_eq!(
            parse_test_gpt_disk(sectors, None).err(),
            Some("unsupported GPT partition count")
        );

        let mut sectors = test_gpt_fixture();
        let mut primary_header = sectors[&1];
        put_u32(&mut primary_header[84..88], 96);
        seal_test_gpt_header(&mut primary_header);
        sectors.insert(1, primary_header);
        assert_eq!(
            parse_test_gpt_disk(sectors, None).err(),
            Some("invalid GPT partition entry size")
        );

        let mut sectors = test_gpt_fixture();
        let mut primary_header = sectors[&1];
        put_u64(&mut primary_header[72..80], 1);
        seal_test_gpt_header(&mut primary_header);
        sectors.insert(1, primary_header);
        assert_eq!(
            parse_test_gpt_disk(sectors, None).err(),
            Some("invalid GPT partition array bounds")
        );

        let valid = test_gpt_fixture();
        for lba in [
            0,
            1,
            TEST_GPT_PRIMARY_ENTRIES_LBA,
            TEST_GPT_BACKUP_HEADER_LBA,
            TEST_GPT_BACKUP_ENTRIES_LBA,
        ] {
            assert_eq!(
                parse_test_gpt_disk(valid.clone(), Some(lba)).err(),
                Some(match lba {
                    0 => "cannot read protective MBR",
                    1 => "cannot read primary GPT header",
                    TEST_GPT_BACKUP_HEADER_LBA => "cannot read backup GPT header",
                    TEST_GPT_BACKUP_ENTRIES_LBA => "cannot read backup GPT partition array",
                    _ => "cannot read primary GPT partition array",
                })
            );
        }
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
    fn upgrade_plan_orders_required_boot_files_independently_of_package_order() {
        static FILES: [crate::upgrade::PackageFile<'static>; 4] = [
            crate::upgrade::PackageFile {
                name: b"VERSION",
                data: b"0.2.0",
            },
            crate::upgrade::PackageFile {
                name: b"LD.SO",
                data: b"shared-library",
            },
            crate::upgrade::PackageFile {
                name: b"INIT",
                data: b"init-image",
            },
            crate::upgrade::PackageFile {
                name: b"BOOTX64.EFI",
                data: b"boot-image",
            },
        ];
        let package = crate::upgrade::Package::new(&FILES, b"update-package");
        let (plan, _) = Plan::from_package(package, PARTITION_SECTORS as u64).unwrap();
        assert_eq!(plan.count, 5);
        for (index, (name, data)) in [
            (b"BOOTX64.EFI".as_slice(), b"boot-image".as_slice()),
            (b"INIT".as_slice(), b"init-image".as_slice()),
            (b"VERSION".as_slice(), b"0.2.0".as_slice()),
            (b"LD.SO".as_slice(), b"shared-library".as_slice()),
            (b"UPDATE.BIN".as_slice(), b"update-package".as_slice()),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(plan.files[index].name, fat_name(name).unwrap());
            assert_eq!(plan.files[index].data, data);
        }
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
    fn serial_menu_keeps_numeric_and_text_choices() {
        for (text, expected) in [
            (&b"1"[..], Some(0)),
            (&b"partition"[..], Some(0)),
            (&b"P"[..], Some(0)),
            (&b"2"[..], Some(1)),
            (&b"disk"[..], Some(1)),
            (&b"D"[..], Some(1)),
            (&b"other"[..], None),
        ] {
            assert_eq!(parse_installation_mode(text), expected);
        }
    }

    #[test]
    fn focus_movement_skips_unavailable_options() {
        let mut available = |index| index != 1;
        assert_eq!(move_focus(0, 3, true, &mut available), 2);
        assert_eq!(move_focus(0, 3, false, &mut available), 2);
        assert_eq!(move_focus(1, 3, true, &mut available), 2);
    }

    #[test]
    fn serial_arrow_sequences_do_not_cancel_the_installer() {
        let mut input = InstallerInput::new(core::ptr::null_mut());
        assert_eq!(input.decode_serial(0x1b), None);
        assert_eq!(input.decode_serial(b'['), None);
        assert_eq!(
            input.decode_serial(b'A'),
            Some(crate::keyboard::KeyEvent::Up)
        );
        assert_eq!(input.decode_serial(0x1b), None);
        assert_eq!(input.decode_serial(b'['), None);
        assert_eq!(
            input.decode_serial(b'B'),
            Some(crate::keyboard::KeyEvent::Down)
        );
        assert_eq!(
            input.decode_serial(b'7'),
            Some(crate::keyboard::KeyEvent::Byte(b'7'))
        );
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

        let _io_guard = IO_TEST_LOCK.lock().unwrap();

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
        boot_sector[3..11].copy_from_slice(b"EMPTYVOL");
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
        boot_sector[3..11].copy_from_slice(b"LIBRARY ");
        mock_mut().sectors.insert(START_LBA, boot_sector);
        assert_eq!(state(), Fat32State::LibraryOS);
        boot_sector[3..11].copy_from_slice(b"EMPTYVOL");
        mock_mut().sectors.insert(START_LBA, boot_sector);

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

        for cluster in [3, 4] {
            set_fat_entry(cluster, 0x0FFF_FFFF, 0);
            set_fat_entry(cluster, 0x0FFF_FFFF, 1);
        }
        put_fat_entry(&mut root[..32], *b"EFI        ", 0x10, 3, 0);
        mock_mut().sectors.insert(root_lba, root);
        let efi_lba = root_lba + 1;
        let mut efi = [0u8; SECTOR_SIZE];
        put_fat_entry(&mut efi[..32], *b"MICROSOFT  ", 0x10, 4, 0);
        mock_mut().sectors.insert(efi_lba, efi);
        assert_eq!(state(), Fat32State::Windows);
        put_fat_entry(&mut efi[..32], *b"MICROS~1   ", 0x10, 4, 0);
        mock_mut().sectors.insert(efi_lba, efi);
        assert_eq!(state(), Fat32State::Windows);

        let checksum = {
            let mut sum = 0u8;
            for &byte in b"MICROS~1   " {
                sum = sum.rotate_left(1).wrapping_add(byte);
            }
            sum
        };
        put_test_lfn(&mut efi[..32], 1, true, checksum, b"Microsoft");
        put_fat_entry(&mut efi[32..64], *b"MICROS~1   ", 0x10, 4, 0);
        mock_mut().sectors.insert(efi_lba, efi);
        assert_eq!(state(), Fat32State::Windows);
        efi[13] ^= 1;
        mock_mut().sectors.insert(efi_lba, efi);
        assert_eq!(state(), Fat32State::Invalid);

        mock_mut().sectors.insert(root_lba, [0; SECTOR_SIZE]);
        for cluster in [3, 4] {
            set_fat_entry(cluster, 0, 0);
            set_fat_entry(cluster, 0, 1);
        }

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
    fn volume_confirmation_is_exact() {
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

        assert!(volume_confirmation_matches(
            b"ERASE DISK 1 PARTITION 3",
            1,
            3
        ));
        assert!(volume_confirmation_matches(
            b"ERASE DISK 12 PARTITION 4",
            12,
            4
        ));
        assert!(!volume_confirmation_matches(
            b"ERASE DISK 12 PARTITION 04",
            12,
            4
        ));
        assert!(!volume_confirmation_matches(
            b"ERASE DISK 01 PARTITION 3",
            1,
            3
        ));
        assert!(!volume_confirmation_matches(
            b"ERASE DISK 1 PARTITION 4",
            1,
            3
        ));
        assert!(!volume_confirmation_matches(
            b"ERASE DISK 1 PARTITION 3 ",
            1,
            3
        ));
        assert!(!volume_confirmation_matches(
            b"erase disk 1 partition 3",
            1,
            3
        ));
        assert!(!volume_confirmation_matches(
            b"ERASE DISK 1  PARTITION 3",
            1,
            3
        ));
        assert!(!volume_confirmation_matches(
            b"ERASE DISK 999999999999999999999999 PARTITION 3",
            1,
            3
        ));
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
