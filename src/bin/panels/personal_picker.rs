use iced::futures::channel::oneshot;
use std::path::PathBuf;

type Selection = Result<Option<PathBuf>, String>;

#[derive(Clone, Copy, Debug)]
pub(super) enum Choice {
    Preview,
    Export,
    WorkspacePath,
}

#[cfg(target_os = "macos")]
pub(super) fn picker(choice: Choice) -> Result<oneshot::Receiver<Selection>, String> {
    use block2::RcBlock;
    use objc2::{MainThreadMarker, Message};
    use objc2_app_kit::{
        NSModalResponse, NSModalResponseCancel, NSModalResponseOK, NSOpenPanel, NSSavePanel,
    };
    use objc2_foundation::NSString;
    use std::cell::RefCell;
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;

    let main = MainThreadMarker::new().ok_or("无法在当前线程打开系统文件窗口。")?;
    let open;
    let save_panel;
    let panel: &NSSavePanel = if matches!(choice, Choice::Export) {
        save_panel = NSSavePanel::savePanel(main);
        save_panel.setTitle(Some(&NSString::from_str("导出本地笔记（新文件）")));
        save_panel.setNameFieldStringValue(&NSString::from_str("SwarmBot 笔记.md"));
        &save_panel
    } else {
        open = NSOpenPanel::openPanel(main);
        let workspace = matches!(choice, Choice::WorkspacePath);
        open.setTitle(Some(&NSString::from_str(if workspace {
            "选择群绑定工作区内的文件或目录"
        } else {
            "选择文件做只读预览"
        })));
        open.setResolvesAliases(false);
        open.setCanChooseDirectories(workspace);
        open.setCanChooseFiles(true);
        open.setAllowsMultipleSelection(false);
        &open
    };
    panel.setCanCreateDirectories(false);
    let (tx, rx) = oneshot::channel();
    let tx = RefCell::new(Some(tx));
    // Keep the native panel alive until the completion callback receives its URL.
    let owned = panel.retain();
    let callback = RcBlock::new(move |code: NSModalResponse| {
        let result = if code == NSModalResponseOK {
            owned
                .URL()
                .filter(|url| url.isFileURL())
                .map(|url| {
                    // The URL owns the NUL-terminated path during this copy.
                    let bytes = unsafe { CStr::from_ptr(url.fileSystemRepresentation().as_ptr()) }
                        .to_bytes();
                    Some(PathBuf::from(OsStr::from_bytes(bytes)))
                })
                .ok_or_else(|| "系统文件窗口未返回本地文件路径。".into())
        } else if code == NSModalResponseCancel {
            Ok(None)
        } else {
            Err("系统文件窗口未能完成本次选择。".into())
        };
        if let Some(tx) = tx.borrow_mut().take() {
            let _ = tx.send(result);
        }
    });
    panel.beginWithCompletionHandler(&callback);
    Ok(rx)
}

#[cfg(not(target_os = "macos"))]
pub(super) fn picker(_: Choice) -> Result<oneshot::Receiver<Selection>, String> {
    Err("原生选文件与导出窗口仅在 macOS 版提供。".into())
}
