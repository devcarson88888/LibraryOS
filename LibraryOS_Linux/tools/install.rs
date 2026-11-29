use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process;

#[derive(Debug)]
struct Options {
    source: PathBuf,
    image: Option<PathBuf>,
    disk: Option<PathBuf>,
    yes: bool,
    list_disks: bool,
    help: bool,
}

fn usage() {
    println!(
        "Usage: install [--source IMG] [--image PATH] [--disk PATH] [--yes]\n\
         \x20     install --list-disks\n\
         Physical disk writes require typing the exact target path, or setting\n\
         LIBRARYOS_CONFIRM to that path together with --yes."
    );
}

fn parse_arguments(
    arguments: impl IntoIterator<Item = std::ffi::OsString>,
) -> Result<Options, String> {
    let mut options = Options {
        source: PathBuf::from("build/LibraryOS.img"),
        image: None,
        disk: None,
        yes: false,
        list_disks: false,
        help: false,
    };
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        match argument.to_str() {
            Some("--source") => {
                options.source = PathBuf::from(next_value(&mut arguments, "--source")?);
            }
            Some("--image") => {
                options.image = Some(PathBuf::from(next_value(&mut arguments, "--image")?));
            }
            Some("--disk") => {
                options.disk = Some(PathBuf::from(next_value(&mut arguments, "--disk")?));
            }
            Some("--yes") => options.yes = true,
            Some("--list-disks") => options.list_disks = true,
            Some("-h" | "--help") => options.help = true,
            _ => return Err(format!("unknown argument: {}", argument.to_string_lossy())),
        }
    }
    Ok(options)
}

fn next_value(
    arguments: &mut impl Iterator<Item = std::ffi::OsString>,
    name: &str,
) -> Result<std::ffi::OsString, String> {
    arguments
        .next()
        .ok_or_else(|| format!("{name} requires a value"))
}

fn main() {
    let options = match parse_arguments(env::args_os().skip(1)) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("error: {error}");
            usage();
            process::exit(2);
        }
    };
    if options.help {
        usage();
        return;
    }
    if let Err(error) = run(options) {
        eprintln!("error: {error}");
        process::exit(1);
    }
}

fn run(options: Options) -> Result<(), String> {
    if options.list_disks {
        return list_disks();
    }
    if options.image.is_none() && options.disk.is_none() {
        return Err("choose --image, --disk, or --list-disks".into());
    }
    let metadata = fs::metadata(&options.source)
        .map_err(|error| format!("cannot read {}: {error}", options.source.display()))?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err(format!(
            "{} is not a nonempty image file",
            options.source.display()
        ));
    }
    if let Some(image) = &options.image {
        copy_image(&options.source, image)?;
        println!("Install image: {}", image.display());
    }
    if let Some(disk) = &options.disk {
        install_to_disk(&options.source, disk, options.yes)?;
    }
    Ok(())
}

fn copy_image(source: &Path, destination: &Path) -> Result<(), String> {
    if source == destination
        || matches!((fs::canonicalize(source), fs::canonicalize(destination)), (Ok(source), Ok(destination)) if source == destination)
    {
        return Err("source and install image must be different files".into());
    }
    fs::copy(source, destination)
        .map_err(|error| format!("cannot create {}: {error}", destination.display()))?;
    OpenOptions::new()
        .write(true)
        .open(destination)
        .and_then(|file| file.sync_all())
        .map_err(|error| format!("cannot sync {}: {error}", destination.display()))?;
    Ok(())
}

fn install_to_disk(source: &Path, disk: &Path, yes: bool) -> Result<(), String> {
    let normalized = normalize_disk_path(disk)?;
    let disk = normalized.as_path();
    validate_disk_path(disk)?;
    ensure_disk_not_in_use(disk)?;
    let mut target = open_disk(disk)?;
    let capacity = disk_size(&target)?;
    let image_size = fs::metadata(source)
        .map_err(|error| format!("cannot inspect {}: {error}", source.display()))?
        .len();
    if capacity < image_size {
        return Err(format!(
            "{} has {capacity} bytes, smaller than the {image_size}-byte image",
            disk.display()
        ));
    }
    println!("Source image: {} ({image_size} bytes)", source.display());
    println!("Target disk:  {} ({capacity} bytes)", disk.display());
    println!("WARNING: existing boot sectors and partitions on the target will be overwritten.");
    confirm_disk(disk, yes)?;
    write_image(source, &mut target)?;
    println!("LibraryOS installed to {}.", disk.display());
    Ok(())
}

fn confirm_disk(disk: &Path, yes: bool) -> Result<(), String> {
    let target = disk.to_string_lossy();
    if yes {
        let confirmed = env::var("LIBRARYOS_CONFIRM")
            .ok()
            .is_some_and(|value| confirmation_matches(&target, &value));
        if !confirmed {
            return Err(
                "noninteractive installation requires LIBRARYOS_CONFIRM to match DISK".into(),
            );
        }
        return Ok(());
    }
    print!("Type the exact target path to erase its boot data: ");
    io::stdout()
        .flush()
        .map_err(|error| format!("cannot print confirmation prompt: {error}"))?;
    let mut answer = String::new();
    io::stdin()
        .read_line(&mut answer)
        .map_err(|error| format!("cannot read confirmation: {error}"))?;
    if answer.trim_end_matches(['\r', '\n']) != target {
        return Err("installation cancelled; target did not match".into());
    }
    Ok(())
}

fn confirmation_matches(target: &str, provided: &str) -> bool {
    target == provided
}

fn write_image(source: &Path, target: &mut File) -> Result<(), String> {
    let mut source =
        File::open(source).map_err(|error| format!("cannot open {}: {error}", source.display()))?;
    let mut buffer = [0u8; 64 * 1024];
    let mut written = 0u64;
    loop {
        let count = source
            .read(&mut buffer)
            .map_err(|error| format!("cannot read source image: {error}"))?;
        if count == 0 {
            break;
        }
        target
            .write_all(&buffer[..count])
            .map_err(|error| format!("disk write failed at byte {written}: {error}"))?;
        written += count as u64;
    }
    target
        .sync_all()
        .map_err(|error| format!("cannot sync target disk: {error}"))?;
    Ok(())
}

fn normalize_disk_path(disk: &Path) -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        let number = windows_disk_number(disk).ok_or_else(|| {
            "DISK must be a disk number such as 2 or a path such as \\\\.\\PhysicalDrive2"
                .to_string()
        })?;
        return Ok(PathBuf::from(format!(r"\\.\PhysicalDrive{number}")));
    }
    #[cfg(not(windows))]
    {
        Ok(disk.to_path_buf())
    }
}

fn validate_disk_path(disk: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        if !is_windows_physical_drive(disk) {
            return Err(
                "DISK must be a Windows physical drive such as \\\\.\\PhysicalDrive2".into(),
            );
        }
    }
    #[cfg(target_os = "linux")]
    {
        let metadata = fs::metadata(disk)
            .map_err(|error| format!("cannot inspect {}: {error}", disk.display()))?;
        use std::os::unix::fs::FileTypeExt;
        if !metadata.file_type().is_block_device() {
            return Err(format!("{} is not a block device", disk.display()));
        }
    }
    #[cfg(target_os = "macos")]
    {
        let name = disk
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        let Some(number) = name.strip_prefix("disk") else {
            return Err(format!(
                "{} is not a whole-disk device such as /dev/diskN",
                disk.display()
            ));
        };
        if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(format!(
                "{} is not a whole-disk device such as /dev/diskN",
                disk.display()
            ));
        }
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = disk;
        return Err("physical disk installation is unsupported on this platform".into());
    }
    Ok(())
}

#[cfg(windows)]
fn windows_disk_number(disk: &Path) -> Option<u32> {
    let path = disk.to_str()?;
    let number = path.strip_prefix(r"\\.\PhysicalDrive").unwrap_or(path);
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

#[cfg(windows)]
fn is_windows_physical_drive(disk: &Path) -> bool {
    windows_disk_number(disk).is_some()
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn references_device(field: &str, target: &str) -> bool {
    field == target
        || field.strip_prefix(target).is_some_and(|suffix| {
            suffix.starts_with('p')
                || suffix
                    .bytes()
                    .next()
                    .is_some_and(|byte| byte.is_ascii_digit())
        })
}

fn ensure_disk_not_in_use(disk: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let number =
            windows_disk_number(disk).ok_or_else(|| "invalid physical drive number".to_string())?;
        let script = format!(
            "$disk = Get-Disk -Number {number}; if ($disk.IsSystem -or $disk.IsBoot) {{ [Console]::Error.WriteLine(\"Refusing to write a system or boot disk\"); exit 1 }}; $volumes = Get-Partition -DiskNumber {number} -ErrorAction SilentlyContinue | Get-Volume | Where-Object {{ $_.AccessPaths }}; if ($volumes) {{ [Console]::Error.WriteLine(\"Refusing to write a disk with mounted volumes\"); exit 1 }}; exit 0"
        );
        let status = process::Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", &script])
            .status()
            .map_err(|error| {
                format!("cannot check whether {} is in use: {error}", disk.display())
            })?;
        if !status.success() {
            return Err("target is a system/boot disk or has mounted volumes; dismount it or choose a removable disk".into());
        }
    }
    #[cfg(target_os = "linux")]
    {
        let target = disk.to_string_lossy();
        for path in ["/proc/self/mountinfo", "/proc/swaps"] {
            if let Ok(contents) = fs::read_to_string(path) {
                if contents.lines().any(|line| {
                    line.split_whitespace()
                        .any(|field| references_device(field, &target))
                }) {
                    return Err(format!(
                        "{} or one of its partitions is mounted; unmount it first",
                        disk.display()
                    ));
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let output = process::Command::new("mount")
            .output()
            .map_err(|error| format!("cannot check mounted volumes: {error}"))?;
        if !output.status.success() {
            return Err("cannot check mounted volumes".into());
        }
        let target = disk.to_string_lossy();
        let mounts = String::from_utf8_lossy(&output.stdout);
        if mounts.lines().any(|line| {
            line.split_whitespace()
                .any(|field| references_device(field, &target))
        }) {
            return Err(format!(
                "{} or one of its partitions is mounted; unmount it first",
                disk.display()
            ));
        }
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = disk;
    }
    Ok(())
}

fn open_disk(disk: &Path) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(3);
    }
    options
        .open(disk)
        .map_err(|error| format!("cannot open {} for writing: {error}; run as administrator and ensure the disk is not in use", disk.display()))
}

fn disk_size(disk: &File) -> Result<u64, String> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        use std::os::raw::{c_int, c_ulong};
        unsafe extern "C" {
            fn ioctl(descriptor: c_int, request: c_ulong, ...) -> c_int;
        }
        let mut bytes = 0u64;
        let result = unsafe { ioctl(disk.as_raw_fd(), 0x8008_1272, &mut bytes) };
        if result < 0 {
            return Err(format!(
                "cannot determine disk capacity: {}",
                io::Error::last_os_error()
            ));
        }
        return Ok(bytes);
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        use std::os::raw::{c_int, c_ulong};
        unsafe extern "C" {
            fn ioctl(descriptor: c_int, request: c_ulong, ...) -> c_int;
        }
        let mut blocks = 0u64;
        let mut block_size = 0u32;
        if unsafe { ioctl(disk.as_raw_fd(), 0x4008_6425, &mut blocks) } < 0
            || unsafe { ioctl(disk.as_raw_fd(), 0x4004_6418, &mut block_size) } < 0
        {
            return Err(format!(
                "cannot determine disk capacity: {}",
                io::Error::last_os_error()
            ));
        }
        return blocks
            .checked_mul(u64::from(block_size))
            .ok_or_else(|| "disk capacity overflow".into());
    }
    #[cfg(windows)]
    {
        use std::os::raw::c_void;
        use std::os::windows::io::{AsRawHandle, RawHandle};
        #[repr(C)]
        struct LengthInformation {
            length: i64,
        }
        #[link(name = "kernel32")]
        unsafe extern "C" {
            fn DeviceIoControl(
                device: RawHandle,
                control_code: u32,
                input: *const c_void,
                input_size: u32,
                output: *mut c_void,
                output_size: u32,
                returned: *mut u32,
                overlapped: *mut c_void,
            ) -> i32;
        }
        let mut information = LengthInformation { length: 0 };
        let mut returned = 0u32;
        let result = unsafe {
            DeviceIoControl(
                disk.as_raw_handle(),
                0x0007_405c,
                std::ptr::null(),
                0,
                &mut information as *mut LengthInformation as *mut c_void,
                std::mem::size_of::<LengthInformation>() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if result == 0 || information.length < 0 {
            return Err(format!(
                "cannot determine disk capacity: {}",
                io::Error::last_os_error()
            ));
        }
        return Ok(information.length as u64);
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = disk;
        Err("disk capacity queries are unsupported on this platform".into())
    }
}

fn list_disks() -> Result<(), String> {
    #[cfg(windows)]
    {
        let status = process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-Command",
                "Get-Disk | Sort-Object Number | Format-Table Number,FriendlyName,BusType,Size,IsSystem,IsBoot -AutoSize",
            ])
            .status()
            .map_err(|error| format!("cannot run PowerShell disk listing: {error}"))?;
        if !status.success() {
            return Err("PowerShell disk listing failed".into());
        }
        println!("\nUse the Number as DISK=N; verify the model and size carefully.");
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        let entries = fs::read_dir("/sys/class/block")
            .map_err(|error| format!("cannot list disks: {error}"))?;
        println!("Disk  Size  Model");
        for entry in entries {
            let entry = entry.map_err(|error| format!("cannot read disk entry: {error}"))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().join("partition").exists()
                || name.starts_with("loop")
                || name.starts_with("ram")
                || name.starts_with("zram")
                || name.starts_with("dm-")
            {
                continue;
            }
            let sectors = fs::read_to_string(entry.path().join("size"))
                .unwrap_or_default()
                .trim()
                .parse::<u64>()
                .unwrap_or(0);
            let model = fs::read_to_string(entry.path().join("device/model"))
                .unwrap_or_default()
                .trim()
                .to_owned();
            println!("/dev/{name}  {}  {model}", sectors.saturating_mul(512));
        }
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        println!("Whole disks visible in /dev:");
        for entry in fs::read_dir("/dev").map_err(|error| format!("cannot list /dev: {error}"))? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            let Some(number) = name.strip_prefix("disk") else {
                continue;
            };
            if !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()) {
                println!("/dev/{name}");
            }
        }
        return Ok(());
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        Err("disk listing is unsupported on this platform".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argument_parser_requires_values() {
        assert!(parse_arguments(["--disk".into()]).is_err());
        assert!(parse_arguments(["--unknown".into()]).is_err());
        let options = parse_arguments([
            "--source".into(),
            "source.img".into(),
            "--image".into(),
            "install.img".into(),
            "--disk".into(),
            "/dev/test".into(),
            "--yes".into(),
        ])
        .unwrap();
        assert_eq!(options.source, PathBuf::from("source.img"));
        assert_eq!(options.image, Some(PathBuf::from("install.img")));
        assert_eq!(options.disk, Some(PathBuf::from("/dev/test")));
        assert!(options.yes);
    }

    #[test]
    fn image_copy_preserves_bytes() {
        let directory = env::temp_dir().join(format!("libraryos-install-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        let source = directory.join("source.img");
        let destination = directory.join("install.img");
        fs::write(&source, b"LibraryOS image").unwrap();
        copy_image(&source, &destination).unwrap();
        assert_eq!(fs::read(destination).unwrap(), b"LibraryOS image");
        assert!(copy_image(&source, &source).is_err());
        let alias = directory.join("sub/../source.img");
        fs::create_dir(directory.join("sub")).unwrap();
        assert!(copy_image(&source, &alias).is_err());
        assert_eq!(fs::read(&source).unwrap(), b"LibraryOS image");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn write_image_copies_multiple_buffers() {
        let directory = env::temp_dir().join(format!("libraryos-write-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        let source = directory.join("source.img");
        let destination = directory.join("target.img");
        let data: Vec<u8> = (0..200_000).map(|index| (index % 251) as u8).collect();
        fs::write(&source, &data).unwrap();
        let mut target = File::create(&destination).unwrap();
        write_image(&source, &mut target).unwrap();
        drop(target);
        assert_eq!(fs::read(destination).unwrap(), data);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn regular_files_are_rejected_as_disks() {
        let path = env::temp_dir().join(format!("libraryos-not-a-disk-{}", std::process::id()));
        fs::write(&path, b"not a disk").unwrap();
        assert!(validate_disk_path(&path).is_err());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn mounted_device_references_are_checked() {
        assert!(references_device("/dev/sdb", "/dev/sdb"));
        assert!(references_device("/dev/sdb1", "/dev/sdb"));
        assert!(references_device("/dev/nvme0n1p1", "/dev/nvme0n1"));
        assert!(!references_device("/dev/sdbad", "/dev/sdb"));
        assert!(!references_device("/dev/sdc1", "/dev/sdb"));
    }

    #[test]
    fn confirmation_requires_exact_target() {
        assert!(confirmation_matches(
            r"\\.\PhysicalDrive2",
            r"\\.\PhysicalDrive2"
        ));
        assert!(!confirmation_matches(
            r"\\.\PhysicalDrive2",
            r"\\.\PhysicalDrive3"
        ));
        assert!(!confirmation_matches("/dev/sdb", "/dev/sdb "));
        assert!(!confirmation_matches("/dev/sdb", ""));
    }

    #[cfg(windows)]
    #[test]
    fn windows_physical_drive_paths_are_checked() {
        assert_eq!(windows_disk_number(Path::new("2")), Some(2));
        assert_eq!(
            normalize_disk_path(Path::new("2")).unwrap(),
            PathBuf::from(r"\\.\PhysicalDrive2")
        );
        assert!(is_windows_physical_drive(Path::new(r"\\.\PhysicalDrive2")));
        assert!(!is_windows_physical_drive(Path::new(r"\\.\PhysicalDrive")));
        assert!(!is_windows_physical_drive(Path::new(
            r"\\.\PhysicalDrive2extra"
        )));
        assert!(!is_windows_physical_drive(Path::new("C:\\install.img")));
    }
}
