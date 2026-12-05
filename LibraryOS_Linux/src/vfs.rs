use crate::console::UefiConsole;
use crate::uefi::{
    BootServices, File, MemoryType, SimpleFileSystem, EFI_SUCCESS, FILE_INFO_GUID,
    LOADED_IMAGE_GUID, SIMPLE_FILE_SYSTEM_GUID,
};

const MAX_FILES: usize = 64;
const MAX_PATH_BYTES: usize = 256;
const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 96 * 1024 * 1024;
const MAX_DIRECTORY_DEPTH: usize = 8;
const MAX_DIRECTORY_ENTRIES: usize = MAX_FILES + 16;
const DIRECTORIES: &[&[u8]] = &[
    b"/bin",
    b"/dev",
    b"/etc",
    b"/lib",
    b"/lib64",
    b"/libos",
    b"/proc",
    b"/proc/self",
    b"/sbin",
    b"/tmp",
    b"/usr",
    b"/usr/bin",
    b"/usr/lib",
];
const EFI_FILE_DIRECTORY: u64 = 0x10;
const EFI_FILE_MODE_READ: u64 = 1;

#[derive(Clone, Copy)]
struct StoredPath {
    bytes: [u8; MAX_PATH_BYTES],
    length: usize,
}

impl StoredPath {
    const fn empty() -> Self {
        Self {
            bytes: [0; MAX_PATH_BYTES],
            length: 0,
        }
    }

    fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

#[derive(Clone, Copy)]
struct StoredFile {
    path: StoredPath,
    data: *const u8,
    length: usize,
}

#[derive(Clone, Copy)]
pub struct DirectoryEntry {
    pub name: [u8; 64],
    pub name_length: usize,
    pub directory: bool,
}

const EMPTY_DIRECTORY_ENTRY: DirectoryEntry = DirectoryEntry {
    name: [0; 64],
    name_length: 0,
    directory: false,
};

const EMPTY_FILE: StoredFile = StoredFile {
    path: StoredPath::empty(),
    data: core::ptr::null(),
    length: 0,
};

static mut FILES: [StoredFile; MAX_FILES] = [EMPTY_FILE; MAX_FILES];
static mut FILE_COUNT: usize = 0;
static mut TOTAL_BYTES: usize = 0;
static mut IMAGE_HANDLE: *mut core::ffi::c_void = core::ptr::null_mut();
static mut FILES_BACKUP: [StoredFile; MAX_FILES] = [EMPTY_FILE; MAX_FILES];
static mut FILE_COUNT_BACKUP: usize = 0;
static mut TOTAL_BYTES_BACKUP: usize = 0;

const MAX_EMBEDDED: usize = 8;

#[derive(Clone, Copy)]
struct EmbeddedFile {
    path: StoredPath,
    data: *const u8,
    length: usize,
}

const EMPTY_EMBEDDED: EmbeddedFile = EmbeddedFile {
    path: StoredPath::empty(),
    data: core::ptr::null(),
    length: 0,
};

static mut EMBEDDED: [EmbeddedFile; MAX_EMBEDDED] = [EMPTY_EMBEDDED; MAX_EMBEDDED];
static mut EMBEDDED_COUNT: usize = 0;

pub unsafe fn preload(
    image_handle: *mut core::ffi::c_void,
    boot_services: &mut BootServices,
    console: &UefiConsole,
) -> Result<&'static [u8], ()> {
    IMAGE_HANDLE = image_handle;
    let init = scan_boot_volume(image_handle, boot_services)?;
    console.print(b"LibraryOS: preloaded boot filesystem into read-only VFS\n");
    Ok(init)
}

unsafe fn scan_boot_volume(
    image_handle: *mut core::ffi::c_void,
    boot_services: &mut BootServices,
) -> Result<&'static [u8], ()> {
    FILE_COUNT = 0;
    TOTAL_BYTES = 0;

    let mut loaded_image_pointer: *mut core::ffi::c_void = core::ptr::null_mut();
    if (boot_services.handle_protocol())(
        image_handle,
        &LOADED_IMAGE_GUID,
        &mut loaded_image_pointer,
    ) != EFI_SUCCESS
        || loaded_image_pointer.is_null()
    {
        return Err(());
    }
    let loaded_image = &*(loaded_image_pointer as *const crate::uefi::LoadedImage);
    let mut filesystem_pointer: *mut core::ffi::c_void = core::ptr::null_mut();
    if (boot_services.handle_protocol())(
        loaded_image.device_handle,
        &SIMPLE_FILE_SYSTEM_GUID,
        &mut filesystem_pointer,
    ) != EFI_SUCCESS
        || filesystem_pointer.is_null()
    {
        return Err(());
    }

    let filesystem = &mut *(filesystem_pointer as *mut SimpleFileSystem);
    let mut root: *mut File = core::ptr::null_mut();
    if (filesystem.open_volume)(filesystem, &mut root) != EFI_SUCCESS || root.is_null() {
        return Err(());
    }
    let result = scan_directory(root, StoredPath::empty(), 0, boot_services);
    let _ = ((*root).close)(root);
    result?;

    lookup(b"/LIBOS/INIT").ok_or(())
}

/// Re-scan the boot volume and replace the in-memory filesystem snapshot.
///
/// # Safety
///
/// Only valid in live mode before `exit_boot_services`; the previous
/// snapshot is restored when the rescan fails.
pub unsafe fn reload() -> bool {
    let handle = (&raw const IMAGE_HANDLE).read();
    if handle.is_null() {
        return false;
    }
    let Some(boot_services) = crate::uefi::boot_services() else {
        return false;
    };
    FILE_COUNT_BACKUP = FILE_COUNT;
    TOTAL_BYTES_BACKUP = TOTAL_BYTES;
    for index in 0..FILE_COUNT {
        FILES_BACKUP[index] = FILES[index];
    }
    if scan_boot_volume(handle, boot_services).is_err() {
        FILE_COUNT = FILE_COUNT_BACKUP;
        TOTAL_BYTES = TOTAL_BYTES_BACKUP;
        for index in 0..FILE_COUNT_BACKUP {
            FILES[index] = FILES_BACKUP[index];
        }
        return false;
    }
    let embedded = &raw const EMBEDDED as *const EmbeddedFile;
    for index in 0..EMBEDDED_COUNT {
        let entry = *embedded.add(index);
        let _ = add_file(entry.path.as_slice(), entry.data, entry.length);
    }
    true
}

pub fn add_embedded(path: &[u8], data: &'static [u8]) {
    if lookup(path).is_some() {
        return;
    }
    if add_file(path, data.as_ptr(), data.len()).is_err() {
        return;
    }
    let Some(normalized) = normalize(path) else {
        return;
    };
    unsafe {
        if EMBEDDED_COUNT < MAX_EMBEDDED {
            EMBEDDED[EMBEDDED_COUNT] = EmbeddedFile {
                path: normalized,
                data: data.as_ptr(),
                length: data.len(),
            };
            EMBEDDED_COUNT += 1;
        }
    }
}

pub fn lookup(path: &[u8]) -> Option<&'static [u8]> {
    let normalized = normalize(path)?;
    find_file(normalized.as_slice())
        .map(|file| unsafe { core::slice::from_raw_parts(file.data, file.length) })
}

pub fn is_directory(path: &[u8]) -> bool {
    normalize(path).is_some_and(|normalized| directory_exists(normalized.as_slice()))
}

pub fn directory_entries(path: &[u8]) -> Option<([DirectoryEntry; MAX_DIRECTORY_ENTRIES], usize)> {
    let normalized = normalize(path)?;
    let path = normalized.as_slice();
    if !directory_exists(path) {
        return None;
    }
    let mut entries = [EMPTY_DIRECTORY_ENTRY; MAX_DIRECTORY_ENTRIES];
    let mut count = 0usize;
    for directory in DIRECTORIES {
        if let Some(name) = direct_child_name(directory, path) {
            push_directory_entry(&mut entries, &mut count, name, true);
        }
    }
    unsafe {
        for file in &FILES[..FILE_COUNT] {
            if let Some((name, directory)) = direct_child(file.path.as_slice(), path) {
                push_directory_entry(&mut entries, &mut count, name, directory);
            }
            if matches!(path, b"/lib" | b"/lib64") {
                if let Some((name, false)) = direct_child(file.path.as_slice(), b"/libos") {
                    push_directory_entry(&mut entries, &mut count, name, false);
                }
            }
        }
    }
    if path == b"/" && lookup(b"/libos/init").is_some() {
        push_directory_entry(&mut entries, &mut count, b"init", false);
    }
    Some((entries, count))
}

fn directory_exists(path: &[u8]) -> bool {
    if path == b"/"
        || DIRECTORIES
            .iter()
            .any(|directory| equals_ascii_case(path, directory))
    {
        return true;
    }
    let mut prefix = [0u8; MAX_PATH_BYTES];
    prefix[..path.len()].copy_from_slice(path);
    prefix[path.len()] = b'/';
    let prefix = &prefix[..path.len() + 1];
    unsafe {
        FILES[..FILE_COUNT]
            .iter()
            .any(|file| file.path.as_slice().starts_with(prefix))
    }
}

fn direct_child_name<'a>(child: &'a [u8], parent: &[u8]) -> Option<&'a [u8]> {
    direct_child(child, parent).map(|(name, _)| name)
}

fn direct_child<'a>(child: &'a [u8], parent: &[u8]) -> Option<(&'a [u8], bool)> {
    let remainder = if parent == b"/" {
        child.strip_prefix(b"/")?
    } else {
        let mut prefix = [0u8; MAX_PATH_BYTES];
        prefix[..parent.len()].copy_from_slice(parent);
        prefix[parent.len()] = b'/';
        child.strip_prefix(&prefix[..parent.len() + 1])?
    };
    if remainder.is_empty() {
        return None;
    }
    let (name, directory) = match remainder.split_once(|&byte| byte == b'/') {
        Some((name, rest)) => (name, !rest.is_empty()),
        None => (remainder, false),
    };
    Some((name, directory))
}

fn push_directory_entry(
    entries: &mut [DirectoryEntry; MAX_DIRECTORY_ENTRIES],
    count: &mut usize,
    name: &[u8],
    directory: bool,
) {
    if name.is_empty() || name.len() > 64 || *count == MAX_DIRECTORY_ENTRIES {
        return;
    }
    if entries[..*count]
        .iter()
        .any(|entry| equals_ascii_case(&entry.name[..entry.name_length], name))
    {
        return;
    }
    entries[*count].name[..name.len()].copy_from_slice(name);
    entries[*count].name_length = name.len();
    entries[*count].directory = directory;
    *count += 1;
}

pub fn canonicalize(path: &[u8]) -> Option<([u8; MAX_PATH_BYTES], usize)> {
    let normalized = normalize(path)?;
    Some((normalized.bytes, normalized.length))
}

fn normalize(path: &[u8]) -> Option<StoredPath> {
    if path.is_empty() || path.len() >= MAX_PATH_BYTES {
        return None;
    }
    let mut components: [[u8; 64]; 8] = [[0; 64]; 8];
    let mut lengths = [0usize; 8];
    let mut count = 0usize;
    for component in path.split(|&byte| byte == b'/') {
        if component.is_empty() || component == b"." {
            continue;
        }
        if component == b".." {
            count = count.saturating_sub(1);
            continue;
        }
        if component.len() > 64 || count == components.len() {
            return None;
        }
        components[count][..component.len()].copy_from_slice(component);
        lengths[count] = component.len();
        count += 1;
    }

    let mut normalized = StoredPath::empty();
    normalized.bytes[0] = b'/';
    normalized.length = 1;
    for index in 0..count {
        if normalized.length != 1 {
            if normalized.length + 1 >= MAX_PATH_BYTES {
                return None;
            }
            normalized.bytes[normalized.length] = b'/';
            normalized.length += 1;
        }
        if normalized.length + lengths[index] >= MAX_PATH_BYTES {
            return None;
        }
        normalized.bytes[normalized.length..normalized.length + lengths[index]]
            .copy_from_slice(&components[index][..lengths[index]]);
        normalized.length += lengths[index];
    }
    for byte in &mut normalized.bytes[..normalized.length] {
        byte.make_ascii_lowercase();
    }
    Some(normalized)
}

unsafe fn scan_directory(
    directory: *mut File,
    prefix: StoredPath,
    depth: usize,
    boot_services: &mut BootServices,
) -> Result<(), ()> {
    if depth >= MAX_DIRECTORY_DEPTH {
        return Ok(());
    }
    let directory = &mut *directory;
    if (directory.set_position)(directory, 0) != EFI_SUCCESS {
        return Err(());
    }

    let mut buffer = [0u8; 4096];
    loop {
        let mut buffer_size = buffer.len();
        let status = (directory.read)(directory, &mut buffer_size, buffer.as_mut_ptr().cast());
        if status != EFI_SUCCESS {
            return Err(());
        }
        if buffer_size == 0 {
            return Ok(());
        }

        let mut offset = 0usize;
        while offset < buffer_size {
            let record = buffer.get(offset..buffer_size).ok_or(())?;
            let info_size = read_u64(record, 0)? as usize;
            if info_size < 80 || info_size > record.len() {
                return Err(());
            }
            let attributes = read_u64(record, 72)?;
            let mut name_buffer = [0u8; 64];
            let name_length = utf16_name(record.get(80..info_size).ok_or(())?, &mut name_buffer)?;
            let name = &name_buffer[..name_length];
            offset += info_size;
            if name == b"." || name == b".." {
                continue;
            }
            let child_path = join_path(prefix, name)?;
            let child = open_child(directory, name)?;
            if attributes & EFI_FILE_DIRECTORY != 0 {
                scan_directory(child, child_path, depth + 1, boot_services)?;
            } else {
                load_file(child, child_path, boot_services)?;
            }
            let _ = ((*child).close)(child);
        }
    }
}

unsafe fn open_child(directory: &mut File, name: &[u8]) -> Result<*mut File, ()> {
    let mut wide_name = [0u16; 65];
    for (index, &byte) in name.iter().enumerate() {
        if byte == 0 || byte == b'/' || byte == b'\\' {
            return Err(());
        }
        wide_name[index] = byte as u16;
    }
    let mut child: *mut File = core::ptr::null_mut();
    if (directory.open)(
        directory,
        &mut child,
        wide_name.as_ptr(),
        EFI_FILE_MODE_READ,
        0,
    ) != EFI_SUCCESS
        || child.is_null()
    {
        return Err(());
    }
    Ok(child)
}

unsafe fn load_file(
    file: *mut File,
    path: StoredPath,
    boot_services: &mut BootServices,
) -> Result<(), ()> {
    if FILE_COUNT == MAX_FILES || TOTAL_BYTES >= MAX_TOTAL_BYTES {
        return Ok(());
    }
    let file = &mut *file;
    let mut info_buffer = [0u8; 512];
    let mut info_size = info_buffer.len();
    if (file.get_info)(
        file,
        &FILE_INFO_GUID,
        &mut info_size,
        info_buffer.as_mut_ptr().cast(),
    ) != EFI_SUCCESS
    {
        return Err(());
    }
    let file_size = read_u64(&info_buffer[..info_size], 8)? as usize;
    if file_size == 0 {
        return Ok(());
    }
    if file_size > MAX_FILE_BYTES || file_size > MAX_TOTAL_BYTES - TOTAL_BYTES {
        return Ok(());
    }

    let mut address: *mut core::ffi::c_void = core::ptr::null_mut();
    if (boot_services.allocate_pool())(MemoryType::LoaderData, file_size, &mut address)
        != EFI_SUCCESS
        || address.is_null()
    {
        return Err(());
    }
    if (file.set_position)(file, 0) != EFI_SUCCESS {
        let _ = (boot_services.free_pool())(address);
        return Err(());
    }
    let mut read_size = file_size;
    let status = (file.read)(file, &mut read_size, address);
    if status != EFI_SUCCESS || read_size != file_size {
        let _ = (boot_services.free_pool())(address);
        return Err(());
    }
    add_file(path.as_slice(), address.cast::<u8>(), file_size)?;
    Ok(())
}

fn join_path(mut prefix: StoredPath, name: &[u8]) -> Result<StoredPath, ()> {
    if prefix.length == 0 {
        prefix.bytes[0] = b'/';
        prefix.length = 1;
    }
    if prefix.length + 1 + name.len() >= MAX_PATH_BYTES {
        return Err(());
    }
    if prefix.length != 0 {
        prefix.bytes[prefix.length] = b'/';
        prefix.length += 1;
    }
    prefix.bytes[prefix.length..prefix.length + name.len()].copy_from_slice(name);
    prefix.length += name.len();
    Ok(prefix)
}

fn utf16_name(bytes: &[u8], output: &mut [u8; 64]) -> Result<usize, ()> {
    if bytes.len() < 2 {
        return Err(());
    }
    let mut output_length = 0usize;
    let mut offset = 0usize;
    while offset + 1 < bytes.len() {
        let code = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
        if code == 0 {
            return Ok(output_length);
        }
        if code > 0x7f || output_length == output.len() {
            return Err(());
        }
        output[output_length] = code as u8;
        output_length += 1;
        offset += 2;
    }
    Err(())
}

fn find_file(path: &[u8]) -> Option<StoredFile> {
    unsafe {
        for file in &FILES[..FILE_COUNT] {
            if equals_ascii_case(file.path.as_slice(), path) {
                return Some(*file);
            }
        }
    }
    if path == b"/init" {
        return find_file(b"/libos/init");
    }
    if path.starts_with(b"/lib/") || path.starts_with(b"/lib64/") {
        let name = path.rsplit(|&byte| byte == b'/').next()?;
        let mut alias = [0u8; 13];
        let alias = short_library_alias(name, &mut alias)?;
        let mut candidate = [0u8; 18];
        candidate[..7].copy_from_slice(b"/LIBOS/");
        candidate[7..7 + alias.len()].copy_from_slice(alias);
        return find_file(&candidate[..7 + alias.len()]);
    }
    None
}

fn short_library_alias<'a>(name: &[u8], buffer: &'a mut [u8; 13]) -> Option<&'a [u8]> {
    let lower = name.iter().map(|byte| byte.to_ascii_lowercase());
    let mut lowered = [0u8; 64];
    let mut length = 0usize;
    for byte in lower {
        if length == lowered.len() {
            return None;
        }
        lowered[length] = byte;
        length += 1;
    }
    let name = &lowered[..length];
    let alias: &[u8] = if name.starts_with(b"ld-") || name.starts_with(b"ld.") {
        b"LD.SO"
    } else if name.starts_with(b"libc") {
        b"LIBC.SO"
    } else if name.starts_with(b"libm") {
        b"LIBM.SO"
    } else if name.starts_with(b"libpthread") {
        b"LIBPTHR.SO"
    } else if name.starts_with(b"libdl") {
        b"LIBDL.SO"
    } else if name.starts_with(b"librt") {
        b"LIBRT.SO"
    } else if name.starts_with(b"libgcc_s") {
        b"LIBGCC.SO"
    } else {
        let stem = name.split(|&byte| byte == b'.').next()?;
        if stem.len() < 3 || !stem.starts_with(b"lib") || stem.len() > 8 {
            return None;
        }
        buffer[..stem.len()].copy_from_slice(stem);
        for byte in &mut buffer[..stem.len()] {
            byte.make_ascii_uppercase();
        }
        buffer[stem.len()] = b'.';
        buffer[stem.len() + 1] = b'S';
        buffer[stem.len() + 2] = b'O';
        return Some(&buffer[..stem.len() + 3]);
    };
    buffer[..alias.len()].copy_from_slice(alias);
    Some(&buffer[..alias.len()])
}

fn equals_ascii_case(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn add_file(path: &[u8], data: *const u8, length: usize) -> Result<(), ()> {
    let normalized = normalize(path).ok_or(())?;
    unsafe {
        if FILE_COUNT >= MAX_FILES || TOTAL_BYTES + length > MAX_TOTAL_BYTES {
            return Err(());
        }
        FILES[FILE_COUNT] = StoredFile {
            path: normalized,
            data,
            length,
        };
        FILE_COUNT += 1;
        TOTAL_BYTES += length;
    }
    Ok(())
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, ()> {
    let data = bytes.get(offset..offset + 8).ok_or(())?;
    Ok(u64::from_le_bytes(data.try_into().map_err(|_| ())?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_relative_paths_and_parent_components() {
        let path = normalize(b"lib/../lib64/./ld-linux.so").unwrap();
        assert_eq!(path.as_slice(), b"/lib64/ld-linux.so");
        assert_eq!(normalize(b"/").unwrap().as_slice(), b"/");
    }

    #[test]
    fn creates_fat_aliases_for_common_libraries() {
        let mut alias = [0; 13];
        assert_eq!(
            short_library_alias(b"libc.so.6", &mut alias),
            Some(b"LIBC.SO".as_slice())
        );
        assert_eq!(
            short_library_alias(b"ld-musl-x86_64.so.1", &mut alias),
            Some(b"LD.SO".as_slice())
        );
    }
}
