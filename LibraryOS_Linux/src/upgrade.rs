use core::cmp::Ordering;

use crate::{console, installer, sha256, uefi::SimpleTextInputProtocol, vfs};

pub const DEFAULT_PACKAGE: &[u8] = b"/LIBOS/UPDATE.BIN";
const MAGIC: &[u8; 8] = b"LIBOSUP1";
const HEADER_SIZE: usize = 48;
// Installation adds UPDATE.BIN to the 64-file VFS and installer-plan limit.
const MAX_PACKAGE_FILES: usize = 63;
const MAX_VERSION_LENGTH: usize = 32;

#[derive(Clone, Copy)]
pub struct PackageFile<'a> {
    pub name: &'a [u8],
    pub data: &'a [u8],
}

#[derive(Clone, Copy)]
pub struct Package<'a> {
    version: &'a [u8],
    body: &'a [u8],
    count: usize,
    bytes: &'a [u8],
}

impl<'a> Package<'a> {
    pub fn version(&self) -> &'a [u8] {
        self.version
    }

    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    pub fn files(&self) -> impl Iterator<Item = PackageFile<'a>> + '_ {
        let mut body = self.body;
        let mut remaining = self.count;
        core::iter::from_fn(move || {
            if remaining == 0 {
                return None;
            }
            remaining -= 1;
            let name_length = usize::from(*body.first()?);
            body = &body[1..];
            let name = body.get(..name_length)?;
            body = &body[name_length..];
            let length_bytes = body.get(..4)?;
            let data_length = u32::from_le_bytes([
                length_bytes[0],
                length_bytes[1],
                length_bytes[2],
                length_bytes[3],
            ]) as usize;
            body = &body[4..];
            let data = body.get(..data_length)?;
            body = &body[data_length..];
            Some(PackageFile { name, data })
        })
    }

    pub fn file(&self, name: &[u8]) -> Option<PackageFile<'a>> {
        self.files()
            .find(|file| file.name.eq_ignore_ascii_case(name))
    }
}

pub fn parse<'a>(data: &'a [u8]) -> Result<Package<'a>, &'static str> {
    if data.len() < HEADER_SIZE || &data[..8] != MAGIC {
        return Err("invalid update package header");
    }
    let version_length = read_u16(data, 8) as usize;
    let file_count = read_u16(data, 10) as usize;
    let body_length = read_u32(data, 12)? as usize;
    if version_length == 0
        || version_length > MAX_VERSION_LENGTH
        || file_count == 0
        || file_count > MAX_PACKAGE_FILES
    {
        return Err("invalid update package counts");
    }
    let version_start = HEADER_SIZE;
    let version_end = version_start + version_length;
    let body_end = version_end
        .checked_add(body_length)
        .ok_or("update package size overflow")?;
    if body_end != data.len() {
        return Err("update package size does not match its header");
    }
    let version = &data[version_start..version_end];
    if !valid_version(version) {
        return Err("update package has an invalid version");
    }
    let body = &data[version_end..body_end];
    if sha256::digest(&data[HEADER_SIZE..body_end]) != data[16..48] {
        return Err("update package checksum mismatch");
    }

    let mut seen_names = [[0u8; 12]; MAX_PACKAGE_FILES];
    let mut seen_lengths = [0usize; MAX_PACKAGE_FILES];
    let mut offset = 0usize;
    for (seen_count, _) in (0..file_count).enumerate() {
        let name_length = *body.get(offset).ok_or("truncated update package")? as usize;
        offset += 1;
        if name_length == 0 || name_length > 12 {
            return Err("invalid update package file name");
        }
        let name_end = offset + name_length;
        let name = body
            .get(offset..name_end)
            .ok_or("truncated update package")?;
        offset = name_end;
        if name.contains(&b'/') || name.contains(&b'\\') {
            return Err("invalid update package file name");
        }
        let data_length = read_u32(body, offset)? as usize;
        offset += 4;
        let data_end = offset
            .checked_add(data_length)
            .ok_or("update package size overflow")?;
        let file_data = body
            .get(offset..data_end)
            .ok_or("truncated update package")?;
        offset = data_end;
        if file_data.is_empty() {
            return Err("update package contains an empty file");
        }
        if (0..seen_count).any(|index| {
            seen_lengths[index] == name_length
                && seen_names[index][..name_length].eq_ignore_ascii_case(name)
        }) {
            return Err("update package contains duplicate file names");
        }
        seen_names[seen_count][..name_length].copy_from_slice(name);
        seen_lengths[seen_count] = name_length;
    }
    if offset != body.len() {
        return Err("update package has trailing data");
    }
    let package = Package {
        version,
        body,
        count: file_count,
        bytes: data,
    };
    if package.file(b"BOOTX64.EFI").is_none() || package.file(b"INIT").is_none() {
        return Err("update package is missing required boot files");
    }
    let version_file = package
        .file(b"VERSION")
        .ok_or("update package is missing VERSION")?;
    if version_file.data != version {
        return Err("update package version does not match VERSION");
    }
    if package.file(b"UPDATE.BIN").is_some() {
        return Err("update package cannot contain itself");
    }
    Ok(package)
}

pub fn compare_versions(left: &[u8], right: &[u8]) -> Ordering {
    let mut left = left.split(|&byte| byte == b'.');
    let mut right = right.split(|&byte| byte == b'.');
    loop {
        match (left.next(), right.next()) {
            (Some(a), Some(b)) => {
                let ordering = version_component(a).cmp(&version_component(b));
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => return Ordering::Equal,
        }
    }
}

pub fn check(path: &[u8]) -> i64 {
    let Some(data) = vfs::lookup(path) else {
        console::write(b"update: package not found: ");
        console::write(path);
        console::write(b"\r\n");
        return 1;
    };
    let package = match parse(data) {
        Ok(package) => package,
        Err(message) => {
            console::write(b"update: ");
            console::write(message.as_bytes());
            console::write(b"\r\n");
            return 1;
        }
    };
    console::write(b"Current version: ");
    console::write(crate::version::VERSION);
    console::write(b"\r\nAvailable version: ");
    console::write(package.version());
    console::write(b"\r\n");
    match compare_versions(package.version(), crate::version::VERSION) {
        Ordering::Greater => console::write(b"A newer version is available.\r\n"),
        Ordering::Equal => console::write(b"The available package is the same version.\r\n"),
        Ordering::Less => console::write(b"The available package is older than this system.\r\n"),
    }
    console::write(b"Package checksum: verified (SHA-256; not digitally signed)\r\n");
    0
}

pub fn upgrade(package: &'static [u8], con_in: *mut SimpleTextInputProtocol) -> i64 {
    let parsed = match parse(package) {
        Ok(package) => package,
        Err(message) => {
            console::write(b"upgrade: ");
            console::write(message.as_bytes());
            console::write(b"\r\n");
            return 1;
        }
    };
    if compare_versions(parsed.version(), crate::version::VERSION) != Ordering::Greater {
        console::write(b"upgrade: the package is not newer than the running version\r\n");
        return 1;
    }
    console::write(b"Upgrade package: ");
    console::write(parsed.version());
    console::write(b" (SHA-256 verified)\r\n");
    installer::run_upgrade(con_in, parsed)
}

fn valid_version(version: &[u8]) -> bool {
    !version.is_empty()
        && version.len() <= MAX_VERSION_LENGTH
        && version
            .split(|&byte| byte == b'.')
            .all(|component| version_component_checked(component).is_some())
}

fn version_component_checked(component: &[u8]) -> Option<u64> {
    if component.is_empty() {
        return None;
    }
    component.iter().try_fold(0u64, |value, byte| {
        if !byte.is_ascii_digit() {
            return None;
        }
        value.checked_mul(10)?.checked_add(u64::from(*byte - b'0'))
    })
}

fn version_component(component: &[u8]) -> u64 {
    version_component_checked(component).unwrap_or(0)
}

fn read_u16(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([data[offset], data[offset + 1]])
}

fn read_u32(data: &[u8], offset: usize) -> Result<u32, &'static str> {
    let bytes = data
        .get(offset..offset + 4)
        .ok_or("truncated update package")?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[cfg(test)]
mod tests {
    use super::{compare_versions, parse};
    use crate::sha256;
    use core::cmp::Ordering;

    fn package(version: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        for (name, data) in [
            (b"BOOTX64.EFI".as_slice(), b"boot".as_slice()),
            (b"INIT".as_slice(), b"init".as_slice()),
            (b"VERSION".as_slice(), version),
        ] {
            body.push(name.len() as u8);
            body.extend_from_slice(name);
            body.extend_from_slice(&(data.len() as u32).to_le_bytes());
            body.extend_from_slice(data);
        }
        let mut output = Vec::new();
        output.extend_from_slice(b"LIBOSUP1");
        output.extend_from_slice(&(version.len() as u16).to_le_bytes());
        output.extend_from_slice(&3u16.to_le_bytes());
        output.extend_from_slice(&(body.len() as u32).to_le_bytes());
        output.extend_from_slice(&[0; 32]);
        output.extend_from_slice(version);
        output.extend_from_slice(&body);
        let checksum = sha256::digest(&output[48..]);
        output[16..48].copy_from_slice(&checksum);
        output
    }

    #[test]
    fn parses_and_verifies_packages() {
        let bytes = package(b"0.2.0");
        let parsed = parse(&bytes).unwrap();
        assert_eq!(parsed.version(), b"0.2.0");
        assert_eq!(parsed.file(b"init").unwrap().data, b"init");
    }

    #[test]
    fn rejects_corruption() {
        let mut bytes = package(b"0.2.0");
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        assert!(parse(&bytes).is_err());
    }

    #[test]
    fn rejects_body_only_checksums() {
        let mut bytes = package(b"0.2.0");
        let body_start = 48 + 5;
        let checksum = sha256::digest(&bytes[body_start..]);
        bytes[16..48].copy_from_slice(&checksum);
        assert!(parse(&bytes).is_err());
    }

    #[test]
    fn rejects_header_version_mismatch() {
        let mut bytes = package(b"0.2.0");
        bytes[48] = b'9';
        assert!(parse(&bytes).is_err());
    }

    #[test]
    fn rejects_malformed_versions() {
        for version in [b".1.0".as_slice(), b"1..0", b"1.", b"18446744073709551616"] {
            assert!(parse(&package(version)).is_err());
        }
    }

    #[test]
    fn compares_numeric_versions() {
        assert_eq!(compare_versions(b"0.10.0", b"0.9.9"), Ordering::Greater);
        assert_eq!(compare_versions(b"0.2", b"0.2.0"), Ordering::Less);
        assert_eq!(compare_versions(b"1.0", b"1.0"), Ordering::Equal);
    }
}
