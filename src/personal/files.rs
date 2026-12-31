//! Desktop-only file operations. Call only with a user-selected native panel path.
//! Office preview reads selected OOXML parts as text, without extracting or executing them.

use super::{store, MAX_NOTE};
use crate::storage::{validate_data_dir, ApiError, ApiResult};
use quick_xml::{events::Event, Reader, XmlVersion};
use std::io::{self, Cursor, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use zip::ZipArchive;

const FILE_LIMIT: u64 = 16 * 1024 * 1024;
const XML_LIMIT: u64 = 512 * 1024;
const CHAR_LIMIT: usize = 8_000;
const PART_LIMIT: usize = 12;

#[derive(Debug, Clone)]
pub struct Preview {
    pub name: String,
    pub text: String,
    pub truncated: bool,
}

fn failure(err: impl std::fmt::Display) -> ApiError {
    ApiError::new("PERSONAL_FILE_ERROR", err.to_string())
}

fn checked_file(data_dir: &Path, path: &Path) -> ApiResult<PathBuf> {
    let path = validate_data_dir(path)?;
    if path.starts_with(data_dir) {
        return Err(failure("个人文件工具不访问 SwarmBot 的私有运行目录。"));
    }
    Ok(path)
}

/// Read only; no external link resolution, no shell and no mutation of the source.
pub fn preview(data_dir: &Path, selected: &Path) -> ApiResult<Preview> {
    read_selected_text(data_dir, selected, XML_LIMIT, CHAR_LIMIT, PART_LIMIT, true)
}

/// Extract up to `max_bytes` UTF-8 text (or Office OOXML text) for large group attachments.
pub(crate) fn extract_attachment_text(
    data_dir: &Path,
    selected: &Path,
    max_bytes: usize,
) -> ApiResult<Preview> {
    read_selected_text(data_dir, selected, FILE_LIMIT, max_bytes, 128, false)
}

fn read_selected_text(
    data_dir: &Path,
    selected: &Path,
    xml_limit: u64,
    limit: usize,
    part_limit: usize,
    by_chars: bool,
) -> ApiResult<Preview> {
    let path = checked_file(data_dir, selected)?;
    let leaf = path
        .file_name()
        .ok_or_else(|| failure("请选择普通文件。"))?;
    let parent = path.parent().ok_or_else(|| failure("请选择普通文件。"))?;
    let dir = store::open_dir(parent).map_err(failure)?;
    let file = store::open_at(
        &dir,
        &store::name(leaf).map_err(failure)?,
        libc::O_RDONLY | libc::O_NONBLOCK,
        0,
    )
    .map_err(failure)?;
    let meta = file.metadata().map_err(failure)?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > FILE_LIMIT {
        return Err(failure("仅能预览 16 MiB 以内、不含链接的普通文件。"));
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(failure)?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Err(failure("文件超过预览上限（16 MiB）。"));
    }
    let (mut text, parts_clipped) = match ext.as_str() {
        "txt" | "md" | "csv" | "tsv" | "log" | "json" => {
            let text = String::from_utf8(bytes).map_err(|_| failure("文本需要 UTF-8 编码。"))?;
            (text.trim_start_matches('\u{feff}').to_owned(), false)
        }
        "docx" | "pptx" | "xlsx" => office_with_limits(&bytes, &ext, xml_limit, limit, part_limit)?,
        _ => {
            return Err(failure(
                "支持 UTF-8 文本（TXT / MD / CSV / TSV / LOG / JSON）与 DOCX / PPTX / XLSX。",
            ))
        }
    };
    let clipped = if by_chars {
        let mut chars = text.chars();
        let taken = chars.by_ref().take(limit).collect::<String>();
        let more = chars.next().is_some();
        text = taken;
        more
    } else if text.len() > limit {
        let mut end = limit;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        true
    } else {
        false
    };
    Ok(Preview {
        name: leaf.to_string_lossy().into_owned(),
        text,
        truncated: parts_clipped || clipped,
    })
}

/// Export to a new file selected by the user. Publication is exclusive; never truncates an existing file.
pub fn export_note(data_dir: &Path, selected: &Path, text: &str) -> ApiResult<()> {
    if text.len() > MAX_NOTE {
        return Err(failure(format!("笔记不得超过 {MAX_NOTE} 字节。")));
    }
    let path = checked_file(data_dir, selected)?;
    let leaf = path
        .file_name()
        .ok_or_else(|| failure("请选择新的导出文件。"))?;
    let parent = path
        .parent()
        .ok_or_else(|| failure("请选择新的导出文件。"))?;
    let target = store::name(leaf).map_err(failure)?;
    let dir = store::open_dir(parent).map_err(failure)?;
    let temp = store::name(std::ffi::OsStr::new(&format!(
        ".swarmbot-{}.tmp",
        crate::new_uuid()
    )))
    .map_err(failure)?;
    let fd = dir.as_raw_fd();
    let mut file = store::open_at(
        &dir,
        &temp,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        0o600,
    )
    .map_err(failure)?;
    let result = file
        .write_all(text.as_bytes())
        .and_then(|_| file.sync_all())
        .and_then(|_| {
            if unsafe { libc::linkat(fd, temp.as_ptr(), fd, target.as_ptr(), 0) } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        });
    if unsafe { libc::unlinkat(fd, temp.as_ptr(), 0) } != 0 {
        return Err(failure(format!(
            "无法清理导出的临时副本；请先检查目标文件：{}",
            io::Error::last_os_error()
        )));
    }
    result.map_err(|err| {
        if err.kind() == io::ErrorKind::AlreadyExists {
            failure("目标已存在；导出未覆盖，请选择新文件名。")
        } else {
            failure(err)
        }
    })?;
    dir.sync_all().map_err(|err| {
        failure(format!(
            "导出文件已创建，但保存目录同步失败；请先检查目标文件：{err}"
        ))
    })
}

pub(crate) fn office(bytes: &[u8], ext: &str) -> ApiResult<(String, bool)> {
    office_with_limits(bytes, ext, XML_LIMIT, CHAR_LIMIT, PART_LIMIT)
}

pub(crate) fn office_with_limits(
    bytes: &[u8],
    ext: &str,
    xml_limit: u64,
    char_limit: usize,
    part_limit: usize,
) -> ApiResult<(String, bool)> {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(failure)?;
    if ext == "docx" {
        let bytes = xml_part_with_limit(&mut zip, "word/document.xml", xml_limit)?;
        return Ok((paragraphs(&bytes)?, false));
    }
    let (prefix, heading) = if ext == "pptx" {
        ("ppt/slides/slide", "幻灯片")
    } else {
        ("xl/worksheets/sheet", "工作表")
    };
    let mut parts: Vec<_> = zip
        .file_names()
        .filter_map(|name| {
            let number = name
                .strip_prefix(prefix)?
                .strip_suffix(".xml")?
                .parse::<u32>()
                .ok()?;
            Some((number, name.to_owned()))
        })
        .collect();
    if parts.is_empty() {
        return Err(failure("Office 文件没有可预览的工作表或幻灯片。"));
    }
    parts.sort_unstable();
    let shared = if ext == "xlsx" && zip.file_names().any(|name| name == "xl/sharedStrings.xml") {
        groups(
            &xml_part_with_limit(&mut zip, "xl/sharedStrings.xml", xml_limit)?,
            b"si",
        )?
    } else {
        Vec::new()
    };
    let mut out = String::new();
    let clipped = parts.len() > part_limit;
    for (number, name) in parts.into_iter().take(part_limit) {
        let bytes = xml_part_with_limit(&mut zip, &name, xml_limit)?;
        let part = if ext == "xlsx" {
            sheet_with_limit(&bytes, &shared, char_limit)?
        } else {
            paragraphs(&bytes)?
        };
        out.push_str(&format!("{heading} {number}\n{part}\n\n"));
        if out.chars().take(char_limit.saturating_add(1)).count() > char_limit {
            return Ok((out, true));
        }
    }
    Ok((out, clipped))
}

fn xml_part_with_limit(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    limit: u64,
) -> ApiResult<Vec<u8>> {
    let file = zip.by_name(name).map_err(failure)?;
    let too_large = || failure(format!("文档的 {name} 部分超过只读预览上限。"));
    if file.size() > limit {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(failure)?;
    if bytes.len() as u64 > limit {
        return Err(too_large());
    }
    Ok(bytes)
}

fn append(out: &mut String, event: Event<'_>) -> ApiResult<()> {
    match event {
        Event::Text(text) => out.push_str(&text.xml10_content().map_err(failure)?),
        Event::CData(text) => out.push_str(&text.xml10_content().map_err(failure)?),
        Event::GeneralRef(reference) => {
            if let Some(ch) = reference.resolve_char_ref().map_err(failure)? {
                out.push(ch);
            } else {
                out.push_str(match &*reference {
                    b"amp" => "&",
                    b"lt" => "<",
                    b"gt" => ">",
                    b"quot" => "\"",
                    b"apos" => "'",
                    _ => return Err(failure("Office 文档包含不支持的 XML 实体。")),
                });
            }
        }
        _ => {}
    }
    Ok(())
}

fn groups(bytes: &[u8], group: &[u8]) -> ApiResult<Vec<String>> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().expand_empty_elements = true;
    let mut result = Vec::new();
    let mut current = None::<String>;
    let mut in_text = false;
    loop {
        match reader.read_event().map_err(failure)? {
            Event::Start(el) if el.local_name().as_ref() == group => current = Some(String::new()),
            Event::Start(el) if el.local_name().as_ref() == b"t" => in_text = true,
            Event::End(el) if el.local_name().as_ref() == b"t" => in_text = false,
            Event::End(el) if el.local_name().as_ref() == group => {
                if let Some(text) = current.take() {
                    result.push(text);
                }
            }
            Event::Start(el) if matches!(el.local_name().as_ref(), b"br" | b"tab") => {
                if let Some(out) = &mut current {
                    out.push(if el.local_name().as_ref() == b"br" {
                        '\n'
                    } else {
                        '\t'
                    });
                }
            }
            Event::DocType(_) => return Err(failure("预览不处理含 DTD 的 Office 文档。")),
            Event::Eof => return Ok(result),
            event if in_text => {
                if let Some(out) = &mut current {
                    append(out, event)?;
                }
            }
            _ => {}
        }
    }
}

fn paragraphs(bytes: &[u8]) -> ApiResult<String> {
    Ok(groups(bytes, b"p")?.join("\n"))
}

fn sheet_with_limit(bytes: &[u8], shared: &[String], char_limit: usize) -> ApiResult<String> {
    let mut reader = Reader::from_reader(bytes);
    reader.config_mut().expand_empty_elements = true;
    let mut out = String::new();
    let mut cell = String::new();
    let mut address = String::new();
    let mut shared_cell = false;
    let mut in_value = false;
    loop {
        match reader.read_event().map_err(failure)? {
            Event::Start(el) if el.local_name().as_ref() == b"c" => {
                address.clear();
                cell.clear();
                shared_cell = false;
                for attr in el.attributes() {
                    let attr = attr.map_err(failure)?;
                    match attr.key.as_ref() {
                        b"t" => shared_cell = attr.value.as_ref() == b"s",
                        b"r" => {
                            address = attr
                                .decoded_and_normalized_value(
                                    XmlVersion::Implicit1_0,
                                    reader.decoder(),
                                )
                                .map_err(failure)?
                                .into_owned()
                        }
                        _ => {}
                    }
                }
            }
            Event::Start(el) if matches!(el.local_name().as_ref(), b"v" | b"t") => in_value = true,
            Event::End(el) if matches!(el.local_name().as_ref(), b"v" | b"t") => in_value = false,
            Event::End(el) if el.local_name().as_ref() == b"c" && !cell.is_empty() => {
                let value = if shared_cell {
                    cell.trim()
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| shared.get(i))
                        .map(String::as_str)
                        .ok_or_else(|| failure("工作表引用了不存在的共享字符串。"))?
                } else {
                    &cell
                };
                if !address.is_empty() {
                    out.push_str(&address);
                    out.push_str(": ");
                }
                out.push_str(value);
                out.push_str("    ");
                if out.len() > char_limit.saturating_mul(4) {
                    return Ok(out);
                }
            }
            Event::End(el) if el.local_name().as_ref() == b"row" => out.push('\n'),
            Event::DocType(_) => return Err(failure("预览不处理含 DTD 的 Office 文档。")),
            Event::Eof => return Ok(out),
            event if in_value => append(&mut cell, event)?,
            _ => {}
        }
    }
}
