use std::{
    ffi::OsStr,
    fs,
    io::{self, ErrorKind},
};

use objc2_foundation::{NSFileManager, NSString, NSURL};

use crate::files::Found;

const NO_SUCH_FILE: isize = 4;
const NO_PERMISSION: isize = 513;
const NO_TRASH: isize = 3328;

pub fn send(folder: &Found, name: &OsStr) -> io::Result<()> {
    let path = folder.real.join(name);
    let is_folder = fs::symlink_metadata(&path)?.is_dir();
    let text = NSString::from_str(path.to_str().ok_or(ErrorKind::InvalidFilename)?);
    let url = NSURL::fileURLWithPath_isDirectory(&text, is_folder);
    let sent = NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, None);
    sent.map_err(|error| match error.code() {
        NO_TRASH => ErrorKind::Unsupported.into(),
        NO_SUCH_FILE => ErrorKind::NotFound.into(),
        NO_PERMISSION => ErrorKind::PermissionDenied.into(),
        _ => io::Error::other(error.localizedDescription().to_string()),
    })
}
