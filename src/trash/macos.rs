use super::*;

#[cfg(target_os = "macos")]
pub(super) fn platform_move_to_trash(path: &Path) -> Result<PathBuf, TrashMoveError> {
    macos_move_to_trash(path)
}

#[cfg(target_os = "macos")]
fn macos_move_to_trash(path: &Path) -> Result<PathBuf, TrashMoveError> {
    use objc::{
        class, msg_send,
        runtime::{Object, BOOL, YES},
        sel, sel_impl,
    };
    use std::os::unix::ffi::OsStrExt;

    #[link(name = "Foundation", kind = "framework")]
    extern "C" {}

    type Id = *mut Object;
    let nil: Id = std::ptr::null_mut();

    unsafe {
        let pool: Id = msg_send![class!(NSAutoreleasePool), alloc];
        let pool: Id = msg_send![pool, init];
        let result = (|| {
            let manager: Id = msg_send![class!(NSFileManager), defaultManager];
            let bytes = path.as_os_str().as_bytes();
            if bytes.is_empty() {
                return Err(TrashMoveError::Failed("empty target path".to_string()));
            }
            let path_string: Id = msg_send![
                manager,
                stringWithFileSystemRepresentation: bytes.as_ptr()
                length: bytes.len()
            ];
            if path_string == nil {
                return Err(TrashMoveError::Failed(
                    "target path cannot be represented by Foundation".to_string(),
                ));
            }
            let url: Id = msg_send![class!(NSURL), fileURLWithPath: path_string];
            if url == nil {
                return Err(TrashMoveError::Failed(
                    "target path cannot be converted to a file URL".to_string(),
                ));
            }
            let mut resulting_url: Id = nil;
            let mut error: Id = nil;
            let success: BOOL = msg_send![
                manager,
                trashItemAtURL: url
                resultingItemURL: &mut resulting_url
                error: &mut error
            ];
            if success == YES && resulting_url != nil {
                let result_path: Id = msg_send![resulting_url, path];
                if result_path != nil {
                    let representation: *const std::ffi::c_char =
                        msg_send![result_path, fileSystemRepresentation];
                    if !representation.is_null() {
                        let bytes = std::ffi::CStr::from_ptr(representation).to_bytes();
                        use std::os::unix::ffi::OsStrExt as _;
                        return Ok(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)));
                    }
                }
                return Err(TrashMoveError::Failed(
                    "trash result URL has no file system path".to_string(),
                ));
            }
            let message = if error == nil {
                "trashItemAtURL failed without an error object".to_string()
            } else {
                let description: Id = msg_send![error, localizedDescription];
                let utf8: *const std::ffi::c_char = msg_send![description, UTF8String];
                if utf8.is_null() {
                    "trashItemAtURL failed".to_string()
                } else {
                    std::ffi::CStr::from_ptr(utf8)
                        .to_string_lossy()
                        .into_owned()
                }
            };
            Err(TrashMoveError::Failed(message))
        })();
        let _: () = msg_send![pool, drain];
        result
    }
}
