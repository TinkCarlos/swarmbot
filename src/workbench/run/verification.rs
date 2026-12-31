//! Closed verifier catalogue (v4 syntax checks + v5 isolated behavioral & compile checks).
//! A gate names a host-owned operation, never a model-supplied shell command.
use super::*;
use crate::workspace::ObjectiveGate;
use std::collections::BTreeMap;

const QUERY: &str = "验证授权文件";
const FRONTEND: &str = "/Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/swift-frontend";
const SWIFT_BIN: &str = "/Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/swift";
const DEVELOPER_DIR: &str = "/Applications/Xcode.app/Contents/Developer";

#[derive(Clone, Debug)]
pub(in crate::workbench) struct Preverified {
    gate_id: String,
    code: String,
    protected_digest: Option<String>,
    boundary_digest: Option<String>,
    env: String,
    duration_ms: u128,
    executed_tests: Option<u64>,
}

pub(super) struct PreverifyFailure {
    pub diagnostic: String,
    pub retryable: bool,
    pub write_receipt: Option<Value>,
}

fn non_retryable_verify_error(diag: &str) -> bool {
    [
        "0 项有效测试",
        "用户过滤匹配 0 项",
        "拒绝空测试假绿",
        "0 项执行",
        "XCTSkip",
        "skipped/todo",
        "GATE_UNPROVEN",
        "UNSAFE_PATH",
        "ZEROGROKD_REQUIRED",
        "已停止",
        "已取消",
        "超时",
        "异常终止",
        "P1 ",
        "P1 受保护",
        "拒绝覆盖受保护",
        "FILE_LIMIT",
        "WORKSPACE_CHANGED",
        "UNSUPPORTED_FILE",
        "可能包含凭据",
        "非文本",
        "二进制",
    ]
    .iter()
    .any(|k| diag.contains(k))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Check {
    SwiftParse,
    SwiftParseLibrary,
    Interface,
    SwiftTest(Option<String>),
    Cargo,
    RustTest(Option<String>),
    TypeScript,
    Vitest(Option<String>),
}

fn valid_swift_filter(f: &str) -> bool {
    !f.is_empty()
        && f.len() <= 128
        && f.as_bytes()[0].is_ascii_alphabetic()
        && !f.contains("..")
        && !f.contains("||")
        && !f.ends_with(['.', '/', '|'])
        && f.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b'|'))
}

fn valid_rust_filter(f: &str) -> bool {
    !f.is_empty()
        && f.len() <= 128
        && (f.as_bytes()[0].is_ascii_alphabetic() || f.as_bytes()[0] == b'_')
        && f.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':'))
}

fn valid_vitest_path(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 160
        && !p.starts_with('-')
        && (p.ends_with(".test.ts") || p.ends_with(".test.tsx"))
        && crate::workspace::validate_path(p).is_ok()
}

impl Check {
    pub(super) fn parse_id(raw: &str) -> std::result::Result<Self, &'static str> {
        match raw {
            "swift-parse" => Ok(Self::SwiftParse),
            "swift-parse-library" => Ok(Self::SwiftParseLibrary),
            "interface-check" => Ok(Self::Interface),
            "swift-test" => Ok(Self::SwiftTest(None)),
            "rust-check" => Ok(Self::Cargo),
            "rust-test" => Ok(Self::RustTest(None)),
            "ts-check" => Ok(Self::TypeScript),
            "vitest" => Ok(Self::Vitest(None)),
            _ if raw.starts_with("swift-test:") => {
                let f = &raw["swift-test:".len()..];
                if valid_swift_filter(f) {
                    Ok(Self::SwiftTest(Some(f.to_owned())))
                } else {
                    Err("GATE_UNPROVEN: swift-test 过滤参数含未授权字符")
                }
            }
            _ if raw.starts_with("rust-test:") => {
                let f = &raw["rust-test:".len()..];
                if valid_rust_filter(f) {
                    Ok(Self::RustTest(Some(f.to_owned())))
                } else {
                    Err("GATE_UNPROVEN: rust-test 过滤参数含未授权字符")
                }
            }
            _ if raw.starts_with("vitest:") => {
                let p = &raw["vitest:".len()..];
                if valid_vitest_path(p) {
                    Ok(Self::Vitest(Some(p.to_owned())))
                } else {
                    Err("GATE_UNPROVEN: vitest 目标测试路径无效")
                }
            }
            _ => Err("GATE_UNPROVEN: 未授权的验证命令或退出条件"),
        }
    }

    pub(super) fn gate_id(&self) -> String {
        match self {
            Self::SwiftParse => "swift-parse".into(),
            Self::SwiftParseLibrary => "swift-parse-library".into(),
            Self::Interface => "interface-check".into(),
            Self::SwiftTest(None) => "swift-test".into(),
            Self::SwiftTest(Some(f)) => format!("swift-test:{f}"),
            Self::Cargo => "rust-check".into(),
            Self::RustTest(None) => "rust-test".into(),
            Self::RustTest(Some(f)) => format!("rust-test:{f}"),
            Self::TypeScript => "ts-check".into(),
            Self::Vitest(None) => "vitest".into(),
            Self::Vitest(Some(p)) => format!("vitest:{p}"),
        }
    }

    pub(super) fn requires_v5(&self) -> bool {
        !matches!(self, Self::SwiftParse | Self::SwiftParseLibrary)
    }

    pub(super) fn title(&self) -> &'static str {
        match self {
            Self::SwiftParse | Self::SwiftParseLibrary => "宿主 Swift 语法检查",
            Self::Interface => "宿主文件与接口声明检查",
            Self::SwiftTest(_) => "宿主隔离 Swift 行为测试",
            Self::Cargo => "宿主隔离 Rust 编译检查",
            Self::RustTest(_) => "宿主隔离 Rust 定向测试",
            Self::TypeScript => "宿主隔离 TypeScript 类型检查",
            Self::Vitest(_) => "宿主隔离 Vitest 定向测试",
        }
    }

    pub(super) fn add_to(&self, policy: &mut WorkspacePolicy, v5: bool) -> Result<()> {
        if self.requires_v5() && !v5 {
            return Err("GATE_UNPROVEN: 扩展受控验证器要求开启 executionV5".into());
        }
        match command(policy, v5)? {
            Some(current) if &current != self => {
                return Err("INVALID_POLICY: 同轮宿主验证命令冲突".into())
            }
            None => policy.objective_gates.push(self.gate()),
            _ => (),
        }
        Ok(())
    }

    pub(super) fn gate(&self) -> ObjectiveGate {
        ObjectiveGate::CommandExit {
            gate_id: self.gate_id(),
            expected: 0,
        }
    }

    fn flags(&self) -> &'static [&'static str] {
        match self {
            Self::SwiftParse => &["-parse", "-diagnostic-style", "llvm"],
            Self::SwiftParseLibrary => {
                &["-parse", "-parse-as-library", "-diagnostic-style", "llvm"]
            }
            _ => &[],
        }
    }

    fn receipt_args(&self, ephemeral_swift: bool) -> Vec<String> {
        match self {
            Self::SwiftParse | Self::SwiftParseLibrary => {
                self.flags().iter().map(|s| (*s).to_owned()).collect()
            }
            Self::Interface => vec!["--stripped-symbol-and-scope".into()],
            Self::SwiftTest(filter) => {
                let mut args = vec!["test".to_owned()];
                match (filter, ephemeral_swift) {
                    (Some(f), true) => {
                        args.push("--filter".into());
                        args.push(format!("{f}|{}", acceptance::EPHEMERAL_SWIFT_SUITE));
                    }
                    (Some(f), false) => {
                        args.push("--filter".into());
                        args.push(f.clone());
                    }
                    (None, _) => {}
                }
                args
            }
            Self::Cargo => vec![
                "check".into(),
                "--offline".into(),
                "--locked".into(),
                "--message-format=short".into(),
            ],
            Self::RustTest(filter) => {
                let mut args = vec!["test".into(), "--offline".into(), "--locked".into()];
                if let Some(f) = filter {
                    args.push("--".into());
                    args.push(f.clone());
                }
                args
            }
            Self::TypeScript => vec!["--pretty".into(), "false".into(), "--noEmit".into()],
            Self::Vitest(path) => {
                let mut args = vec!["run".into()];
                if let Some(p) = path {
                    args.push(p.clone());
                }
                args
            }
        }
    }

    fn allowed_extension(&self, path: &str) -> bool {
        match self {
            Self::SwiftParse | Self::SwiftParseLibrary | Self::SwiftTest(_) => {
                path.ends_with(".swift")
            }
            Self::Cargo | Self::RustTest(_) => path.ends_with(".rs"),
            Self::TypeScript | Self::Vitest(_) => {
                [".ts", ".tsx", ".js", ".jsx", ".json", ".css"]
                    .iter()
                    .any(|ext| path.ends_with(ext))
            }
            Self::Interface => true,
        }
    }
}

impl Serialize for Check {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.gate_id())
    }
}

impl<'de> Deserialize<'de> for Check {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse_id(&raw).map_err(serde::de::Error::custom)
    }
}

pub(super) fn command(policy: &WorkspacePolicy, v5: bool) -> Result<Option<Check>> {
    let mut selected = None;
    for gate in &policy.objective_gates {
        if let ObjectiveGate::CommandExit { gate_id, expected } = gate {
            if *expected != 0 {
                return Err("GATE_UNPROVEN: 未授权的验证命令或退出条件".into());
            }
            let next = Check::parse_id(gate_id)?;
            if next.requires_v5() && !v5 {
                return Err("GATE_UNPROVEN: 扩展受控验证器要求开启 executionV5".into());
            }
            if selected.replace(next.clone()).is_some_and(|c| c != next) {
                return Err("INVALID_POLICY: 同轮宿主验证命令冲突".into());
            }
        }
    }
    Ok(selected)
}

fn resolve_trusted_tool(candidates: &[&str]) -> Result<PathBuf> {
    let uid = unsafe { libc::geteuid() };
    for raw in candidates {
        let p = Path::new(raw);
        let Ok(sym) = fs::symlink_metadata(p) else {
            continue;
        };
        if !(sym.uid() == 0 || sym.uid() == uid) {
            continue;
        }
        let Ok(m) = fs::metadata(p) else {
            continue;
        };
        if m.is_file() && (m.uid() == 0 || m.uid() == uid) && m.mode() & 0o022 == 0 {
            return Ok(p.to_path_buf());
        }
    }
    Err("GATE_UNPROVEN: 无法核实受控工具链可执行文件身份".into())
}

fn environment_for(check: &Check, cwd: &Path, node: &Path) -> Result<String> {
    match check {
        Check::SwiftParse | Check::SwiftParseLibrary => {
            let m = fs::symlink_metadata(FRONTEND)?;
            if !m.is_file() || m.mode() & 0o022 != 0 {
                return Err("GATE_UNPROVEN: 不能确认 Xcode 编译器身份".into());
            }
            Ok(sha256_hex(&serde_json::to_vec(&(
                "swift-parse-v1",
                FRONTEND,
                std::env::consts::ARCH,
                crate::os_proc::boot_id()?,
                m.dev(),
                m.ino(),
                m.len(),
                m.ctime(),
                m.ctime_nsec(),
                m.mtime(),
                m.mtime_nsec(),
            ))?))
        }
        Check::Interface => Ok(sha256_hex(&serde_json::to_vec(&(
            "interface-check-v5",
            std::env::consts::ARCH,
            crate::os_proc::boot_id()?,
        ))?)),
        Check::SwiftTest(_) => {
            let sym = fs::symlink_metadata(SWIFT_BIN)?;
            let m = fs::metadata(SWIFT_BIN)?;
            if sym.uid() != 0 || !m.is_file() || m.uid() != 0 || m.mode() & 0o022 != 0 {
                return Err("GATE_UNPROVEN: 不能确认 Xcode Swift 测试工具链身份".into());
            }
            Ok(sha256_hex(&serde_json::to_vec(&(
                "swift-test-v5",
                SWIFT_BIN,
                DEVELOPER_DIR,
                std::env::consts::ARCH,
                crate::os_proc::boot_id()?,
                m.dev(),
                m.ino(),
                m.len(),
                m.ctime(),
                m.ctime_nsec(),
                m.mtime(),
                m.mtime_nsec(),
            ))?))
        }
        Check::Cargo | Check::RustTest(_) => {
            let home_cargo = std::env::home_dir()
                .map(|h| h.join(".cargo/bin/cargo").to_string_lossy().into_owned())
                .unwrap_or_default();
            let cargo = resolve_trusted_tool(&[
                &home_cargo,
                "/opt/homebrew/bin/cargo",
                "/usr/local/bin/cargo",
            ])?;
            let m = fs::metadata(&cargo)?;
            Ok(sha256_hex(&serde_json::to_vec(&(
                "rust-verify-v5",
                cargo,
                std::env::consts::ARCH,
                crate::os_proc::boot_id()?,
                m.dev(),
                m.ino(),
                m.len(),
                m.mtime(),
                m.mtime_nsec(),
            ))?))
        }
        Check::TypeScript | Check::Vitest(_) => {
            let nm = fs::metadata(node)?;
            let uid = unsafe { libc::geteuid() };
            if !nm.is_file() || nm.mode() & 0o022 != 0 || !(nm.uid() == 0 || nm.uid() == uid) {
                return Err("GATE_UNPROVEN: 不能确认 Node 运行时身份".into());
            }
            let entry = if matches!(check, Check::TypeScript) {
                cwd.join("node_modules/typescript/bin/tsc")
            } else {
                cwd.join("node_modules/vitest/vitest.mjs")
            };
            let em = fs::metadata(&entry)
                .map_err(|_| "GATE_UNPROVEN: 工作区缺少本地 TypeScript 或 Vitest 入口")?;
            if !em.is_file() || em.mode() & 0o022 != 0 || !(em.uid() == 0 || em.uid() == uid) {
                return Err("GATE_UNPROVEN: 本地验证脚本权限或属主不安全".into());
            }
            let canon_cwd = cwd
                .canonicalize()
                .map_err(|_| "GATE_UNPROVEN: 无法核实工作区规范路径")?;
            let canon_entry = entry
                .canonicalize()
                .map_err(|_| "GATE_UNPROVEN: 无法核实本地验证入口规范路径")?;
            if !canon_entry.starts_with(&canon_cwd) {
                return Err("GATE_UNPROVEN: 本地验证脚本软链越出工作区边界".into());
            }
            Ok(sha256_hex(&serde_json::to_vec(&(
                "ts-verify-v5",
                node,
                std::env::consts::ARCH,
                crate::os_proc::boot_id()?,
                nm.dev(),
                nm.ino(),
                em.dev(),
                em.ino(),
                em.len(),
                em.mtime(),
            ))?))
        }
    }
}

type Files<'a> = BTreeMap<&'a str, &'a [u8]>;

fn parse(
    check: &Check,
    files: &Files<'_>,
    cancel: &AtomicBool,
    spawn: impl FnOnce(&mut Command) -> Result<Child>,
) -> Result<(i32, Option<String>, Option<u64>)> {
    if cancel.load(Ordering::SeqCst) {
        return Err("GATE_UNPROVEN: 已取消验证".into());
    }
    let tmp = execution::EmptyDir::create()?;
    let mut cmd = Command::new(FRONTEND);
    cmd.env_clear().current_dir(&tmp.0).args(check.flags());
    let mut aliases = BTreeMap::new();
    for (i, (&path, bytes)) in files.iter().enumerate() {
        let name = if Path::new(path)
            .file_name()
            .is_some_and(|s| s == "main.swift")
        {
            "main.swift".to_owned()
        } else {
            format!("input{i}.swift")
        };
        if aliases.insert(name.clone(), path).is_some() {
            return Err("GATE_FAILED: 不能批量解析多个 main.swift".into());
        }
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(tmp.0.join(&name))?
            .write_all(bytes)?;
        cmd.arg(name);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut process = Worker(Some(spawn(&mut cmd)?));
    let child = process.0.as_mut().unwrap();
    let mut pipe = child.stderr.take().unwrap();
    nonblocking(&pipe)?;
    let start = Instant::now();
    let mut log = Vec::new();
    let mut buffer = [0; 8192];
    let status = loop {
        if cancel.load(Ordering::SeqCst) || start.elapsed() > Duration::from_secs(10) {
            return Err("GATE_UNPROVEN: 宿主验证停止或超时".into());
        }
        match pipe.read(&mut buffer) {
            Ok(0) => {
                if let Some(status) = child.try_wait()? {
                    break status;
                }
            }
            Ok(n) => {
                log.extend_from_slice(&buffer[..n.min(65536 - log.len())]);
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
            Err(e) => return Err(e.into()),
        }
        thread::sleep(Duration::from_millis(5));
    };
    let code = status.code().ok_or("GATE_UNPROVEN: 验证进程异常终止")?;
    let diagnostic = String::from_utf8_lossy(&log).lines().find_map(|line| {
        let (pos, message) = line.split_once(": error: ")?;
        let mut parts = pos.split(':');
        let path = aliases.get(parts.next()?)?;
        let row = parts.next()?.parse::<usize>().ok()?;
        let column = parts.next()?.parse::<usize>().ok()?;
        let kind = if message.starts_with("expected ") {
            "缺少预期语法元素"
        } else if message.contains("top level") {
            "不允许顶层表达式或语句"
        } else if message.starts_with("unexpected ") {
            "意外的语法元素"
        } else {
            "Swift 语法错误"
        };
        Some(format!("{path}:{row}:{column} {kind}"))
    });
    Ok((code, diagnostic, None))
}

fn write_private_overlay_file(clone_root: &Path, rel: &str, bytes: &[u8]) -> Result<()> {
    crate::workspace::validate_path(rel).map_err(|e| format!("{}: {}", e.code, e.message))?;
    let parts: Vec<&str> = rel.split('/').collect();
    let mut cur = clone_root.to_path_buf();
    for &dir_part in &parts[..parts.len().saturating_sub(1)] {
        cur.push(dir_part);
        match fs::symlink_metadata(&cur) {
            Ok(m) if !m.file_type().is_symlink() && m.is_dir() => {}
            Ok(_) => return Err(format!("UNSAFE_PATH: 验证克隆目录非法：{rel}").into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::DirBuilder::new().mode(0o700).create(&cur)?;
            }
            Err(e) => return Err(e.into()),
        }
    }
    let target = cur.join(parts[parts.len() - 1]);
    if let Ok(existing) = fs::symlink_metadata(&target) {
        if existing.file_type().is_symlink() || !existing.is_file() {
            return Err(format!("UNSAFE_PATH: 验证克隆目标不是普通文件：{rel}").into());
        }
    }
    let tmp = cur.join(format!(".verify-tmp-{}", new_uuid()));
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?
        .write_all(bytes)?;
    if let Err(e) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

fn parse_xctest_case(line: &str) -> Option<(String, String, &'static str)> {
    let rest = line.trim().strip_prefix("Test Case '-[")?;
    let (ident, outcome) = rest.split_once("]' ")?;
    let kind = if outcome.starts_with("passed") {
        "passed"
    } else if outcome.starts_with("failed") {
        "failed"
    } else if outcome.starts_with("skipped") {
        "skipped"
    } else {
        return None;
    };
    let (target_suite, method) = ident.split_once(' ')?;
    let suite = target_suite.rsplit('.').next().unwrap_or(target_suite);
    let safe = |s: &str| !s.is_empty() && s.len() <= 96 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    (safe(suite) && safe(method)).then(|| (suite.to_owned(), method.to_owned(), kind))
}

fn sanitize_compile_location(log: &str, clone_root: &Path, label: &str) -> Option<String> {
    let prefix_a = format!("{}/", clone_root.display());
    let prefix_b = clone_root
        .canonicalize()
        .ok()
        .map(|p| format!("{}/", p.display()));
    for line in log.split(['\n', '\r']) {
        let (pos, swift6_msg) = if let Some((lhs, _)) = line.split_once(": error") {
            (lhs, None)
        } else if let Some((lhs, _)) = line.split_once("): error TS") {
            (lhs, None)
        } else if let Some(rest) = line.trim_start().strip_prefix("error: ") {
            // Swift 6 SwiftDriver emits `error: /abs/path/File.swift:row:col <message>`.
            let (loc, tail) = rest
                .split_once(char::is_whitespace)
                .map_or((rest, ""), |(l, t)| (l, t));
            (loc.trim_end_matches(':'), Some(tail))
        } else {
            continue;
        };
        let normalized = pos.trim().replace(['(', ','], ":");
        let mut parts = normalized.rsplitn(3, ':');
        let col = parts.next().and_then(|s| s.parse::<usize>().ok());
        let row = parts.next().and_then(|s| s.parse::<usize>().ok());
        let raw_file = parts.next();
        if let (Some(raw_file), Some(row), Some(col)) = (raw_file, row, col) {
            let rel = raw_file
                .strip_prefix(&prefix_a)
                .or_else(|| prefix_b.as_deref().and_then(|pb| raw_file.strip_prefix(pb)))
                .unwrap_or(raw_file);
            if crate::workspace::validate_path(rel).is_ok() {
                let hint = swift6_msg
                    .map(|msg| {
                        let lower_msg = msg.to_ascii_lowercase();
                        if lower_msg.contains("regex") || lower_msg.contains("bare slash") {
                            "（当前包未启用裸斜杠正则，请改用字符串分段或 UUID 校验）"
                        } else if lower_msg.contains("redeclaration") {
                            "（符号重复声明）"
                        } else if lower_msg.contains("cannot find") || lower_msg.contains("no member")
                        {
                            "（引用了未定义标识符或成员）"
                        } else if lower_msg.contains("cannot convert")
                            || lower_msg.contains("missing return")
                        {
                            "（类型不匹配或缺少返回值）"
                        } else {
                            ""
                        }
                    })
                    .unwrap_or("");
                return Some(format!("{rel}:{row}:{col} {label}{hint}"));
            }
        }
    }
    None
}

fn analyze_swift_test_output(
    code: i32,
    log: &str,
    clone_root: &Path,
    has_user_filter: bool,
    ephemeral_injected: bool,
) -> (i32, Option<String>, Option<u64>) {
    let mut passed = Vec::new();
    let mut failed = Vec::new();
    let mut skipped = 0usize;
    for line in log.lines() {
        if let Some((suite, method, kind)) = parse_xctest_case(line) {
            match kind {
                "passed" => passed.push((suite, method)),
                "failed" => failed.push((suite, method)),
                "skipped" => skipped += 1,
                _ => {}
            }
        }
    }
    let executed = (passed.len() + failed.len()) as u64;
    let no_match_banner = log.contains("No matching test cases were run");
    if code != 0 && executed == 0 && skipped == 0 && !no_match_banner {
        let detail = sanitize_compile_location(log, clone_root, "Swift 编译失败")
            .unwrap_or_else(|| "Swift 编译失败（未进入测试执行阶段）".into());
        return (code, Some(detail), Some(0));
    }
    if skipped > 0 {
        return (
            1,
            Some("检测到测试用例被跳过（XCTSkip），拒绝弱化测试契约".into()),
            Some(executed),
        );
    }
    let saw_ephemeral = passed
        .iter()
        .chain(&failed)
        .any(|(s, _)| s == acceptance::EPHEMERAL_SWIFT_SUITE);
    let saw_existing = passed
        .iter()
        .chain(&failed)
        .any(|(s, _)| s != acceptance::EPHEMERAL_SWIFT_SUITE);
    if executed == 0
        || no_match_banner
        || (ephemeral_injected && !saw_ephemeral)
        || (has_user_filter && ephemeral_injected && !saw_existing)
    {
        let detail = if has_user_filter && ephemeral_injected && !saw_existing && executed > 0 {
            format!(
                "未发现匹配的既有测试用例（用户过滤匹配 0 项，仅执行临时边界测试 {executed} 项），拒绝空测试假绿"
            )
        } else {
            "未发现或未执行匹配的测试用例（0 项有效测试），拒绝空测试假绿".into()
        };
        return (1, Some(detail), Some(executed));
    }
    if !failed.is_empty() || code != 0 {
        let names: Vec<String> = failed
            .iter()
            .take(3)
            .map(|(s, m)| format!("{s}/{m}"))
            .collect();
        let detail = if names.is_empty() {
            format!("行为测试未通过（退出码 {code}，已执行 {executed} 项）")
        } else {
            format!(
                "行为测试断言未通过：{}（共 {} 项失败，已执行 {executed} 项）",
                names.join(", "),
                failed.len()
            )
        };
        return (if code == 0 { 1 } else { code }, Some(detail), Some(executed));
    }
    (0, None, Some(executed))
}

fn verify_no_symlink_ancestors(clone_root: &Path, rel_file: &str) -> Result<PathBuf> {
    crate::workspace::validate_path(rel_file)
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    let parts: Vec<&str> = rel_file.split('/').collect();
    let mut cur = clone_root.to_path_buf();
    for &dir_part in &parts[..parts.len().saturating_sub(1)] {
        cur.push(dir_part);
        let pm = fs::symlink_metadata(&cur)
            .map_err(|_| format!("GATE_UNPROVEN: 测试目录不存在：{rel_file}"))?;
        if pm.file_type().is_symlink() || !pm.is_dir() {
            return Err(format!("UNSAFE_PATH: 测试目录包含符号链接或非目录：{rel_file}").into());
        }
    }
    cur.push(parts[parts.len() - 1]);
    Ok(cur)
}

fn analyze_vitest_output(code: i32, log: &str) -> (i32, Option<String>, Option<u64>) {
    let summary = log.lines().rev().find_map(|line| {
        let t = line.trim();
        let rest = t.strip_prefix("Tests ")?.trim();
        let open_paren = rest.rfind('(')?;
        if !rest.ends_with(')') {
            return None;
        }
        let total_inside = &rest[open_paren + 1..rest.len() - 1];
        total_inside.trim().parse::<u64>().ok()?;
        let body = rest[..open_paren].trim();
        let mut passed = 0u64;
        let mut failed = 0u64;
        let mut skipped = 0u64;
        let mut todo = 0u64;
        let mut recognized = false;
        for seg in body.split('|') {
            let mut toks = seg.split_whitespace();
            let num = toks.next().and_then(|s| s.parse::<u64>().ok())?;
            match toks.next()? {
                "passed" => {
                    passed += num;
                    recognized = true;
                }
                "failed" => {
                    failed += num;
                    recognized = true;
                }
                "skipped" => {
                    skipped += num;
                    recognized = true;
                }
                "todo" => {
                    todo += num;
                    recognized = true;
                }
                _ => return None,
            }
        }
        recognized.then_some((passed, failed, skipped, todo))
    });
    let Some((passed, failed, skipped, todo)) = summary else {
        return (
            code.max(1),
            Some("Vitest 未产出有效的测试执行汇总（0 项有效测试），拒绝空测试假绿".into()),
            Some(0),
        );
    };
    let executed = passed + failed;
    if skipped > 0 || todo > 0 {
        return (
            1,
            Some("检测到 Vitest 用例被跳过或待办（skipped/todo），拒绝弱化测试契约".into()),
            Some(executed),
        );
    }
    if passed == 0 {
        return (
            1,
            Some("Vitest 未执行匹配的通过用例（0 项有效测试），拒绝空测试假绿".into()),
            Some(executed),
        );
    }
    if failed > 0 || code != 0 {
        return (
            code.max(1),
            Some(format!("Vitest 定向测试未通过（{failed} 项失败，实跑 {executed} 项）")),
            Some(executed),
        );
    }
    (0, None, Some(passed))
}

fn run_isolated_project_check(
    check: &Check,
    cwd: &Path,
    node: &Path,
    files: &Files<'_>,
    acceptance: Option<&acceptance::Spec>,
    cancel: &AtomicBool,
    spawn: impl FnOnce(&mut Command) -> Result<Child>,
) -> Result<(i32, Option<String>, Option<u64>)> {
    if cancel.load(Ordering::SeqCst) {
        return Err("GATE_UNPROVEN: 已取消验证".into());
    }
    if matches!(check, Check::Interface) {
        return Ok((0, None, None));
    }
    if let Some(acc) = acceptance {
        acc.verify_protected_root(cwd)?;
    }
    let tmp = execution::EmptyDir::create()?;
    let tmp_home = tmp.0.join("home");
    let tmp_scratch = tmp.0.join("tmp");
    let clone_root = tmp.0.join("project");
    fs::DirBuilder::new().mode(0o700).create(&tmp_home)?;
    fs::DirBuilder::new().mode(0o700).create(&tmp_scratch)?;
    crate::workspace::cow_sandbox::apfs_clone_dir(cwd, &clone_root)
        .map_err(|e| format!("ZEROGROKD_REQUIRED: 无法创建私有验证克隆：{e}"))?;
    for meta_dir in [".git", ".swarmbot-workspaces", ".swarm-context", ".codegraph"] {
        let p = clone_root.join(meta_dir);
        if fs::symlink_metadata(&p).is_ok() {
            let _ = fs::remove_dir_all(&p).or_else(|_| fs::remove_file(&p));
        }
    }
    let build_dir = clone_root.join(".build");
    if fs::symlink_metadata(&build_dir).is_ok() && !build_dir.join("build.db").is_file() {
        let _ = fs::remove_dir_all(&build_dir).or_else(|_| fs::remove_file(&build_dir));
    }
    for (&rel, bytes) in files {
        if acceptance.is_some_and(|a| a.protected_files.contains_key(rel)) {
            return Err(format!("GATE_FAILED: 拒绝覆盖受保护基线文件：{rel}").into());
        }
        write_private_overlay_file(&clone_root, rel, bytes)?;
    }
    if let Some(acc) = acceptance {
        acc.verify_protected_root(&clone_root)?;
    }

    let mut ephemeral_injected = false;
    let mut cmd = match check {
        Check::SwiftTest(filter) => {
            let boundary = acceptance.and_then(|a| a.swift_boundary.as_ref());
            if let Some(b) = boundary {
                let rel_test = b.rel_test_path();
                let target = verify_no_symlink_ancestors(&clone_root, &rel_test)?;
                OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(&target)?
                    .write_all(b.render_xctest().as_bytes())?;
                ephemeral_injected = true;
            }
            let mut c = Command::new(SWIFT_BIN);
            c.env_clear()
                .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
                .env("DEVELOPER_DIR", DEVELOPER_DIR)
                .env("HOME", &tmp_home)
                .env("TMPDIR", &tmp_scratch)
                .env("LANG", "en_US.UTF-8")
                .env("CLANG_MODULE_CACHE_PATH", tmp.0.join("clang-cache"))
                .env("SWIFTPM_MODULECACHE_OVERRIDE", tmp.0.join("swiftpm-cache"))
                .arg("test");
            match (filter, ephemeral_injected) {
                (Some(f), true) => {
                    c.arg("--filter")
                        .arg(format!("{f}|{}", acceptance::EPHEMERAL_SWIFT_SUITE));
                }
                (Some(f), false) => {
                    c.arg("--filter").arg(f);
                }
                (None, _) => {}
            }
            c
        }
        Check::Cargo | Check::RustTest(_) => {
            let home_cargo = std::env::home_dir()
                .map(|h| h.join(".cargo/bin/cargo").to_string_lossy().into_owned())
                .unwrap_or_default();
            let cargo = resolve_trusted_tool(&[
                &home_cargo,
                "/opt/homebrew/bin/cargo",
                "/usr/local/bin/cargo",
            ])?;
            let cargo_dir = cargo.parent().unwrap_or_else(|| Path::new("/usr/bin"));
            let mut c = Command::new(&cargo);
            c.env_clear()
                .env("PATH", format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", cargo_dir.display()))
                .env("HOME", &tmp_home)
                .env("TMPDIR", &tmp_scratch)
                .env("CARGO_TARGET_DIR", tmp.0.join("cargo-target"))
                .env("LANG", "en_US.UTF-8")
                .args(check.receipt_args(false));
            c
        }
        Check::TypeScript | Check::Vitest(_) => {
            let script = if matches!(check, Check::TypeScript) {
                clone_root.join("node_modules/typescript/bin/tsc")
            } else {
                clone_root.join("node_modules/vitest/vitest.mjs")
            };
            let mut c = Command::new(node);
            c.env_clear()
                .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
                .env("ELECTRON_RUN_AS_NODE", "1")
                .env("CI", "1")
                .env("HOME", &tmp_home)
                .env("TMPDIR", &tmp_scratch)
                .env("LANG", "en_US.UTF-8")
                .arg(script)
                .args(check.receipt_args(false));
            c
        }
        Check::SwiftParse | Check::SwiftParseLibrary | Check::Interface => {
            return Err("INVALID_REQUEST: 非项目级验证器".into())
        }
    };

    cmd.current_dir(&clone_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut process = Worker(Some(spawn(&mut cmd)?));
    let child = process.0.as_mut().unwrap();
    let mut out_pipe = child.stdout.take().unwrap();
    let mut err_pipe = child.stderr.take().unwrap();
    nonblocking(&out_pipe)?;
    nonblocking(&err_pipe)?;
    let start = Instant::now();
    let mut log = Vec::new();
    let mut buf = [0u8; 8192];
    const MAX_LOG: usize = 256 * 1024;
    let status = loop {
        if cancel.load(Ordering::SeqCst) || start.elapsed() > Duration::from_secs(60) {
            return Err("GATE_UNPROVEN: 宿主验证停止或超时".into());
        }
        let mut read_any = false;
        let mut eof_count = 0usize;
        let pipes: [&mut dyn Read; 2] = [&mut out_pipe, &mut err_pipe];
        for pipe in pipes {
            match pipe.read(&mut buf) {
                Ok(0) => eof_count += 1,
                Ok(n) => {
                    read_any = true;
                    let rem = MAX_LOG.saturating_sub(log.len());
                    if rem > 0 {
                        log.extend_from_slice(&buf[..n.min(rem)]);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(e.into()),
            }
        }
        if !read_any {
            if let Some(status) = child.try_wait()? {
                if eof_count == 2 {
                    break status;
                }
                // Drain trailing buffered bytes after child exit.
                let pipes: [&mut dyn Read; 2] = [&mut out_pipe, &mut err_pipe];
                for pipe in pipes {
                    while let Ok(n) = pipe.read(&mut buf) {
                        if n == 0 {
                            break;
                        }
                        let rem = MAX_LOG.saturating_sub(log.len());
                        if rem > 0 {
                            log.extend_from_slice(&buf[..n.min(rem)]);
                        }
                    }
                }
                break status;
            }
            thread::sleep(Duration::from_millis(10));
        }
    };
    let code = status.code().ok_or("GATE_UNPROVEN: 验证进程异常终止")?;
    let log_text = String::from_utf8_lossy(&log);

    match check {
        Check::SwiftTest(filter) => Ok(analyze_swift_test_output(
            code,
            &log_text,
            &clone_root,
            filter.is_some(),
            ephemeral_injected,
        )),
        Check::RustTest(_) => {
            let mut passed_sum = 0u64;
            let mut failed_sum = 0u64;
            for line in log_text.lines() {
                if let Some(rest) = line
                    .trim()
                    .strip_prefix("test result: ")
                    .and_then(|s| s.split_once(". ").map(|(_, r)| r))
                {
                    let mut segs = rest.split(';');
                    if let Some(p) = segs
                        .next()
                        .and_then(|s| s.trim().strip_suffix("passed"))
                        .and_then(|s| s.trim().parse::<u64>().ok())
                    {
                        passed_sum += p;
                    }
                    if let Some(f) = segs
                        .next()
                        .and_then(|s| s.trim().strip_suffix("failed"))
                        .and_then(|s| s.trim().parse::<u64>().ok())
                    {
                        failed_sum += f;
                    }
                }
            }
            let executed = passed_sum + failed_sum;
            if code != 0 && executed == 0 {
                let diag = sanitize_compile_location(&log_text, &clone_root, "Rust 编译失败")
                    .unwrap_or_else(|| "Rust 测试编译失败".into());
                Ok((code, Some(diag), Some(0)))
            } else if executed == 0 {
                Ok((
                    1,
                    Some("未执行匹配的 Rust 测试用例（0 项执行），拒绝空测试假绿".into()),
                    Some(0),
                ))
            } else if failed_sum > 0 || code != 0 {
                Ok((
                    code.max(1),
                    Some(format!("Rust 定向测试失败（{failed_sum} 项失败，执行 {executed} 项）")),
                    Some(executed),
                ))
            } else {
                Ok((0, None, Some(executed)))
            }
        }
        Check::Cargo => {
            let diag = (code != 0).then(|| {
                sanitize_compile_location(&log_text, &clone_root, "Rust 编译检查未通过")
                    .unwrap_or_else(|| "Rust 编译检查未通过".into())
            });
            Ok((code, diag, None))
        }
        Check::TypeScript => {
            let diag = (code != 0).then(|| {
                sanitize_compile_location(&log_text, &clone_root, "TypeScript 类型检查未通过")
                    .unwrap_or_else(|| "TypeScript 类型检查未通过".into())
            });
            Ok((code, diag, None))
        }
        Check::Vitest(_) => Ok(analyze_vitest_output(code, &log_text)),
        _ => unreachable!(),
    }
}

impl Turn {
    pub(super) fn preverify_open_candidate(
        &self,
        storage: &Mutex<Storage>,
        path: &str,
        candidate: &[u8],
        sole_writer: bool,
    ) -> std::result::Result<(), PreverifyFailure> {
        let fail = |diagnostic: String, retryable: bool, write_receipt: Option<Value>| {
            Err(PreverifyFailure {
                diagnostic,
                retryable,
                write_receipt,
            })
        };
        if let Err(e) = self.policy.write_allowed(path, Some(candidate)) {
            return fail(format!("GATE_FAILED: {e}"), false, None);
        }
        if !std::str::from_utf8(candidate)
            .is_ok_and(|s| !s.contains('\0') && !crate::attachments::may_contain_credentials(s))
        {
            return fail("GATE_FAILED: 不能验证二进制或可能含凭据的文件".into(), false, None);
        }
        let Some(acc) = self.acceptance.as_ref().filter(|_| self.execution_v5) else {
            return Ok(());
        };
        if sole_writer {
            let mut changed = vec![path.to_owned()];
            let base_sha = acc.authorized_paths.get(path).and_then(|s| s.as_deref());
            if base_sha == Some(sha256_hex(candidate).as_str()) {
                changed.clear();
            }
            if let Err(e) = acc.evaluate_candidates(
                &self.cwd,
                &changed,
                |p| {
                    if p == path {
                        Some(candidate)
                    } else {
                        self.scope
                            .iter()
                            .flatten()
                            .find(|(sp, _)| sp == p)
                            .and_then(|(_, b)| b.as_deref())
                    }
                },
                false,
            ) {
                let d = e.to_string();
                let retryable = !non_retryable_verify_error(&d);
                return fail(d, retryable, None);
            }
        } else {
            if acc.protected_files.keys().any(|p| p.eq_ignore_ascii_case(path))
                || (!acc.authorized_paths.is_empty() && !acc.authorized_paths.contains_key(path))
            {
                return fail(format!("GATE_FAILED: P0 越权修改非授权或受保护文件：{path}"), false, None);
            }
            let pl = path.to_ascii_lowercase();
            if pl.starts_with("tests/")
                || pl.ends_with("tests.swift")
                || pl.ends_with(".test.ts")
                || pl.ends_with(".test.tsx")
            {
                let text = std::str::from_utf8(candidate).unwrap_or("");
                let stripped = acceptance::strip_comments_and_strings_for(text, path.ends_with(".rs"));
                let skips: usize = ["XCTSkip(", "#[ignore", ".skip(", ".todo("]
                    .iter()
                    .map(|m| stripped.matches(m).count())
                    .sum();
                let base_skips = acc.authorized_skip_counts.get(path).copied().unwrap_or(0);
                if skips > base_skips {
                    return fail(format!("GATE_FAILED: P1 禁止跳过或弱化测试断言：{path}"), false, None);
                }
            }
            for rule in acc.symbol_rules.iter().filter(|r| r.path == path) {
                let text = std::str::from_utf8(candidate).unwrap_or("");
                let stripped = acceptance::strip_comments_and_strings_for(text, path.ends_with(".rs"));
                if !acceptance::symbol_present_in_stripped(&stripped, rule) {
                    return fail(
                        format!(
                            "GATE_FAILED: P2 验收未通过——{} 缺少有效声明或签名 {}",
                            rule.path, rule.name
                        ),
                        true,
                        None,
                    );
                }
            }
            return Ok(());
        }

        let mut obj_policy = self.policy.clone();
        obj_policy
            .objective_gates
            .retain(|g| !matches!(g, ObjectiveGate::CommandExit { .. }));
        if !obj_policy.objective_gates.is_empty() {
            if let Err(e) = obj_policy.check_objectives(|p| {
                if p == path {
                    Some(candidate)
                } else {
                    self.scope
                        .iter()
                        .flatten()
                        .find(|(sp, _)| sp == p)
                        .and_then(|(_, b)| b.as_deref())
                }
            }) {
                let d = e.to_string();
                return fail(d.clone(), !non_retryable_verify_error(&d), None);
            }
        }

        let check = match command(&self.policy, self.execution_v5) {
            Ok(Some(c)) => c,
            Ok(None) => {
                if path.ends_with(".swift")
                    && !path.ends_with("main.swift")
                    && Path::new(FRONTEND).is_file()
                {
                    let files = Files::from([(path, candidate)]);
                    if let Ok((code, diag, _)) =
                        parse(&Check::SwiftParseLibrary, &files, &self.cancel, |cmd| Ok(cmd.spawn()?))
                    {
                        if code != 0 {
                            let d = diag.unwrap_or_else(|| "Swift 语法错误".into());
                            return fail(format!("GATE_FAILED: {d}"), !non_retryable_verify_error(&d), None);
                        }
                    }
                }
                return Ok(());
            }
            Err(e) => return fail(e.to_string(), false, None),
        };
        if matches!(check, Check::Interface) {
            return Ok(());
        }
        let Some(group) = self.group.as_ref() else {
            return Ok(());
        };
        let mut files = Files::new();
        for (p, b) in self.scope.iter().flatten() {
            let bytes = if p == path {
                candidate
            } else {
                match b.as_deref() {
                    Some(bytes) => bytes,
                    None => return fail(format!("GATE_FAILED: 缺少 {p}"), false, None),
                }
            };
            if !std::str::from_utf8(bytes)
                .is_ok_and(|s| !s.contains('\0') && !crate::attachments::may_contain_credentials(s))
            {
                return fail("GATE_FAILED: 不能验证二进制或可能含凭据的文件".into(), false, None);
            }
            files.insert(p.as_str(), bytes);
        }
        if !files.contains_key(path) {
            files.insert(path, candidate);
        }
        let versions = files
            .iter()
            .map(|(&p, bytes)| (p, sha256_hex(bytes)))
            .collect::<BTreeMap<_, _>>();
        let code = sha256_hex(&serde_json::to_vec(&versions).unwrap_or_default());
        let env = match environment_for(&check, &self.cwd, &self.paths.node) {
            Ok(v) => v,
            Err(e) => return fail(e.to_string(), false, None),
        };
        let ephemeral_swift = matches!(check, Check::SwiftTest(_)) && acc.swift_boundary.is_some();
        let base_args = check.receipt_args(false);
        let receipt_args = check.receipt_args(ephemeral_swift);
        let protected_digest = serde_json::to_vec(&acc.protected_files)
            .ok()
            .map(|v| sha256_hex(&v));
        let boundary_digest = if ephemeral_swift {
            acc.swift_boundary
                .as_ref()
                .and_then(|b| serde_json::to_vec(b).ok())
                .map(|v| sha256_hex(&v))
        } else {
            None
        };
        let independent = !self.verification_only() && self.fresh_run_requested();
        if !independent {
            let st = storage.lock().expect("storage mutex poisoned");
            if let Ok(binding) = st.conn.query_row(
                "SELECT json_extract(config_snapshot_json,
                '$.sessionId','$.directoryIdentity','$.bindingEpoch','$.grants')
                FROM swarm_group_turns WHERE id=?1",
                [&group.id],
                |r| r.get::<_, String>(0),
            ) {
                let mut writes = self.policy.write_scope_globs.clone();
                writes.sort_unstable();
                writes.dedup();
                let mut forbidden = self
                    .policy
                    .forbidden_patterns
                    .iter()
                    .map(serde_json::to_string)
                    .collect::<serde_json::Result<Vec<_>>>()
                    .unwrap_or_default();
                forbidden.sort_unstable();
                forbidden.dedup();
                let key = if !check.requires_v5() {
                    sha256_hex(
                        &serde_json::to_vec(&(
                            &group.group,
                            binding,
                            writes,
                            forbidden,
                            self.policy.max_total_tokens,
                            &check,
                            check.flags(),
                            &code,
                            &env,
                        ))
                        .unwrap_or_default(),
                    )
                } else {
                    sha256_hex(
                        &serde_json::to_vec(&(
                            "verify-v5",
                            &group.group,
                            binding,
                            writes,
                            forbidden,
                            self.policy.max_total_tokens,
                            check.gate_id(),
                            &base_args,
                            &code,
                            &protected_digest,
                            &env,
                        ))
                        .unwrap_or_default(),
                    )
                };
                let hit = st
                    .conn
                    .query_row(
                        "SELECT 1 FROM swarm_group_messages m
                         JOIN swarm_group_turns t ON t.id=m.turn_id AND t.group_id=m.group_id
                         WHERE m.group_id=?1 AND t.status='completed' AND m.sender_type='system'
                           AND m.msg_kind='system' AND m.sender_name='宿主验证'
                           AND json_extract(m.telemetry_json,'$.verification.key')=?2
                           AND (?3 IS NULL OR json_extract(m.telemetry_json,'$.verification.boundaryDigest')=?3)
                           AND json_extract(m.telemetry_json,'$.verification.exitCode') IS 0
                           AND json_extract(m.telemetry_json,'$.verification.status')='passed'
                           AND json_type(m.telemetry_json,'$.verification.reusedFrom')='null'
                         LIMIT 1",
                        params![group.group, key, boundary_digest],
                        |_| Ok(()),
                    )
                    .optional()
                    .ok()
                    .flatten();
                if hit.is_some() {
                    return Ok(());
                }
            }
        }
        let start = Instant::now();
        let launch_guard = |cmd: &mut Command| -> Result<Child> {
            let st = storage.lock().expect("storage mutex poisoned");
            ledger::check_dispatch_grants(&st.conn, &group.id)?;
            let _launch = self.fence.launch_guard();
            if self.cancel.load(Ordering::SeqCst)
                || self.fence.is_stopped()
                || environment_for(&check, &self.cwd, &self.paths.node)? != env
            {
                return Err("GATE_UNPROVEN: 验证启动条件已变化".into());
            }
            Ok(cmd.spawn()?)
        };
        let run_res = if !check.requires_v5() {
            parse(&check, &files, &self.cancel, launch_guard)
        } else {
            run_isolated_project_check(
                &check,
                &self.cwd,
                &self.paths.node,
                &files,
                Some(acc),
                &self.cancel,
                launch_guard,
            )
        };
        let duration_ms = start.elapsed().as_millis();
        match run_res {
            Ok((0, None, executed_tests)) => {
                *self.preverified.lock().expect("preverified mutex poisoned") = Some(Preverified {
                    gate_id: check.gate_id(),
                    code,
                    protected_digest,
                    boundary_digest,
                    env,
                    duration_ms,
                    executed_tests,
                });
                Ok(())
            }
            Ok((code_exit, diag, executed_tests)) => {
                let d = diag.unwrap_or_else(|| format!("验证未通过（退出码 {code_exit}）"));
                let retryable = !non_retryable_verify_error(&d)
                    && !self.cancel.load(Ordering::SeqCst)
                    && !self.fence.is_stopped();
                let mut receipt = json!({
                    "key": "",
                    "command": check.gate_id(),
                    "args": receipt_args,
                    "environment": env,
                    "version": code,
                    "inputs": versions,
                    "exitCode": code_exit,
                    "reusedFrom": Value::Null,
                    "durationMs": duration_ms,
                    "diagnostic": d,
                    "status": "failed",
                });
                if let Some(cnt) = executed_tests {
                    receipt["executedTests"] = json!(cnt);
                }
                if let Some(bd) = &boundary_digest {
                    receipt["boundaryDigest"] = json!(bd);
                }
                if let Ok(items) = acc.evaluate_candidates(
                    &self.cwd,
                    &[path.to_owned()],
                    |p| files.get(p).copied(),
                    false,
                ) {
                    receipt["acceptance"] = json!(items);
                }
                let tests_note = executed_tests
                    .map(|n| format!("，实跑 {n} 项用例"))
                    .unwrap_or_default();
                fail(
                    format!(
                        "{}失败，{} 个文件{tests_note}，退出码 {code_exit}。{d}",
                        check.title(),
                        files.len()
                    ),
                    retryable,
                    Some(receipt),
                )
            }
            Err(err) => {
                let d = err.to_string();
                let retryable = !non_retryable_verify_error(&d)
                    && !self.cancel.load(Ordering::SeqCst)
                    && !self.fence.is_stopped();
                fail(d, retryable, None)
            }
        }
    }

    pub(super) fn verification_only(&self) -> bool {
        self.execution_v4
            && self.raw_user_query.trim() == QUERY
            && self.tasks.is_none()
            && self.comparison.is_none()
            && self.turn_attachments.is_empty()
            && self.direct.is_empty()
    }

    fn infer_swift_test_filter(
        cwd: &Path,
        test_target: &str,
        scope: Option<&[(String, Option<Vec<u8>>)]>,
    ) -> Option<String> {
        let [only_path] = scope? else {
            return None;
        };
        let stem = Path::new(&only_path.0).file_stem()?.to_str()?;
        let tests_dir = cwd.join("Tests").join(test_target);
        let dir_meta = fs::symlink_metadata(&tests_dir).ok()?;
        if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
            return None;
        }
        let mut suites = Vec::new();
        for entry in fs::read_dir(&tests_dir).ok()?.flatten() {
            let fname = entry.file_name();
            let Some(name_str) = fname.to_str() else {
                continue;
            };
            let Some(suite) = name_str.strip_suffix(".swift") else {
                continue;
            };
            if !suite.ends_with("Tests") || !valid_swift_filter(suite) {
                continue;
            }
            let p = entry.path();
            let Ok(m) = fs::symlink_metadata(&p) else {
                continue;
            };
            if m.file_type().is_symlink() || !m.is_file() {
                continue;
            }
            if fs::read_to_string(&p)
                .ok()
                .is_some_and(|s| s.contains("func test"))
            {
                suites.push(suite.to_owned());
            }
        }
        let exact = format!("{stem}Tests");
        if suites.iter().any(|s| s == &exact) {
            return Some(exact);
        }
        for suffix in [
            "Rules",
            "Model",
            "Models",
            "View",
            "Views",
            "Service",
            "Store",
            "Helper",
            "Helpers",
            "Controller",
            "Manager",
        ] {
            if let Some(prefix) = stem.strip_suffix(suffix) {
                if !prefix.is_empty() {
                    let cand = format!("{prefix}Tests");
                    if suites.iter().any(|s| s == &cand) {
                        return Some(cand);
                    }
                }
            }
        }
        None
    }

    pub(super) fn synthesize_v5_verification(&mut self) -> Result<()> {
        if !self.execution_v5
            || !self.execution_v4
            || self.verification_only()
            || self.comparison.is_some()
            || self.social_v4()
            || self.publish_mode != PublishMode::Auto
            || command(&self.policy, true)?.is_some()
        {
            return Ok(());
        }
        let Some(boundary) = self.acceptance.as_ref().and_then(|a| a.swift_boundary.as_ref())
        else {
            return Ok(());
        };
        let scope_ok = self
            .scope
            .as_ref()
            .is_some_and(|s| !s.is_empty() && s.iter().all(|(p, _)| p.ends_with(".swift")));
        if !scope_ok || acceptance::read_regular_utf8_opt(&self.cwd, "Package.swift")?.is_none() {
            return Ok(());
        }
        let filter = Self::infer_swift_test_filter(
            &self.cwd,
            &boundary.test_target,
            self.scope.as_deref(),
        );
        let check = Check::SwiftTest(filter);
        if environment_for(&check, &self.cwd, &self.paths.node).is_ok() {
            self.policy.objective_gates.push(check.gate());
        }
        Ok(())
    }

    pub(super) fn prepare_verification(&mut self) -> Result<()> {
        if self.verification_only() && command(&self.policy, self.execution_v5)?.is_none() {
            self.policy.objective_gates.push(Check::SwiftParse.gate());
        }
        let Some(check) = command(&self.policy, self.execution_v5)? else {
            return Ok(());
        };
        let mut first = true;
        self.policy.objective_gates.retain(|g| {
            !matches!(g, ObjectiveGate::CommandExit { .. }) || std::mem::take(&mut first)
        });
        self.policy.validate()?;
        if !self.execution_v4
            || self.comparison.is_some()
            || self.social_v4()
            || self.host_reply().is_some()
            || self.publish_mode != PublishMode::Auto
            || !self
                .scope
                .as_ref()
                .is_some_and(|s| !s.is_empty() && s.iter().all(|(p, _)| check.allowed_extension(p)))
        {
            return Err("GATE_UNPROVEN: 受控验证要求启用 v4 群任务与匹配类型的显式授权文件".into());
        }
        match &check {
            Check::SwiftTest(_)
                if acceptance::read_regular_utf8_opt(&self.cwd, "Package.swift")?.is_none() =>
            {
                return Err("GATE_UNPROVEN: Swift 行为测试要求工作区根目录存在 Package.swift".into())
            }
            Check::Cargo | Check::RustTest(_)
                if acceptance::read_regular_utf8_opt(&self.cwd, "Cargo.toml")?.is_none() =>
            {
                return Err("GATE_UNPROVEN: Rust 验证要求工作区根目录存在 Cargo.toml".into())
            }
            Check::TypeScript | Check::Vitest(_)
                if acceptance::read_regular_utf8_opt(&self.cwd, "package.json")?.is_none() =>
            {
                return Err("GATE_UNPROVEN: 前端验证要求工作区根目录存在 package.json".into())
            }
            _ => {}
        }
        environment_for(&check, &self.cwd, &self.paths.node)?;
        Ok(())
    }

    // Replace the command only with exact objectives over ALL verified inputs.
    // Merge::Plan checks these again against the final three-way merge.
    pub(super) fn verified_policy(
        &self,
        storage: &Mutex<Storage>,
        staging: Option<&TurnStagingOverlay>,
    ) -> Result<WorkspacePolicy> {
        let mut policy = self.policy.clone();
        if !self.execution_v4 {
            return Ok(policy);
        }
        let check = command(&policy, self.execution_v5)?;
        let v5_acc = if self.execution_v5 {
            self.acceptance.as_ref()
        } else {
            None
        };
        if self.scope.is_none() {
            if check.is_some() {
                return Err("GATE_UNPROVEN: 缺少授权输入".into());
            }
            if let (Some(acc), Some(st)) = (v5_acc, staging) {
                let changed = st
                    .net_changed_paths()
                    .map_err(|e| format!("{}: {}", e.code, e.message))?;
                let mut to_read: Vec<String> = changed.clone();
                for k in acc.authorized_paths.keys() {
                    if !to_read.contains(k) {
                        to_read.push(k.clone());
                    }
                }
                let overlay_files = st
                    .read_paths(&to_read)
                    .map_err(|e| format!("{}: {}", e.code, e.message))?;
                if let Err(acc_err) = acc.evaluate_candidates(
                    &self.cwd,
                    &changed,
                    |p| overlay_files.get(p).and_then(|b| b.as_deref()),
                    false,
                ) {
                    self.record_v5_precheck_failure(storage, &acc_err.to_string());
                    return Err(acc_err);
                }
            }
            return Ok(policy);
        }
        if policy.objective_gates.is_empty() && v5_acc.is_none() {
            return Ok(policy);
        }
        let group = self.group.as_ref().ok_or("缺少群轮次")?;
        self.metered_tokens(storage, None)?;
        let current = || -> Result<ScopePreimages> {
            if let Some(st) = staging {
                return Ok(st.verification_inputs()?);
            }
            let binding =
                crate::workspace::review::current_binding(&self.paths.root, &group.group)?;
            let paths = self
                .scope
                .iter()
                .flatten()
                .map(|(p, _)| p.clone())
                .collect::<Vec<_>>();
            let live = crate::workspace::review::prepare_workspace_scope(
                &self.paths.root,
                &binding,
                &paths,
            )?;
            if self.scope.as_ref() != Some(&live) {
                return Err("STALE: 授权文件已变化".into());
            }
            Ok(live)
        };
        let inputs = current()?;
        let changed_paths: Vec<String> = if let Some(st) = staging {
            st.net_changed_paths()
                .map_err(|e| format!("{}: {}", e.code, e.message))?
        } else {
            inputs
                .iter()
                .filter(|(p, b)| {
                    self.scope
                        .iter()
                        .flatten()
                        .find(|(sp, _)| sp == p)
                        .is_none_or(|(_, sb)| sb != b)
                })
                .map(|(p, _)| p.clone())
                .collect()
        };

        if let Some(acc) = v5_acc {
            let reused_only = staging.is_some_and(|st| st.staged_runs().is_empty()) && {
                let st = storage.lock().expect("storage mutex poisoned");
                st.conn
                    .query_row(
                        "SELECT EXISTS(
                           SELECT 1 FROM swarm_group_turns WHERE id=?1
                             AND COALESCE(json_array_length(config_snapshot_json,'$.reused'),0) > 0
                             AND COALESCE(json_array_length(config_snapshot_json,'$.tasks'),0) > 0
                             AND NOT EXISTS (
                               SELECT 1 FROM json_each(config_snapshot_json,'$.tasks') t
                               WHERE (json_type(t.value,'$.writePaths') IS NOT 'array'
                                      OR json_array_length(t.value,'$.writePaths') > 0)
                                 AND NOT EXISTS (
                                   SELECT 1 FROM json_each(config_snapshot_json,'$.reused') r
                                   WHERE r.value = json_extract(t.value,'$.id')
                                 )
                             )
                         )",
                        [&group.id],
                        |r| r.get::<_, bool>(0),
                    )
                    .unwrap_or(false)
            };
            let mut relaxed;
            let eval_acc = if reused_only {
                relaxed = acc.clone();
                relaxed.requires_mutation = false;
                &relaxed
            } else {
                acc
            };
            if let Err(acc_err) = eval_acc.evaluate_candidates(
                &self.cwd,
                &changed_paths,
                |p| {
                    inputs
                        .iter()
                        .find(|(path, _)| path == p)
                        .and_then(|(_, b)| b.as_deref())
                },
                false,
            ) {
                let err_str = acc_err.to_string();
                let cmd_id = check
                    .as_ref()
                    .map_or_else(|| "acceptance-v5".to_owned(), Check::gate_id);
                let title = check.as_ref().map_or("宿主前置验收检查", Check::title);
                let failed_items: Vec<Value> = acc
                    .criteria
                    .iter()
                    .map(|c| {
                        json!({"id":c.id,"priority":c.priority,"check":c.check,"passed":false})
                    })
                    .collect();
                let receipt = json!({
                    "key": "",
                    "command": cmd_id,
                    "args": [],
                    "environment": "",
                    "version": "",
                    "inputs": {},
                    "exitCode": Value::Null,
                    "reusedFrom": Value::Null,
                    "durationMs": 0,
                    "diagnostic": err_str,
                    "status": "failed",
                    "acceptance": failed_items,
                });
                let _ = ledger_write(storage, |tx| {
                    ledger::append_group_system_message(
                        tx,
                        &group.group,
                        &group.id,
                        "error",
                        "宿主验证",
                        &format!("{title}失败。{err_str}"),
                        Some(json!({"action":"verify","verification":receipt,"routeMode":"host","notice":true})),
                    )
                });
                return Err(acc_err);
            }
        }

        let Some(check) = check else {
            policy.check_objectives(|p| {
                inputs
                    .iter()
                    .find(|(path, _)| path == p)
                    .and_then(|(_, b)| b.as_deref())
            })?;
            return Ok(policy);
        };
        let mut files = Files::new();
        for (p, b) in &inputs {
            let bytes = b
                .as_deref()
                .ok_or_else(|| format!("GATE_FAILED: 缺少 {p}"))?;
            if !std::str::from_utf8(bytes)
                .is_ok_and(|s| !s.contains('\0') && !crate::attachments::may_contain_credentials(s))
            {
                return Err("GATE_FAILED: 不能验证二进制或可能含凭据的文件".into());
            }
            files.insert(p.as_str(), bytes);
        }
        if files.is_empty() {
            return Err("GATE_UNPROVEN: 无验证输入".into());
        }
        policy
            .objective_gates
            .retain(|g| !matches!(g, ObjectiveGate::CommandExit { .. }));
        policy.check_objectives(|p| files.get(p).copied())?;
        let versions = files
            .iter()
            .map(|(&p, bytes)| (p, sha256_hex(bytes)))
            .collect::<BTreeMap<_, _>>();
        let code = sha256_hex(&serde_json::to_vec(&versions)?);
        let env = environment_for(&check, &self.cwd, &self.paths.node)?;
        let ephemeral_swift = matches!(check, Check::SwiftTest(_))
            && v5_acc.and_then(|a| a.swift_boundary.as_ref()).is_some();
        let base_args = check.receipt_args(false);
        let receipt_args = check.receipt_args(ephemeral_swift);
        let protected_digest = v5_acc
            .map(|a| serde_json::to_vec(&a.protected_files).map(|v| sha256_hex(&v)))
            .transpose()?;
        let boundary_digest = if ephemeral_swift {
            v5_acc
                .and_then(|a| a.swift_boundary.as_ref())
                .map(|b| serde_json::to_vec(b).map(|v| sha256_hex(&v)))
                .transpose()?
        } else {
            None
        };
        let independent = !self.verification_only() && self.fresh_run_requested();
        let start = Instant::now();
        let (key, previous, reused_tests) = ledger_write(storage, |tx| {
            ledger::check_dispatch_grants(tx, &group.id)?;
            let binding: String = tx.query_row(
                "SELECT json_extract(config_snapshot_json,
                '$.sessionId','$.directoryIdentity','$.bindingEpoch','$.grants')
                FROM swarm_group_turns WHERE id=?1",
                [&group.id],
                |r| r.get(0),
            )?;
            let mut writes = policy.write_scope_globs.clone();
            writes.sort_unstable();
            writes.dedup();
            let mut forbidden = policy
                .forbidden_patterns
                .iter()
                .map(serde_json::to_string)
                .collect::<serde_json::Result<Vec<_>>>()?;
            forbidden.sort_unstable();
            forbidden.dedup();
            let key = if !check.requires_v5() {
                sha256_hex(&serde_json::to_vec(&(
                    &group.group,
                    binding,
                    writes,
                    forbidden,
                    policy.max_total_tokens,
                    &check,
                    check.flags(),
                    &code,
                    &env,
                ))?)
            } else {
                sha256_hex(&serde_json::to_vec(&(
                    "verify-v5",
                    &group.group,
                    binding,
                    writes,
                    forbidden,
                    policy.max_total_tokens,
                    check.gate_id(),
                    &base_args,
                    &code,
                    &protected_digest,
                    &env,
                ))?)
            };
            let hit: Option<(String, Option<u64>)> = if independent {
                None
            } else {
                tx.query_row(
                    "SELECT m.turn_id, json_extract(m.telemetry_json,'$.verification.executedTests')
                  FROM swarm_group_messages m
                  JOIN swarm_group_turns t ON t.id=m.turn_id AND t.group_id=m.group_id
                  WHERE m.group_id=?1 AND t.status='completed' AND m.sender_type='system'
                    AND m.msg_kind='system' AND m.sender_name='宿主验证'
                    AND json_extract(m.telemetry_json,'$.verification.key')=?2
                    AND (?3 IS NULL OR json_extract(m.telemetry_json,'$.verification.boundaryDigest')=?3)
                    AND json_extract(m.telemetry_json,'$.verification.exitCode') IS 0
                    AND json_extract(m.telemetry_json,'$.verification.status')='passed'
                    AND json_type(m.telemetry_json,'$.verification.reusedFrom')='null'
                  ORDER BY m.seq DESC LIMIT 1",
                    params![group.group, key, boundary_digest],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<u64>>(1)?)),
                )
                .optional()?
            };
            let (prev_turn, prev_tests) = match hit {
                Some((tid, cnt)) => (Some(tid), cnt),
                None => (None, None),
            };
            Ok((key, prev_turn, prev_tests))
        })?;
        let launch_guard = |cmd: &mut Command| -> Result<Child> {
            let st = storage.lock().expect("storage mutex poisoned");
            ledger::check_dispatch_grants(&st.conn, &group.id)?;
            let _launch = self.fence.launch_guard();
            if self.cancel.load(Ordering::SeqCst)
                || self.fence.is_stopped()
                || environment_for(&check, &self.cwd, &self.paths.node)? != env
            {
                return Err("GATE_UNPROVEN: 验证启动条件已变化".into());
            }
            Ok(cmd.spawn()?)
        };
        let cached_pre = if previous.is_none() {
            let guard = self.preverified.lock().expect("preverified mutex poisoned");
            guard.as_ref().and_then(|p| {
                (p.gate_id == check.gate_id()
                    && p.code == code
                    && p.protected_digest == protected_digest
                    && p.boundary_digest == boundary_digest
                    && p.env == env)
                    .then_some((p.duration_ms, p.executed_tests))
            })
        } else {
            None
        };
        let result = if previous.is_some() {
            Ok((0, None, reused_tests))
        } else if let Some((_, cnt)) = cached_pre {
            Ok((0, None, cnt))
        } else if !check.requires_v5() {
            parse(&check, &files, &self.cancel, launch_guard)
        } else {
            run_isolated_project_check(
                &check,
                &self.cwd,
                &self.paths.node,
                &files,
                v5_acc,
                &self.cancel,
                launch_guard,
            )
        };
        let (exit, diagnostic, executed_tests) = match result {
            Ok((exit, detail, cnt)) => (Some(exit), detail, cnt),
            Err(err) => (None, Some(err.to_string()), None),
        };
        let protected_fresh = v5_acc.is_none_or(|a| a.verify_protected_root(&self.cwd).is_ok());
        let fresh = protected_fresh
            && current().is_ok_and(|v| v == inputs)
            && environment_for(&check, &self.cwd, &self.paths.node).is_ok_and(|v| v == env);
        let passed = ledger_write(storage, |tx| {
            let (status, label) = if self.cancel.load(Ordering::SeqCst) || self.fence.is_stopped() {
                ("cancelled", "已停止")
            } else if !fresh || ledger::check_dispatch_grants(tx, &group.id).is_err() {
                ("stale", "失效，输入、环境或授权已变化")
            } else if exit.is_none() {
                ("unknown", "缺少有效退出状态")
            } else if exit != Some(0) {
                ("failed", "失败")
            } else if previous.is_some() {
                ("passed", "通过（复用收据）")
            } else {
                ("passed", "通过")
            };
            let suffix = exit.map(|n| format!("，退出码 {n}")).unwrap_or_default();
            let tests_note = executed_tests
                .map(|n| format!("，实跑 {n} 项用例"))
                .unwrap_or_default();
            let text = format!(
                "{}{label}，{} 个文件{tests_note}{suffix}。{}",
                check.title(),
                files.len(),
                diagnostic.as_deref().unwrap_or("")
            );
            let mut receipt = json!({
                "key": key,
                "command": check.gate_id(),
                "args": receipt_args,
                "environment": env,
                "version": code,
                "inputs": versions,
                "exitCode": exit,
                "reusedFrom": previous,
                "durationMs": cached_pre.map_or_else(|| start.elapsed().as_millis(), |(ms, _)| ms),
                "diagnostic": diagnostic,
                "status": status,
            });
            if let Some(cnt) = executed_tests {
                receipt["executedTests"] = json!(cnt);
            }
            if let Some(bd) = &boundary_digest {
                receipt["boundaryDigest"] = json!(bd);
            }
            if let Some(acc) = v5_acc {
                if let Ok(items) = acc.evaluate_candidates(
                    &self.cwd,
                    &changed_paths,
                    |p| files.get(p).copied(),
                    status == "passed" && (!ephemeral_swift || executed_tests.unwrap_or(0) > 0),
                ) {
                    receipt["acceptance"] = json!(items);
                }
            }
            ledger::append_group_system_message(
                tx,
                &group.group,
                &group.id,
                if status == "passed" {
                    "system"
                } else {
                    "error"
                },
                "宿主验证",
                &text,
                Some(
                    json!({"action":"verify","verification":receipt,"routeMode":"host","notice":true}),
                ),
            )?;
            Ok(status == "passed")
        })?;
        if !passed {
            return Err(format!(
                "GATE_FAILED: {}未通过或已失效{}",
                check.title(),
                diagnostic
                    .as_deref()
                    .map(|d| format!("（{d}）"))
                    .unwrap_or_default()
            )
            .into());
        }
        policy.objective_gates = versions
            .into_iter()
            .map(|(path, sha256)| ObjectiveGate::FileSha256 {
                path: path.into(),
                sha256,
            })
            .collect();
        Ok(policy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_checks_share_one_command_and_never_accept_untrusted_arguments() {
        let mut policy = WorkspacePolicy::default();
        assert_eq!(command(&policy, false).unwrap(), None);
        policy.objective_gates = vec![Check::SwiftParse.gate(), Check::SwiftParse.gate()];
        assert_eq!(command(&policy, false).unwrap(), Some(Check::SwiftParse));
        for bad in [
            Check::SwiftParseLibrary.gate(),
            ObjectiveGate::CommandExit {
                gate_id: "swift-parse --version".into(),
                expected: 0,
            },
            ObjectiveGate::CommandExit {
                gate_id: "swift-parse".into(),
                expected: 1,
            },
            ObjectiveGate::CommandExit {
                gate_id: "swift-test:DesktopNavigationTests".into(),
                expected: 0,
            },
        ] {
            policy.objective_gates[1] = bad;
            assert!(command(&policy, false).is_err());
        }
    }

    #[test]
    fn v5_verifiers_enforce_strict_filter_allowlist_and_zero_test_rejection() {
        let mut policy = WorkspacePolicy {
            objective_gates: vec![ObjectiveGate::CommandExit {
                gate_id: "swift-test:DesktopNavigationTests/testNativeIDValidationAndCodexDeepLink|CodexTodoFeedbackTests".into(),
                expected: 0,
            }],
            ..WorkspacePolicy::default()
        };
        assert!(command(&policy, false).is_err());
        assert_eq!(
            command(&policy, true).unwrap(),
            Some(Check::SwiftTest(Some(
                "DesktopNavigationTests/testNativeIDValidationAndCodexDeepLink|CodexTodoFeedbackTests".into()
            )))
        );
        for bad_id in [
            "swift-test:",
            "swift-test:--help",
            "swift-test:Suite;id",
            "swift-test:Suite ../x",
            "swift-test:Suite|",
            "swift-test:Suite||Other",
            "swift-test:|Suite",
            "rust-test:--nocapture",
            "vitest:../outside.test.ts",
            "vitest:src/not_a_test.ts",
            "sh -c echo",
        ] {
            policy.objective_gates = vec![ObjectiveGate::CommandExit {
                gate_id: bad_id.into(),
                expected: 0,
            }];
            assert!(command(&policy, true).is_err(), "{bad_id}");
        }

        let root = Path::new("/tmp/clone");
        let (code, diag, cnt) = analyze_swift_test_output(
            0,
            "Building for debugging...\nBuild complete!\nwarning: No matching test cases were run\n",
            root,
            true,
            false,
        );
        assert_eq!(code, 1);
        assert_eq!(cnt, Some(0));
        assert!(diag.unwrap().contains("0 项有效测试"));

        let (code, diag, cnt) = analyze_swift_test_output(
            1,
            "/tmp/clone/Sources/TodoNotchCore/DesktopNavigationRules.swift:61:15: error: cannot find 'secretLiteralValue' in scope\n",
            root,
            true,
            false,
        );
        assert_eq!(code, 1);
        assert_eq!(cnt, Some(0));
        let d = diag.unwrap();
        assert_eq!(
            d,
            "Sources/TodoNotchCore/DesktopNavigationRules.swift:61:15 Swift 编译失败"
        );
        assert!(!d.contains("secretLiteralValue"));

        let (code, diag, cnt) = analyze_swift_test_output(
            1,
            "Test Case '-[TodoNotchTests.SwarmHostAcceptanceV5Tests testGeneratedAcceptanceBoundaries]' failed (0.001 seconds).\n",
            root,
            false,
            true,
        );
        assert_eq!(code, 1);
        assert_eq!(cnt, Some(1));
        assert!(diag.unwrap().contains("SwarmHostAcceptanceV5Tests/testGeneratedAcceptanceBoundaries"));

        // Vitest skipped / todo / spoofed stdout rejection vs real pass
        for bad_vitest in [
            "Tests  2 skipped (2)\n",
            "Tests  1 todo (1)\n",
            "Tests  1 passed | 1 skipped (2)\n",
            "Tests 9\n",
        ] {
            let (vc, vd, _) = analyze_vitest_output(0, bad_vitest);
            assert_eq!(vc, 1, "{bad_vitest}");
            assert!(vd.is_some(), "{bad_vitest}");
        }
        assert_eq!(
            analyze_vitest_output(0, "Tests 9\n Test Files  1 passed (1)\n      Tests  3 passed (3)\n"),
            (0, None, Some(3))
        );

        // Intermediate symlink ancestor rejection for ephemeral P3 test injection
        let tmp = execution::EmptyDir::create().unwrap();
        let ext = execution::EmptyDir::create().unwrap();
        fs::create_dir_all(ext.0.join("TodoNotchTests")).unwrap();
        std::os::unix::fs::symlink(&ext.0, tmp.0.join("Tests")).unwrap();
        assert!(verify_no_symlink_ancestors(
            &tmp.0,
            "Tests/TodoNotchTests/SwarmHostAcceptanceV5Tests.swift"
        )
        .is_err());

        for non_retry in [
            "FILE_LIMIT: 文件超过 512 KiB",
            "WORKSPACE_CHANGED: 读取时文件状态异常",
            "UNSUPPORTED_FILE: 仅支持 UTF-8",
            "GATE_FAILED: 拒绝覆盖受保护基线文件：Package.swift",
        ] {
            assert!(non_retryable_verify_error(non_retry), "{non_retry}");
        }
        let (_, z_diag, z_cnt) = analyze_swift_test_output(
            0,
            "Test Case '-[TodoNotchTests.SwarmHostAcceptanceV5Tests testGeneratedAcceptanceBoundaries]' passed (0.001 seconds).\n",
            root,
            true,
            true,
        );
        assert_eq!(z_cnt, Some(1));
        let z_msg = z_diag.unwrap();
        assert!(z_msg.contains("用户过滤匹配 0 项"));
        assert!(non_retryable_verify_error(&z_msg));
    }

    #[test]
    fn infers_swift_test_suite_from_rules_suffix() {
        let root = execution::EmptyDir::create().unwrap();
        let tdir = root.0.join("Tests/TodoNotchTests");
        fs::create_dir_all(&tdir).unwrap();
        fs::write(
            tdir.join("DesktopNavigationTests.swift"),
            "import XCTest\nfinal class DesktopNavigationTests: XCTestCase { func testOk() {} }\n",
        )
        .unwrap();
        let scope = vec![(
            "Sources/TodoNotchCore/DesktopNavigationRules.swift".to_owned(),
            Some(Vec::new()),
        )];
        assert_eq!(
            Turn::infer_swift_test_filter(&root.0, "TodoNotchTests", Some(scope.as_slice())),
            Some("DesktopNavigationTests".to_owned())
        );
    }

    #[test]
    fn sanitizes_swift6_driver_prefix_error_lines_without_leaking_clone_root() {
        let root = execution::EmptyDir::create().unwrap();
        let line = format!(
            "error: {}/Sources/TodoNotchCore/DesktopNavigationRules.swift:62:18 bare slash regex literals are not enabled",
            root.0.display()
        );
        let msg = sanitize_compile_location(&line, &root.0, "Swift 编译失败").unwrap();
        assert_eq!(
            msg,
            "Sources/TodoNotchCore/DesktopNavigationRules.swift:62:18 Swift 编译失败（当前包未启用裸斜杠正则，请改用字符串分段或 UUID 校验）"
        );
        assert!(!msg.contains(&root.0.to_string_lossy().to_string()));
        let cr_line = format!(
            "[194/205] TodoNotchTests-product\rerror: {}/Sources/TodoNotchCore/DesktopNavigationRules.swift:62:18 cannot find 'foo' in scope",
            root.0.display()
        );
        let cr_msg = sanitize_compile_location(&cr_line, &root.0, "Swift 编译失败").unwrap();
        assert_eq!(
            cr_msg,
            "Sources/TodoNotchCore/DesktopNavigationRules.swift:62:18 Swift 编译失败（引用了未定义标识符或成员）"
        );
    }

    #[test]
    #[ignore = "requires a local Xcode Swift frontend"]
    fn real_swift_parser_never_runs_the_installer_and_rejects_top_level_code_in_library_mode() {
        let path = "desktop/scripts/swarm-install.swift";
        let source = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap();
        let files = Files::from([(path, source.as_slice())]);
        let cancel = AtomicBool::new(false);
        assert_eq!(
            parse(&Check::SwiftParse, &files, &cancel, |cmd| Ok(cmd.spawn()?)).unwrap(),
            (0, None, None)
        );
        let (code, location, _) = parse(&Check::SwiftParseLibrary, &files, &cancel, |cmd| {
            Ok(cmd.spawn()?)
        })
        .unwrap();
        assert_eq!(code, 1);
        let detail = location.unwrap();
        assert!(detail.starts_with("desktop/scripts/swarm-install.swift:"));
        assert!(!detail.contains("install()"));
        cancel.store(true, Ordering::SeqCst);
        assert!(parse(&Check::SwiftParse, &files, &cancel, |_| panic!(
            "cancelled before spawn"
        ))
        .is_err());
    }
}
