use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

#[path = "../src/sha256.rs"]
mod sha256;

const SECTOR_SIZE: usize = 512;
const PARTITION_LBA: u32 = 2048;
const PARTITION_SECTORS: u32 = 64 * 1024 * 1024 / SECTOR_SIZE as u32;
const PARTITION_BYTES: usize = PARTITION_SECTORS as usize * SECTOR_SIZE;
const MAX_UPDATE_PACKAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_UPDATE_PACKAGE_FILES: usize = 63;
const UPDATE_HEADER_SIZE: usize = 48;
const DISK_SECTORS: u32 = PARTITION_LBA + PARTITION_SECTORS;

const FAT_RESERVED_SECTORS: usize = 32;
const FAT_COPIES: usize = 2;
const FAT_SECTORS_PER_CLUSTER: usize = 1;
const FAT_CLUSTER_BYTES: usize = SECTOR_SIZE * FAT_SECTORS_PER_CLUSTER;
const FAT_FAT_SECTORS: usize = 1009;
const FAT_FSINFO_SECTOR: usize = 1;
const FAT_BACKUP_SECTOR: usize = 6;
const FAT_BACKUP_FSINFO_SECTOR: usize = 7;
const FAT_ROOT_CLUSTER: u32 = 2;
const FAT_EFI_CLUSTER: u32 = 3;
const FAT_BOOT_CLUSTER: u32 = 4;
const FAT_LIBOS_CLUSTER: u32 = 5;
const FAT_DIRECTORY_CLUSTERS: usize = 8;
const FAT_LIBOS_DIRECTORY_CLUSTERS: usize = FAT_DIRECTORY_CLUSTERS - 3;
const FAT_DATA_START_SECTOR: usize =
    FAT_RESERVED_SECTORS + FAT_COPIES * FAT_FAT_SECTORS;
const FAT_DATA_CLUSTERS: usize =
    (PARTITION_SECTORS as usize - FAT_DATA_START_SECTOR) / FAT_SECTORS_PER_CLUSTER;
const FAT_FIRST_FILE_CLUSTER: u32 = FAT_ROOT_CLUSTER + FAT_DIRECTORY_CLUSTERS as u32;

const ISO_SECTOR_SIZE: usize = 2048;
const ISO_PVD_LBA: u32 = 16;
const ISO_BOOT_RECORD_LBA: u32 = 17;
const ISO_TERMINATOR_LBA: u32 = 18;
const ISO_L_PATH_LBA: u32 = 19;
const ISO_M_PATH_LBA: u32 = 20;
const ISO_ROOT_LBA: u32 = 21;
const ISO_EFI_LBA: u32 = 22;
const ISO_BOOT_DIR_LBA: u32 = 23;
const ISO_LIBOS_LBA: u32 = 24;
const ISO_CATALOG_LBA: u32 = 25;
const ISO_ESP_LBA: u32 = 26;

type ToolResult<T> = Result<T, String>;

#[derive(Clone)]
struct ExtraFile {
    name: [u8; 11],
    data: Vec<u8>,
}

struct IsoExtent {
    lba: u32,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("mkimage: {error}");
        process::exit(1);
    }
}

fn run() -> ToolResult<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!("{}", usage());
        return Ok(());
    }
    if args.len() < 3 {
        return Err(format!("expected at least 3 arguments\n{}", usage()));
    }

    let boot_path = PathBuf::from(&args[0]);
    let init_path = PathBuf::from(&args[1]);
    let output_dir = PathBuf::from(&args[2]);
    let boot = read_input(&boot_path, "EFI boot image")?;
    let init = read_input(&init_path, "init ELF")?;
    let extras = read_extras(&args[3..])?;
    if extras.iter().any(|extra| is_reserved_extra_name(&extra.name)) {
        return Err(
            "BOOTX64.EFI, INIT, VERSION and UPDATE.BIN are reserved boot file names".to_owned(),
        );
    }
    let version = read_version(&output_dir)?;
    validate_inputs(&boot, &init, &extras)?;

    let version_file = ExtraFile {
        name: parse_fat_name("VERSION")?,
        data: version.as_bytes().to_vec(),
    };
    let update_package = build_update_package(&version, &boot, &init, &extras)?;
    let mut image_extras = extras.clone();
    image_extras.push(version_file);
    image_extras.push(ExtraFile {
        name: parse_fat_name("UPDATE.BIN")?,
        data: update_package.clone(),
    });
    validate_inputs(&boot, &init, &image_extras)?;

    // Build and validate both complete images before touching the output directory.
    let disk = build_fat_image_with_extras(&boot, &init, &image_extras)?;
    let iso = build_iso_with_extras(&boot, &init, &image_extras, &disk)?;

    let staging_boot = output_dir
        .join("staging")
        .join("EFI")
        .join("BOOT")
        .join("BOOTX64.EFI");
    let staging_init = output_dir.join("staging").join("LIBOS").join("INIT");
    create_parent(&staging_boot)?;
    create_parent(&staging_init)?;
    write_file(&staging_boot, &boot)?;
    write_file(&staging_init, &init)?;
    for extra in &image_extras {
        let name = fat_display_name(&extra.name)?;
        write_file(
            &output_dir.join("staging").join("LIBOS").join(name),
            &extra.data,
        )?;
    }

    let disk_path = output_dir.join("LibraryOS.img");
    let iso_path = output_dir.join("LibraryOS.iso");
    let update_path = output_dir.join("LibraryOS.update");
    write_file(&disk_path, &disk)?;
    write_file(&iso_path, &iso)?;
    write_file(&update_path, &update_package)?;

    println!("wrote {}", disk_path.display());
    println!("wrote {}", iso_path.display());
    println!("wrote {}", update_path.display());
    println!("wrote {}", staging_boot.display());
    println!("wrote {}", staging_init.display());
    Ok(())
}

fn usage() -> &'static str {
    "usage: mkimage <bootx64.efi> <init-elf> <output-dir> [LIBOS-8.3-NAME=path ...]"
}

fn read_extras(arguments: &[std::ffi::OsString]) -> ToolResult<Vec<ExtraFile>> {
    let mut extras = Vec::new();
    for argument in arguments {
        let argument = argument
            .to_str()
            .ok_or_else(|| "extra-file argument is not UTF-8".to_owned())?;
        let (name, path) = argument.split_once('=').ok_or_else(|| {
            format!("invalid extra-file argument {argument:?}; expected NAME=path")
        })?;
        let data = read_input(Path::new(path), "extra boot file")?;
        if data.is_empty() {
            return Err(format!("extra boot file {path} is empty"));
        }
        if data.len() > u32::MAX as usize {
            return Err(format!(
                "extra boot file {path} exceeds the 32-bit size limit"
            ));
        }
        extras.push(ExtraFile {
            name: parse_fat_name(name)?,
            data,
        });
    }
    Ok(extras)
}

fn parse_fat_name(name: &str) -> ToolResult<[u8; 11]> {
    let mut output = [b' '; 11];
    let (stem, extension) = name.split_once('.').unwrap_or((name, ""));
    if stem.is_empty()
        || stem.len() > 8
        || extension.len() > 3
        || !stem.bytes().chain(extension.bytes()).all(|byte| {
            byte.is_ascii_uppercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'_' | b'-' | b'$' | b'~')
        })
    {
        return Err(format!("invalid FAT 8.3 extra-file name {name:?}"));
    }
    output[..stem.len()].copy_from_slice(stem.as_bytes());
    if !extension.is_empty() {
        output[8..8 + extension.len()].copy_from_slice(extension.as_bytes());
    }
    Ok(output)
}

fn is_reserved_extra_name(name: &[u8; 11]) -> bool {
    [
        b"BOOTX64 EFI".as_slice(),
        b"INIT       ".as_slice(),
        b"VERSION    ".as_slice(),
        b"UPDATE  BIN".as_slice(),
    ]
    .contains(&name.as_slice())
}

fn fat_display_name(name: &[u8; 11]) -> ToolResult<String> {
    let stem = String::from_utf8(name[..8].to_vec())
        .map_err(|_| "internal error: non-ASCII FAT name".to_owned())?;
    let extension = String::from_utf8(name[8..].to_vec())
        .map_err(|_| "internal error: non-ASCII FAT name".to_owned())?;
    let stem = stem.trim_end();
    let extension = extension.trim();
    Ok(if extension.is_empty() {
        stem.to_owned()
    } else {
        format!("{stem}.{extension}")
    })
}

fn read_input(path: &Path, description: &str) -> ToolResult<Vec<u8>> {
    fs::read(path).map_err(|error| format!("cannot read {description} {}: {error}", path.display()))
}

fn read_version(output_dir: &Path) -> ToolResult<String> {
    let version = match env::var("LIBRARYOS_VERSION") {
        Ok(version) => version,
        Err(_) => fs::read_to_string(output_dir.join("version.txt"))
            .map_err(|error| format!("cannot read build/version.txt: {error}"))?,
    };
    let version = version.trim().to_owned();
    if version.is_empty()
        || version.len() > 32
        || !version
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
        || !version
            .split('.')
            .all(|component| !component.is_empty() && component.parse::<u64>().is_ok())
    {
        return Err("LIBRARYOS_VERSION must be a dotted numeric version".to_owned());
    }
    Ok(version)
}

fn build_update_package(
    version: &str,
    boot: &[u8],
    init: &[u8],
    extras: &[ExtraFile],
) -> ToolResult<Vec<u8>> {
    if extras.len() + 3 > MAX_UPDATE_PACKAGE_FILES {
        return Err("update package contains too many files".to_owned());
    }
    let mut projected_body = 0usize;
    for (name, data) in [
        ("BOOTX64.EFI", boot),
        ("INIT", init),
        ("VERSION", version.as_bytes()),
    ] {
        projected_body = projected_body
            .checked_add(package_file_size(name, data)?)
            .ok_or_else(|| "update package size overflow".to_owned())?;
    }
    for extra in extras {
        projected_body = projected_body
            .checked_add(package_file_size(&fat_display_name(&extra.name)?, &extra.data)?)
            .ok_or_else(|| "update package size overflow".to_owned())?;
    }
    let projected_size = UPDATE_HEADER_SIZE
        .checked_add(version.len())
        .and_then(|size| size.checked_add(projected_body))
        .ok_or_else(|| "update package size overflow".to_owned())?;
    if projected_size > MAX_UPDATE_PACKAGE_BYTES {
        return Err("update package exceeds the 32 MiB VFS file limit".to_owned());
    }

    let mut body = Vec::new();
    push_package_file(&mut body, "BOOTX64.EFI", boot)?;
    push_package_file(&mut body, "INIT", init)?;
    push_package_file(&mut body, "VERSION", version.as_bytes())?;
    for extra in extras {
        push_package_file(&mut body, &fat_display_name(&extra.name)?, &extra.data)?;
    }
    let mut package = Vec::new();
    let version_length = u16::try_from(version.len())
        .map_err(|_| "update package version is too long".to_owned())?;
    let file_count = u16::try_from(extras.len() + 3)
        .map_err(|_| "update package contains too many files".to_owned())?;
    let body_length = u32::try_from(body.len())
        .map_err(|_| "update package body exceeds the 32-bit size limit".to_owned())?;
    package.extend_from_slice(b"LIBOSUP1");
    package.extend_from_slice(&version_length.to_le_bytes());
    package.extend_from_slice(&file_count.to_le_bytes());
    package.extend_from_slice(&body_length.to_le_bytes());
    package.extend_from_slice(&[0; 32]);
    package.extend_from_slice(version.as_bytes());
    package.extend_from_slice(&body);
    let checksum = sha256::digest(&package[UPDATE_HEADER_SIZE..]);
    package[16..48].copy_from_slice(&checksum);
    Ok(package)
}

fn package_file_size(name: &str, data: &[u8]) -> ToolResult<usize> {
    if name.is_empty() || name.len() > 12 || data.is_empty() || data.len() > u32::MAX as usize {
        return Err("invalid update package file".to_owned());
    }
    1usize
        .checked_add(name.len())
        .and_then(|size| size.checked_add(4))
        .and_then(|size| size.checked_add(data.len()))
        .ok_or_else(|| "update package size overflow".to_owned())
}

fn push_package_file(body: &mut Vec<u8>, name: &str, data: &[u8]) -> ToolResult<()> {
    if name.is_empty() || name.len() > 12 || data.is_empty() || data.len() > u32::MAX as usize {
        return Err("invalid update package file".to_owned());
    }
    body.push(name.len() as u8);
    body.extend_from_slice(name.as_bytes());
    body.extend_from_slice(&(data.len() as u32).to_le_bytes());
    body.extend_from_slice(data);
    Ok(())
}

fn create_parent(path: &Path) -> ToolResult<()> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("internal error: {} has no parent directory", path.display()))?;
    fs::create_dir_all(parent).map_err(|error| {
        format!(
            "cannot create output directory {}: {error}",
            parent.display()
        )
    })
}

fn write_file(path: &Path, bytes: &[u8]) -> ToolResult<()> {
    fs::write(path, bytes).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

fn validate_inputs(boot: &[u8], init: &[u8], extras: &[ExtraFile]) -> ToolResult<()> {
    if boot.is_empty() {
        return Err("EFI boot image is empty".to_owned());
    }
    if init.is_empty() {
        return Err("init ELF is empty".to_owned());
    }
    if boot.len() > u32::MAX as usize {
        return Err("EFI boot image exceeds the 32-bit file size limit".to_owned());
    }
    if init.len() > u32::MAX as usize {
        return Err("init ELF exceeds the 32-bit file size limit".to_owned());
    }
    require(
        extras.len() <= 34,
        "at most 34 boot files are supported",
    )?;
    for (index, extra) in extras.iter().enumerate() {
        require(!extra.data.is_empty(), "extra boot file is empty")?;
        require(
            !extras[..index]
                .iter()
                .any(|previous| previous.name == extra.name),
            "duplicate extra boot file name",
        )?;
    }

    let mut needed = clusters_for(boot.len())?
        .checked_add(clusters_for(init.len())?)
        .ok_or_else(|| "combined input size overflows the cluster count".to_owned())?;
    for extra in extras {
        needed = needed
            .checked_add(clusters_for(extra.data.len())?)
            .ok_or_else(|| "combined input size overflows the cluster count".to_owned())?;
    }
    if needed > (FAT_DATA_CLUSTERS - FAT_DIRECTORY_CLUSTERS) as u32 {
        return Err(format!(
            "inputs need {needed} data clusters, but the 64 MiB FAT32 ESP has only {} available",
            FAT_DATA_CLUSTERS - FAT_DIRECTORY_CLUSTERS
        ));
    }
    Ok(())
}

fn clusters_for(size: usize) -> ToolResult<u32> {
    let clusters = size
        .checked_add(FAT_CLUSTER_BYTES - 1)
        .ok_or_else(|| "input size is too large".to_owned())?
        / FAT_CLUSTER_BYTES;
    u32::try_from(clusters).map_err(|_| "input needs too many FAT clusters".to_owned())
}

#[cfg(test)]
fn build_fat_image(boot: &[u8], init: &[u8]) -> ToolResult<Vec<u8>> {
    build_fat_image_with_extras(boot, init, &[])
}

fn build_fat_image_with_extras(
    boot: &[u8],
    init: &[u8],
    extras: &[ExtraFile],
) -> ToolResult<Vec<u8>> {
    validate_inputs(boot, init, extras)?;
    require(
        PARTITION_BYTES >= FAT_DATA_START_SECTOR * SECTOR_SIZE,
        "FAT data area lies outside the partition",
    )?;
    require(
        FAT_DATA_CLUSTERS >= 65_525 && FAT_DATA_CLUSTERS < 0x0FFF_FFF5,
        "computed FAT cluster count is outside the FAT32 range",
    )?;
    require(
        (FAT_DATA_CLUSTERS + 2) * 4 <= FAT_FAT_SECTORS * SECTOR_SIZE,
        "FAT is too small for its data clusters",
    )?;
    require(
        extras.len() + 3 <= FAT_LIBOS_DIRECTORY_CLUSTERS * 16,
        "LIBOS directory does not fit in its FAT clusters",
    )?;

    let boot_clusters = clusters_for(boot.len())?;
    let init_clusters = clusters_for(init.len())?;
    let mut next_cluster = FAT_FIRST_FILE_CLUSTER;
    let boot_start = next_cluster;
    next_cluster += boot_clusters;
    let init_start = next_cluster;
    next_cluster += init_clusters;
    require(
        next_cluster <= FAT_DATA_CLUSTERS as u32 + 2,
        "files do not fit in the FAT32 data area",
    )?;

    let mut disk = vec![0_u8; DISK_SECTORS as usize * SECTOR_SIZE];
    let partition_offset = PARTITION_LBA as usize * SECTOR_SIZE;
    let (mbr_area, partition) = disk.split_at_mut(partition_offset);
    require(
        partition.len() == PARTITION_BYTES,
        "internal error: incorrect partition buffer length",
    )?;

    build_mbr(&mut mbr_area[..SECTOR_SIZE]);
    build_bpb(&mut partition[..SECTOR_SIZE], PARTITION_LBA);

    let fat_offset = FAT_RESERVED_SECTORS * SECTOR_SIZE;
    let data_offset = FAT_DATA_START_SECTOR * SECTOR_SIZE;
    require(
        data_offset <= partition.len(),
        "internal error: invalid FAT layout offsets",
    )?;

    for copy in 0..FAT_COPIES {
        let base = fat_offset + copy * FAT_FAT_SECTORS * SECTOR_SIZE;
        write_fat_entry(partition, base, 0, 0x0FFF_FFF8)?;
        write_fat_entry(partition, base, 1, 0x0FFF_FFFF)?;
        for cluster in FAT_ROOT_CLUSTER..=FAT_BOOT_CLUSTER {
            write_fat_entry(partition, base, cluster as usize, 0x0FFF_FFFF)?;
        }
        for cluster in FAT_LIBOS_CLUSTER..FAT_LIBOS_CLUSTER + FAT_LIBOS_DIRECTORY_CLUSTERS as u32 {
            let value = if cluster + 1 == FAT_LIBOS_CLUSTER + FAT_LIBOS_DIRECTORY_CLUSTERS as u32 {
                0x0FFF_FFFF
            } else {
                cluster + 1
            };
            write_fat_entry(partition, base, cluster as usize, value)?;
        }
    }

    write_file_chain(
        partition,
        fat_offset,
        data_offset,
        boot_start,
        boot,
        FAT_CLUSTER_BYTES,
        FAT_DATA_CLUSTERS,
    )?;
    write_file_chain(
        partition,
        fat_offset,
        data_offset,
        init_start,
        init,
        FAT_CLUSTER_BYTES,
        FAT_DATA_CLUSTERS,
    )?;
    for extra in extras {
        write_file_chain(
            partition,
            fat_offset,
            data_offset,
            next_cluster,
            &extra.data,
            FAT_CLUSTER_BYTES,
            FAT_DATA_CLUSTERS,
        )?;
        next_cluster += clusters_for(extra.data.len())?;
    }

    write_fsinfo(partition, next_cluster)?;
    backup_reserved_sectors(partition)?;

    let mut root = vec![0_u8; FAT_CLUSTER_BYTES];
    let mut efi_dir = vec![0_u8; FAT_CLUSTER_BYTES];
    let mut boot_dir = vec![0_u8; FAT_CLUSTER_BYTES];
    let mut libos_dir = vec![0_u8; FAT_LIBOS_DIRECTORY_CLUSTERS * FAT_CLUSTER_BYTES];

    put_entry(&mut root, 0, fat_entry(*b"LIBRARYOS  ", 0x08, 0, 0));
    put_entry(&mut root, 32, fat_entry(*b".          ", 0x10, FAT_ROOT_CLUSTER, 0));
    put_entry(&mut root, 64, fat_entry(*b"..         ", 0x10, 0, 0));
    put_entry(&mut root, 96, fat_entry(*b"EFI        ", 0x10, FAT_EFI_CLUSTER, 0));
    put_entry(&mut root, 128, fat_entry(*b"LIBOS      ", 0x10, FAT_LIBOS_CLUSTER, 0));

    put_entry(&mut efi_dir, 0, fat_entry(*b".          ", 0x10, FAT_EFI_CLUSTER, 0));
    put_entry(&mut efi_dir, 32, fat_entry(*b"..         ", 0x10, FAT_ROOT_CLUSTER, 0));
    put_entry(&mut efi_dir, 64, fat_entry(*b"BOOT       ", 0x10, FAT_BOOT_CLUSTER, 0));

    put_entry(&mut boot_dir, 0, fat_entry(*b".          ", 0x10, FAT_BOOT_CLUSTER, 0));
    put_entry(&mut boot_dir, 32, fat_entry(*b"..         ", 0x10, FAT_EFI_CLUSTER, 0));
    put_entry(
        &mut boot_dir,
        64,
        fat_entry(*b"BOOTX64 EFI", 0x20, boot_start, boot.len() as u32),
    );

    put_entry(&mut libos_dir, 0, fat_entry(*b".          ", 0x10, FAT_LIBOS_CLUSTER, 0));
    put_entry(&mut libos_dir, 32, fat_entry(*b"..         ", 0x10, FAT_ROOT_CLUSTER, 0));
    put_entry(
        &mut libos_dir,
        64,
        fat_entry(*b"INIT       ", 0x20, init_start, init.len() as u32),
    );
    let mut extra_entry_offset = 96;
    let mut extra_cluster = init_start + init_clusters as u32;
    for extra in extras {
        put_entry(
            &mut libos_dir,
            extra_entry_offset,
            fat_entry(
                extra.name,
                0x20,
                extra_cluster,
                extra.data.len() as u32,
            ),
        );
        extra_entry_offset += 32;
        extra_cluster += clusters_for(extra.data.len())?;
    }
    require(
        extra_entry_offset <= libos_dir.len(),
        "LIBOS directory does not fit in its FAT cluster",
    )?;

    write_cluster(partition, data_offset, FAT_ROOT_CLUSTER, &root, FAT_CLUSTER_BYTES)?;
    write_cluster(partition, data_offset, FAT_EFI_CLUSTER, &efi_dir, FAT_CLUSTER_BYTES)?;
    write_cluster(partition, data_offset, FAT_BOOT_CLUSTER, &boot_dir, FAT_CLUSTER_BYTES)?;
    for index in 0..FAT_LIBOS_DIRECTORY_CLUSTERS {
        let begin = index * FAT_CLUSTER_BYTES;
        let end = begin + FAT_CLUSTER_BYTES;
        write_cluster(
            partition,
            data_offset,
            FAT_LIBOS_CLUSTER + index as u32,
            &libos_dir[begin..end],
            FAT_CLUSTER_BYTES,
        )?;
    }

    require(
        mbr_area[510..512] == [0x55, 0xAA],
        "internal error: missing MBR signature",
    )?;
    require(
        partition[510..512] == [0x55, 0xAA],
        "internal error: missing FAT boot-sector signature",
    )?;
    require(
        read_le_u16(&partition[11..13]) as usize == SECTOR_SIZE
            && partition[13] as usize == FAT_SECTORS_PER_CLUSTER
            && read_le_u16(&partition[14..16]) as usize == FAT_RESERVED_SECTORS
            && partition[16] as usize == FAT_COPIES
            && read_le_u16(&partition[17..19]) == 0
            && read_le_u16(&partition[22..24]) == 0
            && read_le_u32(&partition[36..40]) as usize == FAT_FAT_SECTORS
            && read_le_u32(&partition[44..48]) == FAT_ROOT_CLUSTER
            && read_le_u16(&partition[48..50]) as usize == FAT_FSINFO_SECTOR
            && read_le_u16(&partition[50..52]) as usize == FAT_BACKUP_SECTOR
            && read_le_u32(&partition[32..36]) == PARTITION_SECTORS as u32,
        "internal error: generated FAT BPB is inconsistent",
    )?;

    Ok(disk)
}

fn build_iso_esp_image(boot: &[u8], init: &[u8], extras: &[ExtraFile]) -> ToolResult<Vec<u8>> {
    const TOTAL_SECTORS: usize = 16 * 1024 * 1024 / SECTOR_SIZE;
    const FAT_SECTORS: usize = 128;
    const ROOT_ENTRIES: usize = 512;
    const ROOT_SECTORS: usize = ROOT_ENTRIES * 32 / SECTOR_SIZE;
    const RESERVED_SECTORS: usize = 1;
    const DATA_START: usize = RESERVED_SECTORS + FAT_COPIES * FAT_SECTORS + ROOT_SECTORS;
    const DATA_CLUSTERS: usize = TOTAL_SECTORS - DATA_START;

    validate_inputs(boot, init, extras)?;
    require(
        DATA_CLUSTERS >= 4085 && DATA_CLUSTERS < 65_525,
        "computed ESP cluster count is outside the FAT16 range",
    )?;
    require(
        (DATA_CLUSTERS + 2) * 2 <= FAT_SECTORS * SECTOR_SIZE,
        "ESP FAT is too small for its data clusters",
    )?;

    let sector_clusters = |size: usize| -> ToolResult<u32> {
        size.checked_add(SECTOR_SIZE - 1)
            .ok_or_else(|| "ESP file size overflows".to_owned())?
            .checked_div(SECTOR_SIZE)
            .ok_or_else(|| "ESP sector size is zero".to_owned())
            .and_then(|clusters| {
                u32::try_from(clusters).map_err(|_| "ESP file needs too many clusters".to_owned())
            })
    };
    let boot_clusters = sector_clusters(boot.len())?;
    let init_clusters = sector_clusters(init.len())?;
    let mut needed = 3_u32
        .checked_add(boot_clusters)
        .and_then(|count| count.checked_add(init_clusters))
        .ok_or_else(|| "ESP input size overflows".to_owned())?;
    for extra in extras {
        needed = needed
            .checked_add(sector_clusters(extra.data.len())?)
            .ok_or_else(|| "ESP input size overflows".to_owned())?;
    }
    require(
        needed < DATA_CLUSTERS as u32,
        "EFI, init, and libraries do not fit in the 16 MiB ISO ESP",
    )?;

    let boot_start = 5_u32;
    let init_start = boot_start + boot_clusters;
    let mut next_cluster = init_start + init_clusters;
    let mut esp = vec![0_u8; TOTAL_SECTORS * SECTOR_SIZE];
    build_iso_bpb(
        &mut esp[..SECTOR_SIZE],
        TOTAL_SECTORS,
        FAT_SECTORS,
        ROOT_ENTRIES,
    );

    let fat_offset = RESERVED_SECTORS * SECTOR_SIZE;
    let root_offset = (RESERVED_SECTORS + FAT_COPIES * FAT_SECTORS) * SECTOR_SIZE;
    let data_offset = DATA_START * SECTOR_SIZE;
    for copy in 0..FAT_COPIES {
        let base = fat_offset + copy * FAT_SECTORS * SECTOR_SIZE;
        write_fat16_entry(&mut esp, base, 0, 0xFFF8)?;
        write_fat16_entry(&mut esp, base, 1, 0xFFFF)?;
        for cluster in 2..5 {
            write_fat16_entry(&mut esp, base, cluster, 0xFFFF)?;
        }
    }

    write_fat16_file_chain(&mut esp, fat_offset, data_offset, boot_start, boot, DATA_CLUSTERS)?;
    write_fat16_file_chain(
        &mut esp,
        fat_offset,
        data_offset,
        init_start,
        init,
        DATA_CLUSTERS,
    )?;
    for extra in extras {
        write_fat16_file_chain(
            &mut esp,
            fat_offset,
            data_offset,
            next_cluster,
            &extra.data,
            DATA_CLUSTERS,
        )?;
        next_cluster += sector_clusters(extra.data.len())?;
    }

    let mut root = vec![0_u8; ROOT_SECTORS * SECTOR_SIZE];
    let mut efi_dir = vec![0_u8; SECTOR_SIZE];
    let mut boot_dir = vec![0_u8; SECTOR_SIZE];
    let mut libos_dir = vec![0_u8; SECTOR_SIZE];
    put_entry(&mut root, 0, fat_entry(*b"LIBRARYOS  ", 0x08, 0, 0));
    put_entry(&mut root, 32, fat_entry(*b"EFI        ", 0x10, 2, 0));
    put_entry(&mut root, 64, fat_entry(*b"LIBOS      ", 0x10, 4, 0));
    put_entry(&mut efi_dir, 0, fat_entry(*b".          ", 0x10, 2, 0));
    put_entry(&mut efi_dir, 32, fat_entry(*b"..         ", 0x10, 0, 0));
    put_entry(&mut efi_dir, 64, fat_entry(*b"BOOT       ", 0x10, 3, 0));
    put_entry(&mut boot_dir, 0, fat_entry(*b".          ", 0x10, 3, 0));
    put_entry(&mut boot_dir, 32, fat_entry(*b"..         ", 0x10, 2, 0));
    put_entry(
        &mut boot_dir,
        64,
        fat_entry(*b"BOOTX64 EFI", 0x20, boot_start, boot.len() as u32),
    );
    put_entry(&mut libos_dir, 0, fat_entry(*b".          ", 0x10, 4, 0));
    put_entry(&mut libos_dir, 32, fat_entry(*b"..         ", 0x10, 0, 0));
    put_entry(
        &mut libos_dir,
        64,
        fat_entry(*b"INIT       ", 0x20, init_start, init.len() as u32),
    );
    let mut extra_entry_offset = 96;
    let mut extra_cluster = init_start + init_clusters;
    for extra in extras {
        put_entry(
            &mut libos_dir,
            extra_entry_offset,
            fat_entry(
                extra.name,
                0x20,
                extra_cluster,
                extra.data.len() as u32,
            ),
        );
        extra_entry_offset += 32;
        extra_cluster += sector_clusters(extra.data.len())?;
    }
    require(
        extra_entry_offset <= libos_dir.len(),
        "LIBOS directory does not fit in its ESP cluster",
    )?;

    esp[root_offset..root_offset + root.len()].copy_from_slice(&root);
    write_cluster(&mut esp, data_offset, 2, &efi_dir, SECTOR_SIZE)?;
    write_cluster(&mut esp, data_offset, 3, &boot_dir, SECTOR_SIZE)?;
    write_cluster(&mut esp, data_offset, 4, &libos_dir, SECTOR_SIZE)?;

    require(
        esp[510..512] == [0x55, 0xAA]
            && read_le_u16(&esp[11..13]) as usize == SECTOR_SIZE
            && esp[13] as usize == 1
            && read_le_u16(&esp[22..24]) as usize == FAT_SECTORS
            && read_le_u32(&esp[32..36]) as usize == TOTAL_SECTORS,
        "internal error: generated ESP BPB is inconsistent",
    )?;
    Ok(esp)
}

fn write_fsinfo(volume: &mut [u8], next_free_cluster: u32) -> ToolResult<()> {
    let sector = volume
        .get_mut(FAT_FSINFO_SECTOR * SECTOR_SIZE..(FAT_FSINFO_SECTOR + 1) * SECTOR_SIZE)
        .ok_or_else(|| "internal error: FSInfo sector is out of bounds".to_owned())?;
    sector.fill(0);
    put_le_u32(&mut sector[0..4], 0x4161_5252);
    put_le_u32(&mut sector[484..488], 0x6141_7272);
    let allocated = (FAT_DIRECTORY_CLUSTERS as u32)
        .checked_add(next_free_cluster - FAT_FIRST_FILE_CLUSTER)
        .ok_or_else(|| "FSInfo free-cluster count overflows".to_owned())?;
    let free = (FAT_DATA_CLUSTERS as u32)
        .checked_sub(allocated)
        .ok_or_else(|| "FSInfo allocated-cluster count is invalid".to_owned())?;
    put_le_u32(&mut sector[488..492], free);
    put_le_u32(&mut sector[492..496], next_free_cluster);
    put_le_u32(&mut sector[508..512], 0xAA55_0000);
    Ok(())
}

fn backup_reserved_sectors(volume: &mut [u8]) -> ToolResult<()> {
    let mut boot_sector = [0_u8; SECTOR_SIZE];
    let mut fsinfo_sector = [0_u8; SECTOR_SIZE];
    boot_sector.copy_from_slice(
        volume
            .get(..SECTOR_SIZE)
            .ok_or_else(|| "internal error: FAT boot sector is out of bounds".to_owned())?,
    );
    fsinfo_sector.copy_from_slice(
        volume
            .get(FAT_FSINFO_SECTOR * SECTOR_SIZE..(FAT_FSINFO_SECTOR + 1) * SECTOR_SIZE)
            .ok_or_else(|| "internal error: FSInfo sector is out of bounds".to_owned())?,
    );
    let backup_boot = FAT_BACKUP_SECTOR * SECTOR_SIZE..(FAT_BACKUP_SECTOR + 1) * SECTOR_SIZE;
    let backup_fsinfo = FAT_BACKUP_FSINFO_SECTOR * SECTOR_SIZE
        ..(FAT_BACKUP_FSINFO_SECTOR + 1) * SECTOR_SIZE;
    volume
        .get_mut(backup_boot)
        .ok_or_else(|| "internal error: backup boot sector is out of bounds".to_owned())?
        .copy_from_slice(&boot_sector);
    volume
        .get_mut(backup_fsinfo)
        .ok_or_else(|| "internal error: backup FSInfo sector is out of bounds".to_owned())?
        .copy_from_slice(&fsinfo_sector);
    Ok(())
}

fn build_mbr(mbr: &mut [u8]) {
    require(mbr.len() == SECTOR_SIZE, "internal error: MBR sector size").unwrap();
    let entry = &mut mbr[446..462];
    entry[0] = 0x80;
    entry[1..4].copy_from_slice(&lba_to_chs(PARTITION_LBA));
    entry[4] = 0xEF;
    entry[5..8].copy_from_slice(&lba_to_chs(DISK_SECTORS - 1));
    put_le_u32(&mut entry[8..12], PARTITION_LBA);
    put_le_u32(&mut entry[12..16], PARTITION_SECTORS);
    mbr[510] = 0x55;
    mbr[511] = 0xAA;
}

fn build_bpb(boot_sector: &mut [u8], hidden_lba: u32) {
    require(
        boot_sector.len() == SECTOR_SIZE,
        "internal error: FAT boot-sector size",
    )
    .unwrap();
    boot_sector.fill(0);
    boot_sector[0..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
    boot_sector[3..11].copy_from_slice(b"LIBRARY ");
    put_le_u16(&mut boot_sector[11..13], SECTOR_SIZE as u16);
    boot_sector[13] = FAT_SECTORS_PER_CLUSTER as u8;
    put_le_u16(&mut boot_sector[14..16], FAT_RESERVED_SECTORS as u16);
    boot_sector[16] = FAT_COPIES as u8;
    put_le_u16(&mut boot_sector[17..19], 0);
    put_le_u16(&mut boot_sector[19..21], 0);
    boot_sector[21] = 0xF8;
    put_le_u16(&mut boot_sector[22..24], 0);
    put_le_u16(&mut boot_sector[24..26], 63);
    put_le_u16(&mut boot_sector[26..28], 255);
    put_le_u32(&mut boot_sector[28..32], hidden_lba);
    put_le_u32(&mut boot_sector[32..36], PARTITION_SECTORS as u32);

    put_le_u32(&mut boot_sector[36..40], FAT_FAT_SECTORS as u32);
    put_le_u16(&mut boot_sector[40..42], 0);
    put_le_u16(&mut boot_sector[42..44], 0);
    put_le_u32(&mut boot_sector[44..48], FAT_ROOT_CLUSTER);
    put_le_u16(&mut boot_sector[48..50], FAT_FSINFO_SECTOR as u16);
    put_le_u16(&mut boot_sector[50..52], FAT_BACKUP_SECTOR as u16);
    boot_sector[64] = 0x80;
    boot_sector[66] = 0x29;
    put_le_u32(&mut boot_sector[67..71], 0x4C49_4252);
    boot_sector[71..82].copy_from_slice(b"LIBRARYOS  ");
    boot_sector[82..90].copy_from_slice(b"FAT32   ");
    boot_sector[510] = 0x55;
    boot_sector[511] = 0xAA;
}

fn build_iso_bpb(
    boot_sector: &mut [u8],
    total_sectors: usize,
    fat_sectors: usize,
    root_entries: usize,
) {
    require(
        boot_sector.len() == SECTOR_SIZE,
        "internal error: ESP boot-sector size",
    )
    .unwrap();
    boot_sector[0..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
    boot_sector[3..11].copy_from_slice(b"LIBRARY ");
    put_le_u16(&mut boot_sector[11..13], SECTOR_SIZE as u16);
    boot_sector[13] = 1;
    put_le_u16(&mut boot_sector[14..16], 1);
    boot_sector[16] = FAT_COPIES as u8;
    put_le_u16(&mut boot_sector[17..19], root_entries as u16);
    boot_sector[21] = 0xF8;
    put_le_u16(&mut boot_sector[22..24], fat_sectors as u16);
    put_le_u16(&mut boot_sector[24..26], 63);
    put_le_u16(&mut boot_sector[26..28], 255);
    put_le_u32(&mut boot_sector[32..36], total_sectors as u32);
    boot_sector[36] = 0x80;
    boot_sector[38] = 0x29;
    put_le_u32(&mut boot_sector[39..43], 0x4C49_4252);
    boot_sector[43..54].copy_from_slice(b"LIBRARYOS  ");
    boot_sector[54..62].copy_from_slice(b"FAT16   ");
    boot_sector[510] = 0x55;
    boot_sector[511] = 0xAA;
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

fn fat_entry(name: [u8; 11], attributes: u8, cluster: u32, size: u32) -> [u8; 32] {
    let mut entry = [0_u8; 32];
    entry[0..11].copy_from_slice(&name);
    entry[11] = attributes;
    put_le_u16(&mut entry[14..16], 0);
    put_dos_date(&mut entry[16..18]);
    put_dos_date(&mut entry[18..20]);
    put_le_u16(&mut entry[20..22], 0);
    put_le_u16(&mut entry[22..24], 0);
    put_dos_date(&mut entry[24..26]);
    put_le_u16(&mut entry[20..22], (cluster >> 16) as u16);
    put_le_u16(&mut entry[26..28], cluster as u16);
    put_le_u32(&mut entry[28..32], size);
    entry
}

fn put_dos_date(bytes: &mut [u8]) {
    // 2026-01-01, represented as ((year - 1980) << 9) | (month << 5) | day.
    put_le_u16(bytes, ((2026 - 1980) << 9) | (1 << 5) | 1);
}

fn put_entry(buffer: &mut [u8], offset: usize, entry: [u8; 32]) {
    buffer[offset..offset + entry.len()].copy_from_slice(&entry);
}

fn write_fat_chain_entry(
    partition: &mut [u8],
    fat_offset: usize,
    cluster: u32,
    value: u32,
) -> ToolResult<()> {
    for copy in 0..FAT_COPIES {
        write_fat_entry(
            partition,
            fat_offset + copy * FAT_FAT_SECTORS * SECTOR_SIZE,
            cluster as usize,
            value,
        )?;
    }
    Ok(())
}

fn write_fat_entry(
    partition: &mut [u8],
    fat_base: usize,
    index: usize,
    value: u32,
) -> ToolResult<()> {
    let offset = fat_base
        .checked_add(
            index
                .checked_mul(4)
                .ok_or_else(|| "FAT index overflow".to_owned())?,
        )
        .ok_or_else(|| "FAT offset overflow".to_owned())?;
    let end = offset
        .checked_add(4)
        .ok_or_else(|| "FAT entry offset overflow".to_owned())?;
    let bytes = partition
        .get_mut(offset..end)
        .ok_or_else(|| format!("internal error: FAT entry {index} is out of bounds"))?;
    bytes.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn write_fat16_entry(
    volume: &mut [u8],
    fat_base: usize,
    cluster: u32,
    value: u16,
) -> ToolResult<()> {
    let offset = fat_base
        .checked_add(
            (cluster as usize)
                .checked_mul(2)
                .ok_or_else(|| "FAT16 index overflow".to_owned())?,
        )
        .ok_or_else(|| "FAT16 offset overflow".to_owned())?;
    let end = offset
        .checked_add(2)
        .ok_or_else(|| "FAT16 entry offset overflow".to_owned())?;
    let bytes = volume
        .get_mut(offset..end)
        .ok_or_else(|| format!("internal error: FAT16 entry {cluster} is out of bounds"))?;
    bytes.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn write_file_chain(
    partition: &mut [u8],
    fat_offset: usize,
    data_offset: usize,
    start_cluster: u32,
    bytes: &[u8],
    cluster_bytes: usize,
    data_clusters: usize,
) -> ToolResult<()> {
    let clusters = bytes
        .len()
        .checked_add(cluster_bytes - 1)
        .ok_or_else(|| "input size is too large".to_owned())?
        / cluster_bytes;
    require(
        clusters > 0,
        "internal error: empty file passed to FAT writer",
    )?;
    for index in 0..clusters {
        let cluster = start_cluster + index as u32;
        require(
            cluster >= 2 && (cluster as usize) < data_clusters + 2,
            "internal error: allocated FAT cluster is out of range",
        )?;
        let value = if index + 1 == clusters {
            0x0FFF_FFFF
        } else {
            cluster + 1
        };
        write_fat_chain_entry(partition, fat_offset, cluster, value)?;

        let begin = index * cluster_bytes;
        let end = (begin + cluster_bytes).min(bytes.len());
        write_cluster(
            partition,
            data_offset,
            cluster,
            &bytes[begin..end],
            cluster_bytes,
        )?;
    }
    Ok(())
}

fn write_fat16_file_chain(
    volume: &mut [u8],
    fat_offset: usize,
    data_offset: usize,
    start_cluster: u32,
    bytes: &[u8],
    data_clusters: usize,
) -> ToolResult<()> {
    let clusters = bytes
        .len()
        .checked_add(SECTOR_SIZE - 1)
        .ok_or_else(|| "input size is too large".to_owned())?
        / SECTOR_SIZE;
    require(
        clusters > 0,
        "internal error: empty file passed to FAT16 writer",
    )?;
    for index in 0..clusters {
        let cluster = start_cluster + index as u32;
        require(
            cluster >= 2 && (cluster as usize) < data_clusters + 2,
            "internal error: allocated FAT16 cluster is out of range",
        )?;
        let value = if index + 1 == clusters {
            0xFFFF
        } else {
            (cluster + 1) as u16
        };
        for copy in 0..FAT_COPIES {
            write_fat16_entry(
                volume,
                fat_offset + copy * 128 * SECTOR_SIZE,
                cluster,
                value,
            )?;
        }
        let begin = index * SECTOR_SIZE;
        let end = (begin + SECTOR_SIZE).min(bytes.len());
        write_cluster(volume, data_offset, cluster, &bytes[begin..end], SECTOR_SIZE)?;
    }
    Ok(())
}

fn write_cluster(
    partition: &mut [u8],
    data_offset: usize,
    cluster: u32,
    bytes: &[u8],
    cluster_bytes: usize,
) -> ToolResult<()> {
    require(
        cluster >= 2 && bytes.len() <= cluster_bytes,
        "internal error: invalid FAT cluster write",
    )?;
    let relative = (cluster as usize - 2) * cluster_bytes;
    let offset = data_offset
        .checked_add(relative)
        .ok_or_else(|| "FAT cluster offset overflow".to_owned())?;
    let end = offset
        .checked_add(bytes.len())
        .ok_or_else(|| "FAT cluster end overflow".to_owned())?;
    let destination = partition
        .get_mut(offset..end)
        .ok_or_else(|| format!("internal error: FAT cluster {cluster} is out of bounds"))?;
    destination.copy_from_slice(bytes);
    Ok(())
}

#[cfg(test)]
fn build_iso(boot: &[u8], init: &[u8]) -> ToolResult<Vec<u8>> {
    let disk = build_fat_image_with_extras(boot, init, &[])?;
    build_iso_with_extras(boot, init, &[], &disk)
}

fn build_iso_with_extras(
    boot: &[u8],
    init: &[u8],
    extras: &[ExtraFile],
    disk: &[u8],
) -> ToolResult<Vec<u8>> {
    validate_inputs(boot, init, extras)?;
    require(!disk.is_empty(), "embedded disk image is empty")?;
    require(
        disk.len() <= u32::MAX as usize,
        "embedded disk image exceeds the 32-bit size limit",
    )?;
    let esp = build_iso_esp_image(boot, init, extras)?;
    let esp_sectors = ceil_div_iso(esp.len())?;
    let boot_image_sectors = ceil_div_el_torito(esp.len())?;
    let boot_lba = ISO_ESP_LBA
        .checked_add(esp_sectors)
        .ok_or_else(|| "ISO ESP image extent overflows".to_owned())?;
    let boot_sectors = ceil_div_iso(boot.len())?;
    let init_sectors = ceil_div_iso(init.len())?;
    let init_lba = boot_lba
        .checked_add(boot_sectors)
        .ok_or_else(|| "ISO EFI file extent overflows".to_owned())?;
    let mut next_lba = init_lba
        .checked_add(init_sectors)
        .ok_or_else(|| "ISO init file extent overflows".to_owned())?;
    let mut extra_extents = Vec::new();
    for extra in extras {
        let sectors = ceil_div_iso(extra.data.len())?;
        let extent = IsoExtent { lba: next_lba };
        next_lba = next_lba
            .checked_add(sectors)
            .ok_or_else(|| "ISO extra file extent overflows".to_owned())?;
        extra_extents.push(extent);
    }
    let disk_sectors = ceil_div_iso(disk.len())?;
    let disk_lba = next_lba;
    let total_sectors = disk_lba
        .checked_add(disk_sectors)
        .ok_or_else(|| "ISO embedded disk image extent overflows".to_owned())?;
    let volume_bytes = (total_sectors as usize)
        .checked_mul(ISO_SECTOR_SIZE)
        .ok_or_else(|| "ISO volume byte size overflows".to_owned())?;

    let mut iso = vec![0_u8; volume_bytes];
    let root_record = iso_directory_record(&[0], ISO_ROOT_LBA, ISO_SECTOR_SIZE as u32, 0x02);
    let root_dot = root_record.clone();
    let root_dotdot = iso_directory_record(&[1], ISO_ROOT_LBA, ISO_SECTOR_SIZE as u32, 0x02);
    let efi_record = iso_directory_record(b"EFI", ISO_EFI_LBA, ISO_SECTOR_SIZE as u32, 0x02);
    let efi_dot = iso_directory_record(&[0], ISO_EFI_LBA, ISO_SECTOR_SIZE as u32, 0x02);
    let efi_dotdot = iso_directory_record(&[1], ISO_ROOT_LBA, ISO_SECTOR_SIZE as u32, 0x02);
    let libos_record = iso_directory_record(b"LIBOS", ISO_LIBOS_LBA, ISO_SECTOR_SIZE as u32, 0x02);
    let libos_dot = iso_directory_record(&[0], ISO_LIBOS_LBA, ISO_SECTOR_SIZE as u32, 0x02);
    let libos_dotdot = iso_directory_record(&[1], ISO_ROOT_LBA, ISO_SECTOR_SIZE as u32, 0x02);
    let boot_dir_record =
        iso_directory_record(b"BOOT", ISO_BOOT_DIR_LBA, ISO_SECTOR_SIZE as u32, 0x02);
    let boot_dot = iso_directory_record(&[0], ISO_BOOT_DIR_LBA, ISO_SECTOR_SIZE as u32, 0x02);
    let boot_dotdot = iso_directory_record(&[1], ISO_EFI_LBA, ISO_SECTOR_SIZE as u32, 0x02);
    let boot_file_record = iso_directory_record(b"BOOTX64.EFI;1", boot_lba, boot.len() as u32, 0);
    let init_file_record = iso_directory_record(b"INIT;1", init_lba, init.len() as u32, 0);
    let esp_record = iso_directory_record(b"ESP.IMG;1", ISO_ESP_LBA, esp.len() as u32, 0);
    let disk_record = iso_directory_record(b"LIBRARYOS.IMG;1", disk_lba, disk.len() as u32, 0);

    write_pvd(
        &mut iso,
        total_sectors,
        &root_record,
        ISO_L_PATH_LBA,
        ISO_M_PATH_LBA,
    )?;
    write_boot_record(&mut iso, ISO_CATALOG_LBA)?;
    write_iso_terminator(&mut iso)?;

    let little_path = build_path_table(false)?;
    let big_path = build_path_table(true)?;
    require(
        little_path.len() == big_path.len() && little_path.len() <= ISO_SECTOR_SIZE,
        "internal error: invalid ISO path-table size",
    )?;
    write_iso_sector(&mut iso, ISO_L_PATH_LBA, &little_path)?;
    write_iso_sector(&mut iso, ISO_M_PATH_LBA, &big_path)?;

    let mut libos_records = vec![libos_dot, libos_dotdot, init_file_record];
    for (extra, extent) in extras.iter().zip(&extra_extents) {
        let mut iso_name = fat_display_name(&extra.name)?.into_bytes();
        iso_name.extend_from_slice(b";1");
        libos_records.push(iso_directory_record(
            &iso_name,
            extent.lba,
            extra.data.len() as u32,
            0,
        ));
    }

    write_directory_sector(
        &mut iso,
        ISO_ROOT_LBA,
        &[
            root_dot,
            root_dotdot,
            efi_record,
            libos_record,
            esp_record,
            disk_record,
        ],
    )?;
    write_directory_sector(
        &mut iso,
        ISO_EFI_LBA,
        &[efi_dot, efi_dotdot, boot_dir_record],
    )?;
    write_directory_sector(
        &mut iso,
        ISO_BOOT_DIR_LBA,
        &[boot_dot, boot_dotdot, boot_file_record],
    )?;
    write_directory_sector(&mut iso, ISO_LIBOS_LBA, &libos_records)?;

    let catalog = build_boot_catalog(ISO_ESP_LBA, boot_image_sectors)?;
    write_iso_sector(&mut iso, ISO_CATALOG_LBA, &catalog)?;
    write_iso_sectors(&mut iso, ISO_ESP_LBA, &esp)?;
    write_iso_sectors(&mut iso, boot_lba, boot)?;
    write_iso_sectors(&mut iso, init_lba, init)?;
    for (extra, extent) in extras.iter().zip(&extra_extents) {
        write_iso_sectors(&mut iso, extent.lba, &extra.data)?;
    }
    write_iso_sectors(&mut iso, disk_lba, disk)?;

    require(
        iso.len() == volume_bytes && total_sectors > ISO_CATALOG_LBA as u32,
        "internal error: generated ISO size is inconsistent",
    )?;
    require(
        iso[ISO_PVD_LBA as usize * ISO_SECTOR_SIZE] == 1
            && &iso[ISO_PVD_LBA as usize * ISO_SECTOR_SIZE + 1
                ..ISO_PVD_LBA as usize * ISO_SECTOR_SIZE + 6]
                == b"CD001"
            && iso[ISO_TERMINATOR_LBA as usize * ISO_SECTOR_SIZE] == 255,
        "internal error: generated ISO descriptors are invalid",
    )?;
    let catalog_offset = ISO_CATALOG_LBA as usize * ISO_SECTOR_SIZE;
    require(
        catalog_checksum(&iso[catalog_offset..catalog_offset + 32]) == 0,
        "internal error: El Torito catalog checksum is invalid",
    )?;

    Ok(iso)
}

fn ceil_div_iso(size: usize) -> ToolResult<u32> {
    let sectors = size
        .checked_add(ISO_SECTOR_SIZE - 1)
        .ok_or_else(|| "ISO input size overflows".to_owned())?
        / ISO_SECTOR_SIZE;
    u32::try_from(sectors).map_err(|_| "ISO input is too large".to_owned())
}

fn ceil_div_el_torito(size: usize) -> ToolResult<u32> {
    let sector_size = 512;
    let sectors = size
        .checked_add(sector_size - 1)
        .ok_or_else(|| "EFI boot image size overflows".to_owned())?
        / sector_size;
    u32::try_from(sectors).map_err(|_| "EFI boot image is too large".to_owned())
}

fn write_pvd(
    iso: &mut [u8],
    total_sectors: u32,
    root_record: &[u8],
    l_path_lba: u32,
    m_path_lba: u32,
) -> ToolResult<()> {
    let sector = iso_sector_mut(iso, ISO_PVD_LBA)?;
    sector[0] = 1;
    sector[1..6].copy_from_slice(b"CD001");
    sector[6] = 1;
    write_ascii_field(&mut sector[8..40], "LIBRARYOS")?;
    write_ascii_field(&mut sector[40..72], "LIBRARYOS")?;
    put_both_u32(&mut sector[80..88], total_sectors);
    put_both_u16(&mut sector[120..124], 1);
    put_both_u16(&mut sector[124..128], 1);
    put_both_u16(&mut sector[128..132], ISO_SECTOR_SIZE as u16);

    let path_size = build_path_table(false)?.len() as u32;
    put_both_u32(&mut sector[132..140], path_size);
    put_le_u32(&mut sector[140..144], l_path_lba);
    put_le_u32(&mut sector[144..148], 0);
    put_be_u32(&mut sector[148..152], m_path_lba);
    put_be_u32(&mut sector[152..156], 0);
    require(
        root_record.len() == 34,
        "internal error: ISO root directory record has the wrong size",
    )?;
    sector[156..190].copy_from_slice(root_record);
    write_ascii_field(&mut sector[190..318], "LIBRARYOS")?;
    write_ascii_field(&mut sector[318..446], "LIBRARYOS")?;
    write_ascii_field(&mut sector[446..574], "LIBRARYOS")?;
    write_ascii_field(&mut sector[574..702], "LIBRARYOS")?;
    write_ascii_field(&mut sector[702..740], "")?;
    write_ascii_field(&mut sector[740..776], "")?;
    write_ascii_field(&mut sector[776..813], "")?;
    write_iso_date(&mut sector[813..830])?;
    write_iso_date(&mut sector[830..847])?;
    write_iso_date(&mut sector[847..864])?;
    write_iso_date(&mut sector[864..881])?;
    sector[881] = 1;
    Ok(())
}

fn write_boot_record(iso: &mut [u8], catalog_lba: u32) -> ToolResult<()> {
    let sector = iso_sector_mut(iso, ISO_BOOT_RECORD_LBA)?;
    sector[0] = 0;
    sector[1..6].copy_from_slice(b"CD001");
    sector[6] = 1;
    write_ascii_field(&mut sector[7..39], "EL TORITO SPECIFICATION")?;
    write_ascii_field(&mut sector[39..71], &catalog_lba.to_string())?;
    put_le_u32(&mut sector[71..75], catalog_lba);
    Ok(())
}

fn write_iso_terminator(iso: &mut [u8]) -> ToolResult<()> {
    let sector = iso_sector_mut(iso, ISO_TERMINATOR_LBA)?;
    sector[0] = 255;
    sector[1..6].copy_from_slice(b"CD001");
    sector[6] = 1;
    Ok(())
}

fn iso_sector_mut(iso: &mut [u8], lba: u32) -> ToolResult<&mut [u8]> {
    let offset = (lba as usize)
        .checked_mul(ISO_SECTOR_SIZE)
        .ok_or_else(|| "ISO sector offset overflows".to_owned())?;
    let end = offset
        .checked_add(ISO_SECTOR_SIZE)
        .ok_or_else(|| "ISO sector end overflows".to_owned())?;
    iso.get_mut(offset..end)
        .ok_or_else(|| format!("internal error: ISO sector {lba} is out of bounds"))
}

fn write_iso_sector(iso: &mut [u8], lba: u32, bytes: &[u8]) -> ToolResult<()> {
    require(
        bytes.len() <= ISO_SECTOR_SIZE,
        "internal error: data does not fit in an ISO sector",
    )?;
    let sector = iso_sector_mut(iso, lba)?;
    sector[..bytes.len()].copy_from_slice(bytes);
    sector[bytes.len()..].fill(0);
    Ok(())
}

fn write_iso_sectors(iso: &mut [u8], lba: u32, bytes: &[u8]) -> ToolResult<()> {
    let mut written = 0_usize;
    while written < bytes.len() {
        let end = (written + ISO_SECTOR_SIZE).min(bytes.len());
        let sector_lba = lba
            .checked_add((written / ISO_SECTOR_SIZE) as u32)
            .ok_or_else(|| "ISO file LBA overflows".to_owned())?;
        write_iso_sector(iso, sector_lba, &bytes[written..end])?;
        written = end;
    }
    Ok(())
}

fn iso_directory_record(name: &[u8], extent: u32, size: u32, flags: u8) -> Vec<u8> {
    require(
        !name.is_empty() && name.len() <= 255,
        "internal error: invalid ISO name",
    )
    .unwrap();
    let mut record_length = 33 + name.len();
    if record_length % 2 != 0 {
        record_length += 1;
    }
    require(
        record_length <= u8::MAX as usize,
        "internal error: ISO directory record is too long",
    )
    .unwrap();
    let mut record = vec![0_u8; record_length];
    record[0] = record_length as u8;
    put_both_u32(&mut record[2..10], extent);
    put_both_u32(&mut record[10..18], size);
    record[18..25].copy_from_slice(&[126, 1, 1, 0, 0, 0, 0]);
    record[25] = flags;
    put_both_u16(&mut record[28..32], 1);
    record[32] = name.len() as u8;
    record[33..33 + name.len()].copy_from_slice(name);
    record
}

fn write_directory_sector(iso: &mut [u8], lba: u32, records: &[Vec<u8>]) -> ToolResult<()> {
    let total = records.iter().try_fold(0_usize, |sum, record| {
        sum.checked_add(record.len())
            .ok_or_else(|| "ISO directory size overflows".to_owned())
    })?;
    require(
        total <= ISO_SECTOR_SIZE,
        "internal error: ISO directory does not fit in one sector",
    )?;
    let sector = iso_sector_mut(iso, lba)?;
    let mut offset = 0;
    for record in records {
        require(
            record.len() >= 34 && record.len() % 2 == 0 && record[0] as usize == record.len(),
            "internal error: malformed ISO directory record",
        )?;
        sector[offset..offset + record.len()].copy_from_slice(record);
        offset += record.len();
    }
    sector[offset..].fill(0);
    Ok(())
}

fn build_path_table(big_endian: bool) -> ToolResult<Vec<u8>> {
    let mut table = Vec::new();
    append_path_record(&mut table, &[0], ISO_ROOT_LBA, 1, big_endian)?;
    append_path_record(&mut table, b"EFI", ISO_EFI_LBA, 1, big_endian)?;
    append_path_record(&mut table, b"BOOT", ISO_BOOT_DIR_LBA, 2, big_endian)?;
    append_path_record(&mut table, b"LIBOS", ISO_LIBOS_LBA, 1, big_endian)?;
    Ok(table)
}

fn append_path_record(
    table: &mut Vec<u8>,
    name: &[u8],
    extent: u32,
    parent: u16,
    big_endian: bool,
) -> ToolResult<()> {
    require(
        !name.is_empty() && name.len() <= u8::MAX as usize,
        "internal error: invalid ISO path-table name",
    )?;
    let record_length = 8 + name.len() + (name.len() % 2);
    let mut record = vec![0_u8; record_length];
    record[0] = name.len() as u8;
    if big_endian {
        put_be_u32(&mut record[2..6], extent);
        put_be_u16(&mut record[6..8], parent);
    } else {
        put_le_u32(&mut record[2..6], extent);
        put_le_u16(&mut record[6..8], parent);
    }
    record[8..8 + name.len()].copy_from_slice(name);
    table.extend_from_slice(&record);
    Ok(())
}

fn build_boot_catalog(boot_lba: u32, boot_sectors: u32) -> ToolResult<[u8; ISO_SECTOR_SIZE]> {
    let mut catalog = [0_u8; ISO_SECTOR_SIZE];
    let sector_count = u16::try_from(boot_sectors)
        .map_err(|_| "EFI boot image exceeds the El Torito sector count limit".to_owned())?;

    // Validation entry.
    catalog[0] = 0x01;
    catalog[1] = 0xEF;
    catalog[4..28].fill(b' ');
    catalog[4..13].copy_from_slice(b"LIBRARYOS");
    catalog[30] = 0x55;
    catalog[31] = 0xAA;
    let checksum = 0_u32.wrapping_sub(sum_u16_le(&catalog[0..32])) as u16;
    put_le_u16(&mut catalog[28..30], checksum);

    // Initial/default entry: bootable, no emulation, load the EFI image at its ISO LBA.
    catalog[32] = 0x88;
    catalog[33] = 0x00;
    put_le_u16(&mut catalog[34..36], 0);
    catalog[36] = 0;
    catalog[37] = 0;
    put_le_u16(&mut catalog[38..40], sector_count);
    put_le_u32(&mut catalog[40..44], boot_lba);

    // EFI section header followed by one matching section entry.
    catalog[48] = 0x91;
    catalog[49] = 0xEF;
    put_le_u16(&mut catalog[50..52], 1);
    catalog[52..80].fill(b' ');
    catalog[52..61].copy_from_slice(b"LIBRARYOS");
    catalog[80] = 0x88;
    catalog[81] = 0x00;
    put_le_u16(&mut catalog[82..84], 0);
    catalog[84] = 0;
    catalog[85] = 0;
    put_le_u16(&mut catalog[86..88], sector_count);
    put_le_u32(&mut catalog[88..92], boot_lba);

    require(
        catalog_checksum(&catalog[0..32]) == 0
            && catalog[48] == 0x91
            && catalog[49] == 0xEF
            && catalog[80] == 0x88,
        "internal error: invalid El Torito boot catalog",
    )?;
    Ok(catalog)
}

fn catalog_checksum(validation_entry: &[u8]) -> u16 {
    sum_u16_le(validation_entry) as u16
}

fn sum_u16_le(bytes: &[u8]) -> u32 {
    bytes
        .chunks_exact(2)
        .map(|word| u16::from_le_bytes([word[0], word[1]]) as u32)
        .sum()
}

fn write_ascii_field(field: &mut [u8], text: &str) -> ToolResult<()> {
    let bytes = text.as_bytes();
    require(
        bytes.len() <= field.len(),
        "internal error: ISO text field is too long",
    )?;
    field.fill(b' ');
    field[..bytes.len()].copy_from_slice(bytes);
    Ok(())
}

fn write_iso_date(field: &mut [u8]) -> ToolResult<()> {
    require(field.len() == 17, "internal error: ISO date field size")?;
    let date = b"2026010100000000";
    field[..16].copy_from_slice(date);
    field[16] = 0;
    Ok(())
}

fn put_le_u16(bytes: &mut [u8], value: u16) {
    bytes[..2].copy_from_slice(&value.to_le_bytes());
}

fn put_be_u16(bytes: &mut [u8], value: u16) {
    bytes[..2].copy_from_slice(&value.to_be_bytes());
}

fn put_le_u32(bytes: &mut [u8], value: u32) {
    bytes[..4].copy_from_slice(&value.to_le_bytes());
}

fn put_be_u32(bytes: &mut [u8], value: u32) {
    bytes[..4].copy_from_slice(&value.to_be_bytes());
}

fn put_both_u16(bytes: &mut [u8], value: u16) {
    put_le_u16(&mut bytes[..2], value);
    put_be_u16(&mut bytes[2..4], value);
}

fn put_both_u32(bytes: &mut [u8], value: u32) {
    put_le_u32(&mut bytes[..4], value);
    put_be_u32(&mut bytes[4..8], value);
}

fn read_le_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn read_le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[cfg(test)]
fn read_be_u16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

#[cfg(test)]
fn read_be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn require(condition: bool, message: &str) -> ToolResult<()> {
    if condition {
        Ok(())
    } else if message.starts_with("internal error:") {
        Err(message.to_owned())
    } else {
        Err(format!("internal error: {message}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory_records(sector: &[u8]) -> Vec<&[u8]> {
        let mut records = Vec::new();
        let mut offset = 0_usize;
        while offset < sector.len() && sector[offset] != 0 {
            let length = sector[offset] as usize;
            assert!(length >= 34 && length % 2 == 0);
            assert!(offset + length <= sector.len());
            records.push(&sector[offset..offset + length]);
            offset += length;
        }
        records
    }

    fn record_name(record: &[u8]) -> &[u8] {
        let length = record[32] as usize;
        &record[33..33 + length]
    }

    #[test]
    fn update_package_contains_verified_boot_files_and_version() {
        let extra = ExtraFile {
            name: parse_fat_name("LD.SO").unwrap(),
            data: b"shared-library".to_vec(),
        };
        let package =
            build_update_package("0.2.0", b"boot-image", b"init-image", &[extra]).unwrap();
        assert_eq!(&package[..8], b"LIBOSUP1");
        assert_eq!(read_le_u16(&package[8..10]) as usize, 5);
        assert_eq!(read_le_u16(&package[10..12]), 4);
        let body_length = read_le_u32(&package[12..16]) as usize;
        let body_start = 48 + 5;
        assert_eq!(package.len(), body_start + body_length);
        assert_eq!(&package[16..48], &sha256::digest(&package[48..]));
        assert_eq!(&package[48..body_start], b"0.2.0");

        let mut offset = body_start;
        for (name, data) in [
            (b"BOOTX64.EFI".as_slice(), b"boot-image".as_slice()),
            (b"INIT".as_slice(), b"init-image".as_slice()),
            (b"VERSION".as_slice(), b"0.2.0".as_slice()),
            (b"LD.SO".as_slice(), b"shared-library".as_slice()),
        ] {
            assert_eq!(package[offset] as usize, name.len());
            offset += 1;
            assert_eq!(&package[offset..offset + name.len()], name);
            offset += name.len();
            let length = read_le_u32(&package[offset..offset + 4]) as usize;
            offset += 4;
            assert_eq!(length, data.len());
            assert_eq!(&package[offset..offset + length], data);
            offset += length;
        }
        assert_eq!(offset, package.len());
    }

    #[test]
    fn reserved_boot_names_are_rejected() {
        for name in ["BOOTX64.EFI", "INIT", "VERSION", "UPDATE.BIN"] {
            assert!(is_reserved_extra_name(&parse_fat_name(name).unwrap()));
        }
        assert!(!is_reserved_extra_name(&parse_fat_name("LD.SO").unwrap()));
    }

    #[test]
    fn update_package_enforces_the_installer_file_limit() {
        let mut extras: Vec<_> = (0..MAX_UPDATE_PACKAGE_FILES - 3)
            .map(|index| ExtraFile {
                name: parse_fat_name(&format!("F{index:02}")).unwrap(),
                data: b"x".to_vec(),
            })
            .collect();
        assert!(build_update_package("0.2.0", b"boot", b"init", &extras).is_ok());
        extras.push(ExtraFile {
            name: parse_fat_name("EXTRA").unwrap(),
            data: b"x".to_vec(),
        });
        assert!(build_update_package("0.2.0", b"boot", b"init", &extras).is_err());
    }

    #[test]
    fn fat_image_has_valid_layout_and_multicluster_chains() {
        let boot: Vec<u8> = (0..5000).map(|index| (index % 251) as u8).collect();
        let init = vec![0xA5_u8; 3000];
        let disk = build_fat_image(&boot, &init).unwrap();

        assert_eq!(disk.len(), DISK_SECTORS as usize * SECTOR_SIZE);
        assert_eq!(&disk[510..512], &[0x55, 0xAA]);
        assert_eq!(disk[446], 0x80);
        assert_eq!(disk[450], 0xEF);
        assert_eq!(read_le_u32(&disk[454..458]), PARTITION_LBA);
        assert_eq!(read_le_u32(&disk[458..462]), PARTITION_SECTORS);

        let partition = &disk[PARTITION_LBA as usize * SECTOR_SIZE..];
        assert_eq!(&partition[510..512], &[0x55, 0xAA]);
        assert_eq!(&partition[82..90], b"FAT32   ");
        assert_eq!(read_le_u32(&partition[28..32]), PARTITION_LBA);
        assert_eq!(read_le_u32(&partition[32..36]), PARTITION_SECTORS);
        assert_eq!(read_le_u32(&partition[36..40]), FAT_FAT_SECTORS as u32);
        assert_eq!(read_le_u32(&partition[44..48]), FAT_ROOT_CLUSTER);
        assert_eq!(&partition[FAT_BACKUP_SECTOR * SECTOR_SIZE..(FAT_BACKUP_SECTOR + 1) * SECTOR_SIZE], &partition[..SECTOR_SIZE]);
        assert_eq!(&partition[FAT_BACKUP_FSINFO_SECTOR * SECTOR_SIZE..(FAT_BACKUP_FSINFO_SECTOR + 1) * SECTOR_SIZE], &partition[FAT_FSINFO_SECTOR * SECTOR_SIZE..(FAT_FSINFO_SECTOR + 1) * SECTOR_SIZE]);

        let fat = FAT_RESERVED_SECTORS * SECTOR_SIZE;
        let fat_copy_2 = fat + FAT_FAT_SECTORS * SECTOR_SIZE;
        let entry = |offset: usize, cluster: usize| {
            read_le_u32(&partition[offset + cluster * 4..offset + cluster * 4 + 4])
        };
        assert_eq!(entry(fat, 0), 0x0FFF_FFF8);
        assert_eq!(entry(fat, 1), 0x0FFF_FFFF);
        for cluster in 2..=4 {
            assert_eq!(entry(fat, cluster), 0x0FFF_FFFF);
            assert_eq!(entry(fat_copy_2, cluster), 0x0FFF_FFFF);
        }
        for cluster in 5..9 {
            assert_eq!(entry(fat, cluster), cluster as u32 + 1);
        }
        assert_eq!(entry(fat, 9), 0x0FFF_FFFF);
        for (cluster, expected) in [(10, 11), (11, 12), (18, 19), (19, 0x0FFF_FFFF), (20, 21), (24, 25), (25, 0x0FFF_FFFF)] {
            assert_eq!(entry(fat, cluster), expected);
        }

        let fsinfo = &partition[FAT_FSINFO_SECTOR * SECTOR_SIZE..];
        assert_eq!(read_le_u32(&fsinfo[488..492]), (FAT_DATA_CLUSTERS - 24) as u32);
        assert_eq!(read_le_u32(&fsinfo[492..496]), 26);

        let data_offset = FAT_DATA_START_SECTOR * SECTOR_SIZE;
        let root = &partition[data_offset..data_offset + FAT_CLUSTER_BYTES];
        assert_eq!(&root[0..11], b"LIBRARYOS  ");
        assert_eq!(&root[32..43], b".          ");
        assert_eq!(&root[64..75], b"..         ");
        assert_eq!(&root[96..107], b"EFI        ");
        assert_eq!(root[107], 0x10);
        assert_eq!((read_le_u16(&root[116..118]) as u32) << 16 | read_le_u16(&root[122..124]) as u32, 3);
        assert_eq!(&root[128..139], b"LIBOS      ");
        assert_eq!((read_le_u16(&root[148..150]) as u32) << 16 | read_le_u16(&root[154..156]) as u32, 5);

        let boot_dir_offset = data_offset + (FAT_BOOT_CLUSTER as usize - 2) * FAT_CLUSTER_BYTES;
        assert_eq!(&partition[boot_dir_offset + 64..boot_dir_offset + 75], b"BOOTX64 EFI");
        assert_eq!((read_le_u16(&partition[boot_dir_offset + 84..boot_dir_offset + 86]) as u32) << 16 | read_le_u16(&partition[boot_dir_offset + 90..boot_dir_offset + 92]) as u32, 10);
        let boot_cluster_offset = data_offset + (10 - 2) * FAT_CLUSTER_BYTES;
        assert_eq!(&partition[boot_cluster_offset..boot_cluster_offset + 5000], &boot);
        let init_cluster_offset = data_offset + (20 - 2) * FAT_CLUSTER_BYTES;
        assert_eq!(&partition[init_cluster_offset..init_cluster_offset + 3000], &init);
    }

    #[test]
    fn iso_esp_image_has_valid_fat16_layout_and_boot_files() {
        let boot: Vec<u8> = (0..5000).map(|index| (index % 239) as u8).collect();
        let init = vec![0xA5_u8; 3000];
        let esp = build_iso_esp_image(&boot, &init, &[]).unwrap();
        assert_eq!(esp.len(), 16 * 1024 * 1024);
        assert_eq!(&esp[3..11], b"LIBRARY ");
        assert_eq!(read_le_u16(&esp[11..13]) as usize, SECTOR_SIZE);
        assert_eq!(esp[13], 1);
        assert_eq!(read_le_u16(&esp[17..19]) as usize, 512);
        assert_eq!(read_le_u16(&esp[22..24]) as usize, 128);
        assert_eq!(read_le_u32(&esp[32..36]) as usize, 32 * 1024);
        assert_eq!(&esp[54..62], b"FAT16   ");

        let fat_offset = SECTOR_SIZE;
        assert_eq!(read_le_u16(&esp[fat_offset..fat_offset + 2]), 0xFFF8);
        assert_eq!(read_le_u16(&esp[fat_offset + 2..fat_offset + 4]), 0xFFFF);
        for cluster in 2..5 {
            let offset = fat_offset + cluster * 2;
            assert_eq!(read_le_u16(&esp[offset..offset + 2]), 0xFFFF);
        }
        assert_eq!(read_le_u16(&esp[fat_offset + 10..fat_offset + 12]), 6);
        assert_eq!(read_le_u16(&esp[fat_offset + 28..fat_offset + 30]), 0xFFFF);

        let root_offset = (1 + FAT_COPIES * 128) * SECTOR_SIZE;
        assert_eq!(&esp[root_offset..root_offset + 11], b"LIBRARYOS  ");
        assert_eq!(&esp[root_offset + 32..root_offset + 43], b"EFI        ");
        assert_eq!(read_le_u16(&esp[root_offset + 58..root_offset + 60]), 2);
        assert_eq!(&esp[root_offset + 64..root_offset + 75], b"LIBOS      ");
        assert_eq!(read_le_u16(&esp[root_offset + 90..root_offset + 92]), 4);

        let data_offset = root_offset + 32 * SECTOR_SIZE;
        let boot_dir = &esp[data_offset + SECTOR_SIZE..data_offset + 2 * SECTOR_SIZE];
        assert_eq!(&boot_dir[64..75], b"BOOTX64 EFI");
        assert_eq!(read_le_u16(&boot_dir[90..92]), 5);
        assert_eq!(read_le_u32(&boot_dir[92..96]), boot.len() as u32);
        let boot_offset = data_offset + 3 * SECTOR_SIZE;
        assert_eq!(&esp[boot_offset..boot_offset + boot.len()], &boot);

        let libos_dir = &esp[data_offset + 2 * SECTOR_SIZE..data_offset + 3 * SECTOR_SIZE];
        assert_eq!(&libos_dir[64..75], b"INIT       ");
        assert_eq!(read_le_u16(&libos_dir[90..92]), 15);
        assert_eq!(read_le_u32(&libos_dir[92..96]), init.len() as u32);
        let init_offset = data_offset + 13 * SECTOR_SIZE;
        assert_eq!(&esp[init_offset..init_offset + init.len()], &init);
    }

    #[test]
    fn iso_has_descriptors_paths_directories_and_uefi_catalog() {
        let boot: Vec<u8> = (0..5000).map(|index| (index % 239) as u8).collect();
        let init = vec![0x5A_u8; 3000];
        let disk = build_fat_image_with_extras(&boot, &init, &[]).unwrap();
        let iso = build_iso(&boot, &init).unwrap();
        let esp = build_iso_esp_image(&boot, &init, &[]).unwrap();
        let esp_sectors = ceil_div_iso(esp.len()).unwrap();
        let boot_lba = ISO_ESP_LBA + esp_sectors;
        let boot_sectors = 3;
        let boot_image_sectors = ceil_div_el_torito(esp.len()).unwrap();
        let init_lba = boot_lba + boot_sectors;
        let init_sectors = 2;
        let disk_lba = init_lba + init_sectors;
        let disk_sectors = ceil_div_iso(disk.len()).unwrap();
        assert_eq!(
            iso.len(),
            (disk_lba + disk_sectors) as usize * ISO_SECTOR_SIZE
        );

        let pvd = &iso[ISO_PVD_LBA as usize * ISO_SECTOR_SIZE..];
        assert_eq!(pvd[0], 1);
        assert_eq!(&pvd[1..6], b"CD001");
        assert_eq!(read_le_u16(&pvd[128..130]), ISO_SECTOR_SIZE as u16);
        assert_eq!(read_be_u16(&pvd[130..132]), ISO_SECTOR_SIZE as u16);
        assert_eq!(read_le_u32(&pvd[80..84]), disk_lba + disk_sectors);
        assert_eq!(read_be_u32(&pvd[84..88]), disk_lba + disk_sectors);
        assert_eq!(read_le_u16(&pvd[120..122]), 1);
        assert_eq!(read_be_u16(&pvd[122..124]), 1);
        assert_eq!(read_le_u32(&pvd[140..144]), ISO_L_PATH_LBA);
        assert_eq!(read_be_u32(&pvd[148..152]), ISO_M_PATH_LBA);
        assert_eq!(read_le_u32(&pvd[132..136]), 48);
        assert_eq!(read_be_u32(&pvd[136..140]), 48);
        assert_eq!(read_le_u32(&pvd[158..162]), ISO_ROOT_LBA);
        assert_eq!(&pvd[190..199], b"LIBRARYOS");
        assert_eq!(pvd[881], 1);

        let boot_record = &iso[ISO_BOOT_RECORD_LBA as usize * ISO_SECTOR_SIZE..];
        assert_eq!(boot_record[0], 0);
        assert_eq!(&boot_record[1..6], b"CD001");
        assert_eq!(read_le_u32(&boot_record[71..75]), ISO_CATALOG_LBA);
        assert_eq!(iso[ISO_TERMINATOR_LBA as usize * ISO_SECTOR_SIZE], 255);

        let little_path = &iso[ISO_L_PATH_LBA as usize * ISO_SECTOR_SIZE
            ..(ISO_L_PATH_LBA as usize + 1) * ISO_SECTOR_SIZE];
        let big_path = &iso[ISO_M_PATH_LBA as usize * ISO_SECTOR_SIZE
            ..(ISO_M_PATH_LBA as usize + 1) * ISO_SECTOR_SIZE];
        assert_eq!(little_path.len(), big_path.len());
        assert_eq!(read_le_u32(&little_path[2..6]), ISO_ROOT_LBA);
        assert_eq!(read_be_u32(&big_path[2..6]), ISO_ROOT_LBA);
        assert_eq!(little_path[8], 0);

        let root_start = ISO_ROOT_LBA as usize * ISO_SECTOR_SIZE;
        let root = directory_records(&iso[root_start..root_start + ISO_SECTOR_SIZE]);
        assert_eq!(root.len(), 6);
        assert_eq!(record_name(root[0]), &[0]);
        assert_eq!(record_name(root[1]), &[1]);
        assert_eq!(read_le_u32(&root[0][2..6]), ISO_ROOT_LBA);
        assert_eq!(read_le_u32(&root[1][2..6]), ISO_ROOT_LBA);
        assert_eq!(record_name(root[2]), b"EFI");
        assert_eq!(read_le_u32(&root[2][2..6]), ISO_EFI_LBA);
        assert_eq!(root[2][25], 0x02);
        assert_eq!(record_name(root[3]), b"LIBOS");
        assert_eq!(record_name(root[4]), b"ESP.IMG;1");
        assert_eq!(read_le_u32(&root[4][2..6]), ISO_ESP_LBA);
        assert_eq!(read_le_u32(&root[4][10..14]), esp.len() as u32);
        assert_eq!(record_name(root[5]), b"LIBRARYOS.IMG;1");
        assert_eq!(read_le_u32(&root[5][2..6]), disk_lba);
        assert_eq!(read_le_u32(&root[5][10..14]), disk.len() as u32);

        let efi_start = ISO_EFI_LBA as usize * ISO_SECTOR_SIZE;
        let efi = directory_records(&iso[efi_start..efi_start + ISO_SECTOR_SIZE]);
        assert_eq!(efi.len(), 3);
        assert_eq!(record_name(efi[0]), &[0]);
        assert_eq!(read_le_u32(&efi[0][2..6]), ISO_EFI_LBA);
        assert_eq!(record_name(efi[1]), &[1]);
        assert_eq!(read_le_u32(&efi[1][2..6]), ISO_ROOT_LBA);
        assert_eq!(record_name(efi[2]), b"BOOT");
        assert_eq!(read_le_u32(&efi[2][2..6]), ISO_BOOT_DIR_LBA);

        let boot_dir_start = ISO_BOOT_DIR_LBA as usize * ISO_SECTOR_SIZE;
        let boot_dir = directory_records(&iso[boot_dir_start..boot_dir_start + ISO_SECTOR_SIZE]);
        assert_eq!(boot_dir.len(), 3);
        assert_eq!(record_name(boot_dir[0]), &[0]);
        assert_eq!(read_le_u32(&boot_dir[0][2..6]), ISO_BOOT_DIR_LBA);
        assert_eq!(record_name(boot_dir[1]), &[1]);
        assert_eq!(read_le_u32(&boot_dir[1][2..6]), ISO_EFI_LBA);
        assert_eq!(record_name(boot_dir[2]), b"BOOTX64.EFI;1");
        assert_eq!(read_le_u32(&boot_dir[2][2..6]), boot_lba);
        assert_eq!(read_le_u32(&boot_dir[2][10..14]), boot.len() as u32);

        let libos_start = ISO_LIBOS_LBA as usize * ISO_SECTOR_SIZE;
        let libos = directory_records(&iso[libos_start..libos_start + ISO_SECTOR_SIZE]);
        assert_eq!(libos.len(), 3);
        assert_eq!(record_name(libos[0]), &[0]);
        assert_eq!(read_le_u32(&libos[0][2..6]), ISO_LIBOS_LBA);
        assert_eq!(record_name(libos[1]), &[1]);
        assert_eq!(read_le_u32(&libos[1][2..6]), ISO_ROOT_LBA);
        assert_eq!(record_name(libos[2]), b"INIT;1");
        assert_eq!(read_le_u32(&libos[2][2..6]), init_lba);

        let catalog_start = ISO_CATALOG_LBA as usize * ISO_SECTOR_SIZE;
        let catalog = &iso[catalog_start..catalog_start + 128];
        assert_eq!(catalog[0], 0x01);
        assert_eq!(catalog[1], 0xEF);
        assert_eq!(&catalog[30..32], &[0x55, 0xAA]);
        assert_eq!(catalog_checksum(&catalog[0..32]), 0);
        assert_eq!(catalog[32], 0x88);
        assert_eq!(catalog[33], 0);
        assert_eq!(read_le_u16(&catalog[38..40]), boot_image_sectors as u16);
        assert_eq!(read_le_u32(&catalog[40..44]), ISO_ESP_LBA);
        assert_eq!(catalog[48], 0x91);
        assert_eq!(catalog[49], 0xEF);
        assert_eq!(read_le_u16(&catalog[50..52]), 1);
        assert_eq!(catalog[80], 0x88);
        assert_eq!(read_le_u16(&catalog[86..88]), boot_image_sectors as u16);
        assert_eq!(read_le_u32(&catalog[88..92]), ISO_ESP_LBA);

        let esp_start = ISO_ESP_LBA as usize * ISO_SECTOR_SIZE;
        assert_eq!(&iso[esp_start..esp_start + esp.len()], &esp);
        let boot_start = boot_lba as usize * ISO_SECTOR_SIZE;
        assert_eq!(&iso[boot_start..boot_start + boot.len()], &boot);
        let init_start = init_lba as usize * ISO_SECTOR_SIZE;
        assert_eq!(&iso[init_start..init_start + init.len()], &init);
        let disk_start = disk_lba as usize * ISO_SECTOR_SIZE;
        assert_eq!(&iso[disk_start..disk_start + disk.len()], &disk);
    }

    #[test]
    fn empty_inputs_are_rejected() {
        assert!(validate_inputs(&[], &[1], &[]).is_err());
        assert!(validate_inputs(&[1], &[], &[]).is_err());
    }

    #[test]
    fn images_include_extra_library_files() {
        let boot = vec![1_u8; 5000];
        let init = vec![2_u8; 3000];
        let extras = vec![
            ExtraFile {
                name: parse_fat_name("LD.SO").unwrap(),
                data: vec![3_u8; 7000],
            },
            ExtraFile {
                name: parse_fat_name("LIBC.SO").unwrap(),
                data: vec![4_u8; 9000],
            },
        ];
        let disk = build_fat_image_with_extras(&boot, &init, &extras).unwrap();
        let partition = &disk[PARTITION_LBA as usize * SECTOR_SIZE..];
        let data_offset = FAT_DATA_START_SECTOR * SECTOR_SIZE;
        let fsinfo = &partition[FAT_FSINFO_SECTOR * SECTOR_SIZE..];
        assert_eq!(read_le_u32(&fsinfo[488..492]), FAT_DATA_CLUSTERS as u32 - 56);
        assert_eq!(read_le_u32(&fsinfo[492..496]), 58);
        let libos_dir = &partition[data_offset + 3 * FAT_CLUSTER_BYTES..][..FAT_CLUSTER_BYTES];
        assert_eq!(&libos_dir[96..107], b"LD      SO ");
        assert_eq!(&libos_dir[128..139], b"LIBC    SO ");

        let iso = build_iso_with_extras(&boot, &init, &extras, &disk).unwrap();
        let libos_start = ISO_LIBOS_LBA as usize * ISO_SECTOR_SIZE;
        let libos = directory_records(&iso[libos_start..libos_start + ISO_SECTOR_SIZE]);
        assert_eq!(libos.len(), 5);
        assert_eq!(record_name(libos[3]), b"LD.SO;1");
        assert_eq!(record_name(libos[4]), b"LIBC.SO;1");

        let root_start = ISO_ROOT_LBA as usize * ISO_SECTOR_SIZE;
        let root = directory_records(&iso[root_start..root_start + ISO_SECTOR_SIZE]);
        let disk_record = root.last().unwrap();
        assert_eq!(record_name(disk_record), b"LIBRARYOS.IMG;1");
        let disk_lba = read_le_u32(&disk_record[2..6]) as usize;
        let disk_start = disk_lba * ISO_SECTOR_SIZE;
        assert_eq!(&iso[disk_start..disk_start + disk.len()], &disk);
    }
}
