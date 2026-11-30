pub const VERSION: &[u8] = env!("CARGO_PKG_VERSION").as_bytes();
pub const TITLE: &[u8] = concat!("LibraryOS ", env!("CARGO_PKG_VERSION")).as_bytes();
pub const UNAME_ALL: &[u8] = concat!("LibraryOS ", env!("CARGO_PKG_VERSION"), " x86_64").as_bytes();
pub const OS_RELEASE: &[u8] = concat!(
    "NAME=\"LibraryOS\"\nID=libraryos\nVERSION_ID=\"",
    env!("CARGO_PKG_VERSION"),
    "\"\nPRETTY_NAME=\"LibraryOS ",
    env!("CARGO_PKG_VERSION"),
    "\"\n",
)
.as_bytes();
