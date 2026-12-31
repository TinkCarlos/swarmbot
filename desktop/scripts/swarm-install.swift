// macOS arm64 only. The existing pack command remains usable without touching /Applications.
import AppKit
import CryptoKit
import Darwin
import Foundation

let fm = FileManager.default
let desktop = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().standardizedFileURL
let workspace = NSWorkspace.shared
let name = "SwarmBot Fusion"
let bundleID = "com.swarmbot.fusion"
let appName = name + ".app"
let installed = URL(fileURLWithPath: "/Applications").appendingPathComponent(appName)
let profile = fm.homeDirectoryForCurrentUser.appendingPathComponent("Library/Application Support/swarmbot-fusion")
let mainBinary = "Contents/MacOS/\(name)"
let backend = "Contents/Resources/bundled-aioncore/darwin-arm64/aioncore"
let daemon = "Contents/Resources/swarm/swarmbot"
let lsregister = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"

struct Failure: Error, CustomStringConvertible {
    let description: String
    init(_ text: String) { description = text }
}

func check(_ ok: Bool, _ message: String) throws {
    if !ok { throw Failure(message) }
}

func log(_ message: String) {
    print("[swarm:install] \(message)")
    fflush(stdout)
}

@discardableResult
func run(_ args: [String], output: String? = nil, installedVersion: String? = nil, stream: Bool = false) throws -> String {
    let proc = Process()
    proc.executableURL = URL(fileURLWithPath: args[0])
    proc.arguments = Array(args.dropFirst())
    proc.currentDirectoryURL = desktop
    if let output {
        var env = ProcessInfo.processInfo.environment
        env["SWARM_PACKAGE_OUT"] = output
        env["SWARM_INSTALLED_VERSION"] = installedVersion
        proc.environment = env
    }
    let pipe = Pipe()
    if !stream { proc.standardOutput = pipe }
    try proc.run()
    let data = stream ? Data() : pipe.fileHandleForReading.readDataToEndOfFile()
    proc.waitUntilExit()
    try check(proc.terminationStatus == 0, "\(args.prefix(2).joined(separator: " ")) 退出码 \(proc.terminationStatus)")
    return String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
}

func inode(_ url: URL, _ kind: mode_t = S_IFDIR) throws -> ino_t {
    var s = stat()
    try check(lstat(url.path, &s) == 0 && s.st_mode & S_IFMT == kind, "路径不存在、类型错误或为符号链接：\(url.path)")
    return s.st_ino
}

func info(_ app: URL) throws -> [String: Any] {
    let data = try Data(contentsOf: app.appendingPathComponent("Contents/Info.plist"))
    guard let plist = try PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any] else {
        throw Failure("无法解析应用版本信息：\(app.path)")
    }
    return plist
}

func verifyApp(_ app: URL) throws -> ino_t {
    let id = try inode(app)
    try check(app.resolvingSymlinksInPath().path == app.path, "拒绝链接路径：\(app.path)")
    let plist = try info(app)
    try check(plist["CFBundleIdentifier"] as? String == bundleID && plist["CFBundleExecutable"] as? String == name,
              "应用标识不符：\(app.path)")
    for binary in [mainBinary, backend, daemon] {
        let file = app.appendingPathComponent(binary)
        _ = try inode(file, S_IFREG)
        try check(fm.isExecutableFile(atPath: file.path), "不可执行：\(binary)")
    }
    return id
}

// Compare every entry, including executable bits and framework links, without following links.
func manifest(_ app: URL) throws -> [String: String] {
    _ = try verifyApp(app)
    var entries = [String: String]()
    func visit(_ dir: URL) throws {
        for child in try fm.contentsOfDirectory(at: dir, includingPropertiesForKeys: nil) {
            var s = stat()
            try check(lstat(child.path, &s) == 0, "无法核对 \(child.path)")
            let key = String(child.path.dropFirst(app.path.count + 1))
            var value = "\(s.st_mode):"
            switch s.st_mode & S_IFMT {
            case S_IFDIR: try visit(child)
            case S_IFLNK: value += try fm.destinationOfSymbolicLink(atPath: child.path)
            case S_IFREG:
                let data = try Data(contentsOf: child, options: .mappedIfSafe)
                value += Data(SHA256.hash(data: data)).base64EncodedString()
            default: throw Failure("包内存在特殊文件：\(key)")
            }
            entries[key] = value
        }
    }
    try visit(app)
    return entries
}

struct Build: Equatable {
    let folder: URL
    let dirID: ino_t
    let appID: ino_t
    let contents: [String: String]
    let modified: Date
    var app: URL { folder.appendingPathComponent("mac-arm64/" + appName) }

    // Never recursively delete a directory just because its name starts with dist-.
    init(_ dir: URL) throws {
        folder = dir
        dirID = try inode(dir)
        let items = try fm.contentsOfDirectory(atPath: dir.path)
        let metadata = ["builder-debug.yml", "builder-effective-config.yaml"]
        try check(items.contains(metadata[0]) && Set(items).isSubset(of: metadata + ["mac-arm64"]), "含未知文件")
        for item in items where item != "mac-arm64" {
            _ = try inode(dir.appendingPathComponent(item), S_IFREG)
        }
        let debug = try String(contentsOf: dir.appendingPathComponent(metadata[0]), encoding: .utf8)
        try check(debug.contains("!\(dir.lastPathComponent){,/**/*}"), "与构建目录记录不符")
        let mac = dir.appendingPathComponent("mac-arm64")
        _ = try inode(mac)
        try check(try fm.contentsOfDirectory(atPath: mac.path) == [appName], "存在其他程序或文件")
        appID = try verifyApp(mac.appendingPathComponent(appName))
        let archive = mac.appendingPathComponent(appName + "/Contents/Resources/app.asar")
        _ = try inode(archive, S_IFREG)
        contents = try manifest(mac.appendingPathComponent(appName))
        modified = try archive.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate ?? .distantFuture
    }
}

func priorBuilds() throws -> [Build] {
    try fm.contentsOfDirectory(at: desktop, includingPropertiesForKeys: nil).compactMap { dir in
        guard dir.lastPathComponent.range(of: #"^dist-(swarm|swarm-install-[0-9A-F-]{36}|[a-z0-9-]+-[0-9]{8}(-[a-z0-9-]+)?)$"#,
                                         options: .regularExpression) != nil else { return nil }
        do { return try Build(dir) }
        catch { log("跳过未能确认的旧目录 \(dir.lastPathComponent)：\(error)"); return nil }
    }
}

struct Row {
    let pid: Int32
    let parent: Int32
    let path: String
}

func processes() throws -> [Row] {
    try run(["/bin/ps", "-axww", "-o", "pid=,ppid=,comm="]).split(separator: "\n").compactMap { line in
        let fields = line.split(maxSplits: 2, whereSeparator: \.isWhitespace)
        guard fields.count == 3, let pid = Int32(fields[0]), let ppid = Int32(fields[1]) else { return nil }
        return Row(pid: pid, parent: ppid, path: String(fields[2]).trimmingCharacters(in: .whitespaces))
    }
}

func runningApps() -> [NSRunningApplication] {
    NSRunningApplication.runningApplications(withBundleIdentifier: bundleID).filter { !$0.isTerminated }
}

func waitFor(_ seconds: TimeInterval, _ condition: () throws -> Bool) throws {
    let limit = Date().addingTimeInterval(seconds)
    repeat {
        if try condition() { return }
        RunLoop.current.run(until: Date().addingTimeInterval(0.25))
    } while Date() < limit
    throw Failure("等待超时（\(Int(seconds)) 秒）")
}

func requireIdle(_ app: NSRunningApplication, failedStartup: Bool) throws {
    let rows = try processes()
    guard let root = app.bundleURL, rows.contains(where: { $0.pid == app.processIdentifier && $0.path == root.appendingPathComponent(mainBinary).path })
    else { throw Failure("无法确认运行实例的来源") }
    let children = rows.filter { $0.parent == app.processIdentifier }
    let servicePaths = [backend, daemon].map { root.appendingPathComponent($0).path }
    let services = children.filter { servicePaths.contains($0.path) }
    let busy = "仍有任务、终端或其他子进程，请完成后再运行。不会强制退出。"
    try check(!app.isActive, "应用正在前台使用，请保存草稿后再更新。")
    if !failedStartup {
        try check(Set(services.map(\.path)) == Set(servicePaths), "核心服务尚未就绪，不能确认空闲")
    }
    try check(!rows.contains { row in services.contains { row.parent == $0.pid } }, busy)
    try check(children.allSatisfy { $0.path.hasPrefix(root.path + "/Contents/Frameworks/") || servicePaths.contains($0.path) }, busy)
    let db = profile.appendingPathComponent("collaboration/swarm.db")
    // A first launch can fail before it creates the database. Never use this exception for an existing instance.
    if failedStartup && !fm.fileExists(atPath: db.path) && !services.contains(where: { $0.path.hasSuffix("/swarmbot") }) {
        return
    }
    _ = try inode(db, S_IFREG)
    let active = "('pending','planning','running','verifying','recovering','stopping')"
    let sql = """
    SELECT EXISTS(SELECT 1 FROM swarm_turn_runs WHERE terminal_receipt_json IS NULL)
        OR EXISTS(SELECT 1 FROM swarm_group_turns WHERE status IN \(active))
        OR EXISTS(SELECT 1 FROM swarm_direct_turns WHERE status IN \(active));
    """
    try check(try run(["/usr/bin/sqlite3", "-readonly", db.path, sql]) == "0", busy)
}

func quit(_ app: NSRunningApplication, failedStartup: Bool = false) throws {
    try requireIdle(app, failedStartup: failedStartup)
    guard let path = app.bundleURL?.path else { throw Failure("运行目录不可用") }
    log("请求空闲实例正常退出 \(path)")
    try check(app.terminate(), "应用拒绝退出，未强制结束")
    try waitFor(18) {
        let rows = try processes()
        return runningApps().isEmpty && !rows.contains { $0.path.hasPrefix(path + "/") }
    }
}

@discardableResult
func unregister(_ app: URL) throws -> Bool {
    func registered() -> Bool {
        workspace.urlsForApplications(withBundleIdentifier: bundleID).contains { $0.path == app.path }
    }
    // lsregister -u returns -10814 for an already absent entry.
    guard registered() else { return false }
    do { try run([lsregister, "-u", app.path]) }
    catch { if registered() { throw error } }
    return true
}

func register() throws {
    try run([lsregister, "-f", installed.path])
    let resolved = workspace.urlForApplication(withBundleIdentifier: bundleID)
    try check(resolved?.path == installed.path, "系统启动路径错误：\(resolved?.path ?? "未注册")")
}

func launch(_ target: URL, token: String? = nil) throws -> NSRunningApplication {
    let options = NSWorkspace.OpenConfiguration()
    options.activates = false
    options.promptsUserIfNeeded = false
    options.environment = [:]
    if let token { options.arguments = ["--swarm-install-check=" + token] }
    var launched: NSRunningApplication?
    var launchError: Error?
    workspace.openApplication(at: target, configuration: options) { app, error in
        launched = app
        launchError = error
    }
    try waitFor(20) { launched != nil || launchError != nil }
    if let error = launchError { throw error }
    guard let app = launched, !app.isTerminated else { throw Failure("应用在启动时提前退出") }
    try check(app.bundleURL?.path == target.path, "实际启动位置错误：\(app.bundleURL?.path ?? "未知")")
    return app
}

func verifyLaunch(_ app: NSRunningApplication, receipt: URL) throws {
    try waitFor(50) {
        try check(!app.isTerminated, "应用启动后已退出")
        guard fm.fileExists(atPath: receipt.path) else { return false }
        _ = try inode(receipt, S_IFREG)
        let result = try String(contentsOf: receipt, encoding: .utf8)
        if result.isEmpty { return false }
        try check(result == "\(app.processIdentifier) ok", "工作台就绪检查失败：\(result.prefix(80))")
        return true
    }
    try verifyProcesses(app)
    log("LAUNCH_OK pid=\(app.processIdentifier) \(installed.path) renderer + AionCore /health + WorkbenchSnapshot")
}

func verifyProcesses(_ app: NSRunningApplication) throws {
    let pid = app.processIdentifier
    try check(!app.isTerminated && app.bundleURL?.path == installed.path, "本次启动的实例已退出或路径错误")
    let rows = try processes()
    try check(rows.contains { $0.pid == pid && $0.path == installed.appendingPathComponent(mainBinary).path }, "主进程路径不符")
    for service in [backend, daemon] {
        let path = installed.appendingPathComponent(service).path
        guard let child = rows.first(where: { $0.parent == pid && $0.path == path }) else {
            throw Failure("核心服务路径不符：\(path)")
        }
        log("SERVICE_OK pid=\(child.pid) \(path)")
    }
}

func swap(_ from: URL, _ to: URL, replacing: Bool) throws {
    if renamex_np(from.path, to.path, UInt32(replacing ? RENAME_SWAP : RENAME_EXCL)) != 0 {
        throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
    }
}

func install() throws {
    #if !arch(arm64)
    throw Failure("当前仅支持 macOS arm64 本机安装")
    #endif
    try check(getuid() != 0 && fm.isWritableFile(atPath: "/Applications"), "请使用具备 /Applications 写权限的普通用户运行")
    let lock = fm.temporaryDirectory.appendingPathComponent(bundleID + ".install.lock")
    let fd = open(lock.path, O_CREAT | O_RDWR | O_EXLOCK | O_NONBLOCK | O_NOFOLLOW, 0o600)
    try check(fd >= 0, "无法获得安装锁，可能已有更新正在运行。")
    defer { close(fd) }

    let previous = fm.fileExists(atPath: installed.path) ? try verifyApp(installed) : nil
    let previousInfo = previous == nil ? nil : try info(installed)
    let installedVersion = previousInfo?["CFBundleShortVersionString"] as? String
    let installedBuildVersion = previousInfo?["CFBundleVersion"] as? String
    let installedBuiltAt = previousInfo?["SwarmBotBuildTime"] as? String
    try check(previous == nil || installedVersion != nil, "无法确定已安装版本，停止更新")
    let old = try priorBuilds()
    let output = desktop.appendingPathComponent("dist-swarm-install-" + UUID().uuidString)
    try fm.createDirectory(at: output, withIntermediateDirectories: false)
    log("1/4 构建并验证 \(output.lastPathComponent)")
    try run(["/usr/bin/env", "bun", "run", "swarm:pack"], output: output.lastPathComponent,
            installedVersion: installedVersion, stream: true)
    let build = try Build(output)
    let stamp = try info(build.app)
    guard let version = stamp["CFBundleShortVersionString"] as? String,
          let builtAt = stamp["SwarmBotBuildTime"] as? String else { throw Failure("缺少构建信息") }
    log("版本 \(installedVersion ?? "首次安装") → \(version)  构建时间 \(builtAt)")
    let expected = build.contents
    let stage = installed.deletingLastPathComponent().appendingPathComponent(".SwarmBot-Fusion-update." + UUID().uuidString)
    try fm.createDirectory(at: stage, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
    let copy = stage.appendingPathComponent(appName)
    var keepBackup = false
    defer {
        if keepBackup { log("保留回退目录：\(stage.path)") }
        else if fm.fileExists(atPath: stage.path) {
            do { try fm.removeItem(at: stage) }
            catch { log("无法回收临时目录 \(stage.path)：\(error)") }
        }
    }
    log("2/4 同卷暂存并比对程序包")
    try run(["/usr/bin/ditto", build.app.path, copy.path])
    try check(try manifest(copy) == expected, "暂存副本与打包内容不符")
    let newID = try verifyApp(copy)

    let removable = old.filter { $0.modified < build.modified && (try? Build($0.folder)) == $0 }
    let instances = runningApps()
    try check(instances.count <= 1, "存在多个实例，已停止更新")
    let knownPaths = removable.map { $0.app.path } + [installed.path]
    let original = instances.first?.bundleURL
    let originalID = try original.map { try verifyApp($0) }
    if let current = instances.first {
        try check(knownPaths.contains(original?.path ?? ""), "存在其他位置的实例，请先关闭它")
        try quit(current)
    }
    let token = UUID().uuidString.replacingOccurrences(of: "-", with: "")
    let receipt = profile.appendingPathComponent(".install-" + token)
    defer {
        if unlink(receipt.path) != 0 && errno != ENOENT {
            log("无法清理启动回执 \(receipt.path)，错误码 \(errno)")
        }
    }

    var launched: NSRunningApplication?
    var unregistered = [Build]()
    var removed = Set<ino_t>()
    do {
        let rows = try processes()
        try check(runningApps().isEmpty && !rows.contains { row in knownPaths.contains { row.path.hasPrefix($0 + "/") } },
                  "仍有相关进程，取消安装")
        if let previous {
            try check(try verifyApp(installed) == previous, "构建期间安装目录已变化")
            let currentInfo = try info(installed)
            try check(currentInfo["CFBundleShortVersionString"] as? String == installedVersion
                      && currentInfo["CFBundleVersion"] as? String == installedBuildVersion
                      && currentInfo["SwarmBotBuildTime"] as? String == installedBuiltAt,
                      "构建期间已安装版本已变化")
        }
        try swap(copy, installed, replacing: previous != nil)
        keepBackup = true
        try check(try manifest(installed) == expected, "安装后内容校验失败")
        log("3/4 INSTALL_OK \(expected.count) 项一致，启动验收")
        let verify = "require('./scripts/swarm-afterPack.cjs').verifyPackagedStartup(process.argv[1],process.argv[2]).catch(e=>{console.error(e);process.exitCode=1})"
        try run(["/usr/bin/env", "node", "-e", verify, installed.appendingPathComponent("Contents/Resources").path, name], stream: true)
        for candidate in removable where try unregister(candidate.app) {
            unregistered.append(candidate)
        }
        try unregister(build.app)
        try register()
        let app = try launch(installed, token: token)
        launched = app
        try verifyLaunch(app, receipt: receipt)
        try unregister(build.app)
        try register()
        try check(try verifyApp(installed) == newID && !app.isTerminated, "无法确认最终运行路径")
        log("4/4 清理已确认的旧构建")
        for item in removable {
            guard (try? Build(item.folder)) == item else {
                log("保留已变化或较新的目录：\(item.folder.path)")
                if unregistered.contains(item), (try? inode(item.app)) == item.appID {
                    try run([lsregister, "-f", item.app.path])
                }
                continue
            }
            try check(try !processes().contains { $0.path.hasPrefix(item.folder.path + "/") }, "旧构建仍在使用：\(item.folder.path)")
            try fm.removeItem(at: item.folder)
            removed.insert(item.dirID)
            log("已删除 \(item.folder.lastPathComponent)")
        }
        try verifyProcesses(app)
        try register()
        try check(try inode(installed) == newID, "安装完成前程序目录已变化")
        if let previous { try check(try verifyApp(copy) == previous, "回退副本身份变化") }
        try check(try fm.contentsOfDirectory(atPath: stage.path) == (previous == nil ? [] : [appName]), "回退目录包含意外文件")
    } catch {
        log("更新失败：\(error)")
        // Registration and relaunch are independent recovery steps. Report all failures.
        var recoveryErrors = [String]()
        func recover(_ operation: () throws -> Void) {
            do { try operation() }
            catch { recoveryErrors.append(String(describing: error)) }
        }
        if keepBackup {
            if let app = launched, !app.isTerminated {
                try check(try inode(installed) == newID, "新包身份变化，不自动退出")
                try quit(app, failedStartup: true)
            }
            let active = try processes()
            try check(!active.contains { $0.path.hasPrefix(installed.path + "/") }, "新包仍有活动进程，已保留现场")
            // The failed package may have an invalid executable. Only check directory identity here.
            try check(try inode(installed) == newID, "安装目录已被其他程序修改")
            if let previous {
                try check(try verifyApp(copy) == previous, "旧版身份已变化")
                try swap(copy, installed, replacing: true)
                log("已恢复旧版")
            } else {
                recover { try unregister(installed) }
                try swap(installed, copy, replacing: false)
            }
            keepBackup = false
        }
        if let original, let originalID, runningApps().isEmpty {
            recover {
                try check(try verifyApp(original) == originalID, "原实例目录身份已变化，拒绝启动")
                _ = try launch(original)
                log("已重启切换前的实例 \(original.path)")
            }
        }
        for item in unregistered where !removed.contains(item.dirID) {
            recover {
                try check(try inode(item.app) == item.appID, "旧构建目录身份已变化：\(item.app.path)")
                try run([lsregister, "-f", item.app.path])
            }
        }
        if let previous {
            recover {
                try check(try inode(installed) == previous, "旧安装身份已变化，未重新注册")
                try register()
            }
        }
        if !recoveryErrors.isEmpty { throw Failure("\(error)\n恢复异常：\(recoveryErrors.joined(separator: "，"))") }
        throw error
    }

    try fm.removeItem(at: stage)
    keepBackup = false
    log("UPDATE_OK v\(version)  \(builtAt)  \(installed.path)  本地构建 \(build.app.path)")
}

do {
    try install()
} catch {
    FileHandle.standardError.write(Data("[swarm:install] 失败：\(error)\n".utf8))
    exit(1)
}
