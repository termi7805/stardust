use std::{
    cell::Cell,
    ffi::OsStr,
    fs,
    io::{self, ErrorKind},
    rc::Rc,
    thread,
};

use winsafe::{
    CoCreateInstance, CoInitializeEx, HrResult, IBindCtx, IFileOperation,
    IFileOperationProgressSink, IShellItem, IUnknown, SHCreateItemFromParsingName, co, prelude::*,
};

use crate::files::Found;

pub fn send(folder: &Found, name: &OsStr) -> io::Result<()> {
    let path = folder.real.join(name);
    fs::symlink_metadata(&path)?;
    let path = path.into_os_string().into_string().map_err(|_| ErrorKind::InvalidFilename)?;
    let sent =
        thread::Builder::new().name("stardust-trash".into()).spawn(move || recycle(&path))?;
    match sent.join().map_err(|_| ErrorKind::Other)? {
        Ok(Sent::Recycled) => Ok(()),
        Ok(Sent::NoBin) => Err(ErrorKind::Unsupported.into()),
        Ok(Sent::Cancelled) => Err(ErrorKind::Interrupted.into()),
        Err(error) if error == co::HRESULT::E_ACCESSDENIED => {
            Err(ErrorKind::PermissionDenied.into())
        }
        Err(error) => Err(io::Error::other(error.to_string())),
    }
}

enum Sent {
    Recycled,
    NoBin,
    Cancelled,
}

fn recycle(path: &str) -> HrResult<Sent> {
    let _apartment = CoInitializeEx(co::COINIT::APARTMENTTHREADED | co::COINIT::DISABLE_OLE1DDE)?;
    let item: IShellItem = SHCreateItemFromParsingName(path, None::<&IBindCtx>)?;
    let sink = IFileOperationProgressSink::new_impl();
    let no_bin = Rc::new(Cell::new(false));
    let seen = no_bin.clone();
    sink.PreDeleteItem(move |how, _| match how.has(co::TSF::DELETE_RECYCLE_IF_POSSIBLE) {
        true => Ok(()),
        false => {
            seen.set(true);
            Err(co::HRESULT::E_ABORT.into())
        }
    });
    let operation: IFileOperation =
        CoCreateInstance(&co::CLSID::FileOperation, None::<&IUnknown>, co::CLSCTX::ALL)?;
    operation.SetOperationFlags(co::FOF::ALLOWUNDO | co::FOF::NO_UI | co::FOF::WANTNUKEWARNING)?;
    operation.DeleteItem(&item, Some(&sink))?;
    let done = operation.PerformOperations();
    if no_bin.get() {
        return Ok(Sent::NoBin);
    }
    done?;
    match operation.GetAnyOperationsAborted()? {
        true => Ok(Sent::Cancelled),
        false => Ok(Sent::Recycled),
    }
}
