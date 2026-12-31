#![cfg(target_os = "macos")]

use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Duration,
};
use swarmbot::{
    new_uuid, os_proc,
    runtime::{self, RuntimeConfig, V2Config},
    sha256_hex,
    workspace::review::{compute_bounded_myers, BoundedDiff},
};

struct Fixture {
    base: PathBuf,
    data: PathBuf,
    project: PathBuf,
    daemon: Option<thread::JoinHandle<swarmbot::storage::ApiResult<()>>>,
}
const SECRET: [u8; 32] = [0x28; 32];
impl Fixture {
    fn new() -> Self {
        let base = Path::new("/tmp")
            .canonicalize()
            .unwrap()
            .join(format!("sr-{}", &new_uuid()[..12]));
        fs::create_dir(&base).unwrap();
        let data = base.join("data");
        let project = base.join("repo");
        for p in [&data, &project] {
            fs::create_dir(p).unwrap();
            fs::set_permissions(p, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let worker = base.join("worker.sh");
        fs::write(&worker, r#"#!/bin/sh
input=$(/bin/cat)
case "$input" in *'wait-stop'*) while :; do :; done;; esac
case "$input" in *'当前任务：重试文件'*) ;; *'retry-first'*) echo '{"ok":false,"error":"isolated failure"}'; exit 0;; esac
case "$input" in *'hold-auto'*)
    : > .auto-ready
    while [ ! -f .auto-resume ]; do /bin/sleep 0.01; done
    /bin/rm .auto-ready .auto-resume;;
esac
case "$input" in *'nochange'*) ;; *) printf '甲\n乙\n' > note.txt;; esac
printf '%s\n' '{"ok":true,"text":"review fixture"}'
"#).unwrap();
        let mut f = Self {
            base,
            data,
            project,
            daemon: None,
        };
        f.start();
        f.ok("WorkbenchCreateBot",json!({"bot":{"id":"writer","name":"Writer","agent":"codex","enabled":true,"routingPrompt":"Write","permissionMode":"agent","seatbeltProfile":"workspace_write"}}));
        f
    }
    fn start(&mut self) {
        let data = self.data.clone();
        let worker = self.base.join("worker.sh");
        self.daemon = Some(thread::spawn(move || {
            runtime::run_daemon_v2(
                &data,
                RuntimeConfig::default(),
                V2Config {
                    handshake_secret: SECRET,
                    node: Some("/bin/sh".into()),
                    worker: Some(worker),
                },
            )
        }));
        os_proc::wait_until(
            || self.data.join("runtime.sock").exists(),
            Duration::from_secs(5),
            "review socket",
        )
        .unwrap();
    }
    fn close(&mut self) {
        if let Some(handle) = self.daemon.take() {
            self.ok("Shutdown", json!({}));
            handle.join().unwrap().unwrap();
        }
    }
    fn call(&self, op: &str, body: Value) -> Value {
        runtime::call_uds_v2(&self.data, &SECRET, op, body, Some(new_uuid())).unwrap()
    }
    fn ok(&self, op: &str, body: Value) -> Value {
        let r = self.call(op, body);
        assert_eq!(r["ok"], true, "{op}: {r}");
        r
    }
    fn code(&self, op: &str, body: Value, code: &str) {
        let r = self.call(op, body);
        assert_eq!(r["code"], code, "{op}: {r}");
    }
    fn project_group(&self) -> (String, String) {
        self.project_group_at(&self.project)
    }
    fn project_group_at(&self, root: &Path) -> (String, String) {
        let meta = fs::metadata(root).unwrap();
        let p=self.ok("WorkbenchAddProject",json!({"workspace":root,"workspaceIdentity":format!("{}:{}",meta.dev(),meta.ino())}));
        let g=self.ok("WorkbenchCreateGroup",json!({"group":{"name":"Review","ownerId":"writer","memberIds":[],"projectId":p["createdId"]}}));
        (
            p["createdId"].as_str().unwrap().into(),
            g["createdId"].as_str().unwrap().into(),
        )
    }
    fn session(&self, g: &str) -> String {
        self.ok(
            "WorkbenchCreateSession",
            json!({"kind":"group","targetId":g}),
        )["createdId"]
            .as_str()
            .unwrap()
            .into()
    }
    fn settled(&self, id: &str) -> Value {
        let mut result = Value::Null;
        os_proc::wait_until(
            || {
                result = self.ok("WorkbenchSnapshot", json!({}))["data"]["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["id"] == id)
                    .unwrap()
                    .clone();
                matches!(
                    result["status"].as_str(),
                    Some("done" | "failed" | "unknown" | "stopped")
                )
            },
            Duration::from_secs(7),
            "review turn settled",
        )
        .unwrap();
        result
    }
    fn submit(&self, id: &str, text: &str) -> Value {
        self.ok(
            "WorkbenchSend",
            json!({"id":id,"text":text,"publishMode":"patch_only","workspacePaths":["note.txt"]}),
        );
        self.settled(id)
    }
    fn db(&self) -> Connection {
        Connection::open(self.data.join("swarm.db")).unwrap()
    }
    fn hold_root(&self, root: &Path) -> fs::File {
        let meta = fs::metadata(root).unwrap();
        let path = self
            .data
            .join(".swarmbot-workspaces")
            .join(format!("lock-{}:{}", meta.dev(), meta.ino()));
        let lock = fs::File::open(path).unwrap();
        lock.lock().unwrap();
        lock
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if self.daemon.is_some() && !thread::panicking() {
            self.close();
        }
        if self.daemon.is_none() {
            fs::remove_dir_all(&self.base).unwrap();
        }
    }
}

fn zip_document(path: &Path, name: &str, xml: &str) {
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    zip.start_file(name, zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(xml.as_bytes()).unwrap();
    zip.finish().unwrap();
}

#[test]
fn api19_binding_lazy_pages_office_aliases_and_approval_bounds() {
    let f = Fixture::new();
    let free = f.ok(
        "WorkbenchCreateGroup",
        json!({"group":{"name":"Unbound","ownerId":"writer","memberIds":[]}}),
    );
    f.code(
        "ListFiles",
        json!({"groupId":free["createdId"]}),
        "NO_WORKSPACE",
    );
    let (p, g) = f.project_group();
    fs::create_dir(f.project.join("folder")).unwrap();
    fs::write(f.project.join("folder/needle.txt"), "readable").unwrap();
    fs::write(f.project.join("a.txt"), "a").unwrap();
    fs::write(f.project.join(".env"), "hidden").unwrap();
    fs::create_dir(f.project.join(".git")).unwrap();
    fs::write(f.project.join(".git/config"), "hidden").unwrap();
    fs::write(f.base.join("outside"), "outside").unwrap();
    std::os::unix::fs::symlink(f.base.join("outside"), f.project.join("outside-link")).unwrap();
    fs::hard_link(f.base.join("outside"), f.project.join("outside-hard")).unwrap();
    let page = f.ok("ListFiles", json!({"groupId":g,"limit":1}));
    let b = &page["binding"];
    assert_eq!(page["entries"][0]["relativePath"], "a.txt");
    let subsequent = f.ok(
        "ListFiles",
        json!({"groupId":g,"binding":b,"cursor":page["next"],"limit":1}),
    );
    assert_eq!(subsequent["entries"][0]["relativePath"], "folder");
    assert_eq!(
        f.ok("ListFiles", json!({"groupId":g,"name":" Needle "}))["entries"][0]["relativePath"],
        "folder/needle.txt"
    );
    for path in ["outside-link", "outside-hard", ".git/config", ".env"] {
        f.code("ReadFile", json!({"binding":b,"path":path}), "UNAVAILABLE");
    }
    zip_document(&f.project.join("note.docx"),"word/document.xml","<w:document xmlns:w='http://schemas.openxmlformats.org/wordprocessingml/2006/main'><w:body><w:p><w:r><w:t>文档内容</w:t></w:r></w:p></w:body></w:document>");
    zip_document(&f.project.join("sheet.xlsx"),"xl/worksheets/sheet1.xml","<worksheet><sheetData><row><c t='inlineStr'><is><t>表格内容</t></is></c></row></sheetData></worksheet>");
    for (path, text) in [("note.docx", "文档内容"), ("sheet.xlsx", "表格内容")] {
        let r = f.ok("ReadFile", json!({"groupId":g,"path":path}));
        assert_eq!(r["incomplete"], true);
        assert!(r["text"].as_str().unwrap().contains(text), "{r}");
    }
    for n in [2047, 2048, 2049] {
        let key = format!("file{n}.txt");
        fs::write(f.project.join(&key), "x".repeat(n)).unwrap();
        let a = f.ok("PrepareAttachment", json!({"binding":b,"path":key}));
        assert_eq!(
            a["attachment"]["preview"].as_str().unwrap().len(),
            n.min(2048)
        );
        assert_eq!(a["attachment"]["truncated"], n > 2048);
    }
    let assets_before = || f.db().query_row(
        "SELECT group_concat(id||':'||updated_ms||':'||state) FROM swarm_assets WHERE kind='group_attachment'",
        [], |r| r.get::<_,String>(0),
    ).unwrap();
    let before = assets_before();
    let rejected = f.call("PrepareAttachment", json!({"binding":b,"paths":["file2049.txt","outside-link"]}));
    assert_eq!(rejected["ok"], false);
    assert_eq!(assets_before(), before);

    let keys = [
        "a.txt",
        "file2047.txt",
        "file2048.txt",
        "file2049.txt",
        "folder/needle.txt",
    ];
    assert_eq!(
        f.ok("PrepareAttachment", json!({"binding":b,"paths":keys}))["attachments"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    let too_many_paths: Vec<String> = (0..33).map(|i| format!("att-over-{i}.txt")).collect();
    f.code(
        "PrepareAttachment",
        json!({"binding":b,"paths":too_many_paths}),
        "INVALID_WORKSPACE_PLAN",
    );
    fs::write(
        f.project.join("credential-test.txt"),
        "password = isolated-test",
    )
    .unwrap();
    fs::write(f.project.join("blocked.txt"), "password = isolated-test").unwrap();
    let redacted_att = f.ok(
        "PrepareAttachment",
        json!({"binding":b,"path":"blocked.txt"}),
    );
    assert_eq!(
        redacted_att["attachment"]["preview"],
        json!("password = [REDACTED:SECRET]")
    );
    fs::write(f.project.join("credentials.txt"), "never opened").unwrap();
    assert_ne!(
        f.call(
            "PrepareAttachment",
            json!({"binding":b,"path":"credentials.txt"})
        )["ok"],
        true
    );
    for n in [0, 1, 32, 33] {
        let paths: Vec<_> = (0..n).map(|i| format!("new{i}.txt")).collect();
        let r = f.call("PrepareWorkspaceScope", json!({"groupId":g,"paths":paths}));
        assert_eq!(r["ok"], matches!(n, 1 | 32), "{r}");
    }
    for n in [96 * 1024 - 1, 96 * 1024, 96 * 1024 + 1] {
        fs::write(f.project.join("budget.txt"), "x".repeat(n)).unwrap();
        let r = f.call(
            "PrepareWorkspaceScope",
            json!({"binding":b,"paths":["budget.txt"]}),
        );
        assert_eq!(r["ok"], n <= 96 * 1024, "{r}");
    }
    let new = f.base.join("new-root");
    fs::create_dir(&new).unwrap();
    let m = fs::metadata(&new).unwrap();
    f.ok(
        "WorkbenchUpdateProject",
        json!({"id":p,"workspace":new,"workspaceIdentity":format!("{}:{}",m.dev(),m.ino())}),
    );
    f.code("ReadFile", json!({"binding":b,"path":"a.txt"}), "STALE");
}

#[test]
fn api20_bounded_myers_preserves_existence_and_line_endings() {
    assert!(matches!(
        compute_bounded_myers(None, Some(b"")),
        BoundedDiff::Counted {
            added: 0,
            removed: 0,
            ..
        }
    ));
    let old = format!("{}\n复\n复\n", "中".repeat(12_000));
    let new = format!("{old}新\n");
    assert!(matches!(
        compute_bounded_myers(Some(old.as_bytes()), Some(new.as_bytes())),
        BoundedDiff::Counted {
            added: 1,
            removed: 0,
            ..
        }
    ));
    for new in [b"a\r\n".as_slice(), b"a"] {
        assert!(matches!(
            compute_bounded_myers(Some(b"a\n"), Some(new)),
            BoundedDiff::Counted {
                eol_change: true,
                ..
            }
        ));
    }
    assert!(matches!(
        compute_bounded_myers(None, Some("x\n".repeat(100_001).as_bytes())),
        BoundedDiff::Uncountable(_)
    ));
    let a = "a\n".repeat(4000);
    let b = "b\n".repeat(4000);
    assert!(matches!(
        compute_bounded_myers(Some(a.as_bytes()), Some(b.as_bytes())),
        BoundedDiff::Uncountable(_)
    ));
}

#[test]
fn workbench_uds_receipts_events_and_api23_approval() {
    let f = Fixture::new();
    fs::write(f.project.join("note.txt"), "甲\n").unwrap();
    let (_, g) = f.project_group();
    let id = f.session(&g);
    let mut changes = vec![];
    for _ in 0..2 {
        let s = f.submit(&id, "追加第二行");
        assert_eq!(s["status"], "done", "{s}");
        let reply = s["messages"].as_array().unwrap().last().unwrap();
        let (turn, run) = (&reply["turnId"], &reply["runId"]);
        let raw_stop = runtime::call_uds_v2_on_socket(
            &f.data,
            &SECRET,
            false,
            "StopTurn",
            json!({"groupId":g,"turnId":turn}),
            None,
        )
        .unwrap();
        assert_eq!(raw_stop["code"], "FORBIDDEN");
        let snap = f.ok("ReadSnapshot", json!({"groupId":g,"turnId":turn}));
        assert_eq!(snap["selectedTurn"]["runs"][0]["runId"], *run);
        let history = f.ok("ReadHistory", json!({"groupId":g,"runId":run}));
        assert!(history["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["runId"] == *run));
        let e = f.ok(
            "RunEvents",
            json!({"rootRunId":reply["rootRunId"],"groupId":g,"turnId":turn,"runId":run,"limit":1}),
        );
        assert_eq!(e["streams"][0]["events"][0]["kind"], "started");
        assert_eq!(e["streams"][0]["hasMore"], true);
        let e = f.ok(
            "RunEvents",
            json!({"rootRunId":reply["rootRunId"],"afterSeqByRun":{(run.as_str().unwrap()):1}}),
        );
        assert_eq!(e["streams"][0]["events"][0]["kind"], "finished");
        assert!(e["nodes"][0]["telemetry"]["durationMs"].is_i64());
        f.code(
            "RunEvents",
            json!({"rootRunId":reply["rootRunId"],"groupId":"other"}),
            "UNAVAILABLE",
        );
        let item =
            f.ok("Changes", json!({"groupId":g,"turnId":turn,"runIds":[run]}))["items"][0].clone();
        assert_eq!(item["availability"], "available", "{item}");
        assert_eq!(item["files"][0]["counts"], json!({"added":1,"removed":0}));
        let k = &item["runKey"];
        let p = f
            .data
            .join(".swarmbot-workspaces")
            .join(run.as_str().unwrap())
            .join("changes.patch");
        let original = fs::read(&p).unwrap();
        let mut raw = String::new();
        let mut offset = 0;
        loop {
            let chunk=f.ok("ReadChange",json!({"runKey":k,"revision":item["revision"],"mode":"raw","offset":offset,"limit":11}));
            raw.push_str(chunk["text"].as_str().unwrap());
            let Some(next) = chunk["next"].as_u64() else {
                break;
            };
            offset = next;
        }
        assert_eq!(raw.as_bytes(), original);
        let a=f.ok("ReadChange",json!({"groupId":g,"turnId":turn,"runId":run,"revision":item["revision"],"mode":"lines","path":"note.txt","limit":4}));
        assert_eq!(a["text"], "甲\n");
        assert!(a["next"].is_u64());
        assert_eq!(fs::read(p).unwrap(), original);
        changes.push((item, sha256_hex(&original)));
    }
    assert_ne!(changes[0].0["runKey"], changes[1].0["runKey"]);
    assert_eq!(changes[0].1, changes[1].1);
    assert_eq!(
        f.db()
            .query_row("SELECT count(*) FROM swarm_export_previews", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    let patch = |i: usize, extras: Value| {
        let mut body = changes[i].0["runKey"].clone();
        body.as_object_mut()
            .unwrap()
            .extend(extras.as_object().unwrap().clone());
        body
    };
    let prepare = |i| {
        f.ok(
            "WorkspacePatch",
            patch(
                i,
                json!({"action":"prepare","revision":changes[i].0["revision"]}),
            ),
        )
    };
    let first = prepare(0);
    let second = prepare(0);
    assert_eq!(first["expiresInMs"], 300000);
    assert_ne!(first["reviewId"], second["reviewId"]);
    let revoke = patch(0, json!({"action":"discard","reviewId":first["reviewId"]}));
    for _ in 0..2 {
        assert_eq!(f.ok("WorkspacePatch", revoke.clone())["discarded"], false);
    }
    let confirm = patch(
        0,
        json!({"action":"confirm","patchId":second["patchId"],"sha256":second["sha256"],"reviewId":second["reviewId"],"applySeq":second["applySeq"],"confirm":true}),
    );
    assert_eq!(
        f.ok("WorkspacePatch", confirm.clone())["publication"],
        "applied"
    );
    assert_eq!(f.ok("WorkspacePatch", confirm)["deduplicated"], true);
    assert_eq!(
        fs::read_to_string(f.project.join("note.txt")).unwrap(),
        "甲\n乙\n"
    );
    let (id,seq,digest,grant):(String,i64,String,i64)=f.db().query_row("SELECT id,apply_seq,review_digest,publish_granted FROM swarm_patch_applies WHERE status='applied'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
    assert_eq!((seq, digest.len(), grant), (1, 64, 1));
    let receipt: Value = serde_json::from_slice(
        &fs::read(
            f.data
                .join(".swarmbot-workspaces")
                .join(second["patchId"].as_str().unwrap())
                .join("published.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(receipt["applyId"], id);
    assert_eq!(receipt["applySeq"], seq);
    assert_eq!(receipt["reviewDigest"], digest);
    assert!(
        f.ok("ReadDiagnostics", json!({"limit":4}))["records"]
            .as_array()
            .unwrap()
            .len()
            <= 4
    );
    assert_eq!(
        f.db()
            .query_row(
                "SELECT count(*) FROM swarm_assets WHERE kind='workspace_patch'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        2
    );
}

fn git(root: &Path, args: &[&str], input: Option<&str>) -> String {
    let mut cmd = Command::new("/usr/bin/git");
    cmd.current_dir(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    if let Some(input) = input {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().into()
}

#[test]
fn api21_staged_unstaged_unborn_ignore_pack_and_readonly_index() {
    let f = Fixture::new();
    let (_, g) = f.project_group();
    git(&f.project, &["init", "-q"], None);
    fs::write(f.project.join("note.txt"), "A\n").unwrap();
    git(&f.project, &["add", "note.txt"], None);
    let unborn = f.ok("GitChanges", json!({"groupId":g}));
    assert!(unborn["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["section"] == "staged"));
    let tree = git(&f.project, &["write-tree"], None);
    let commit = git(
        &f.project,
        &["commit-tree", &tree, "-m", "isolated review"],
        None,
    );
    git(&f.project, &["update-ref", "HEAD", &commit], None);
    git(&f.project, &["gc", "--aggressive", "--prune=now"], None);
    assert!(fs::read_dir(f.project.join(".git/objects/pack"))
        .unwrap()
        .any(|e| e.unwrap().path().extension().is_some_and(|x| x == "pack")));
    fs::write(f.project.join("note.txt"), "B\n").unwrap();
    git(&f.project, &["add", "note.txt"], None);
    let original = fs::metadata(f.project.join("note.txt"))
        .unwrap()
        .modified()
        .unwrap();
    fs::write(f.project.join("note.txt"), "C\n").unwrap();
    fs::File::options()
        .write(true)
        .open(f.project.join("note.txt"))
        .unwrap()
        .set_modified(original)
        .unwrap();
    fs::write(f.project.join(".gitignore"), "*.tmp\n!show.tmp\n").unwrap();
    fs::write(f.project.join("hide.tmp"), "ignored").unwrap();
    fs::write(f.project.join("show.tmp"), "untracked").unwrap();
    let index = f.project.join(".git/index");
    let stamp = fs::metadata(&index).unwrap().modified().unwrap();
    let sha = sha256_hex(&fs::read(&index).unwrap());
    let listed = f.ok("GitChanges", json!({"groupId":g}));
    let entries = listed["entries"].as_array().unwrap();
    assert!(entries.iter().any(|v| v["path"] == "show.tmp"));
    assert!(!entries.iter().any(|v| v["path"] == "hide.tmp"));
    for (section, left, right) in [("staged", "A\n", "B\n"), ("unstaged", "B\n", "C\n")] {
        let entry = entries
            .iter()
            .find(|v| v["section"] == section && v["path"] == "note.txt")
            .unwrap();
        let sides = |snapshot: &Value, offset| json!({"binding":listed["binding"],"snapshot":snapshot,"section":section,"entryId":entry["entryId"],"offset":offset});
        assert_eq!(
            f.ok("GitSides", sides(&listed["snapshot"], 0))["text"],
            left
        );
        assert_eq!(
            f.ok("GitSides", sides(&listed["snapshot"], 2))["text"],
            right
        );
        let other = f.ok("GitChanges", json!({"groupId":g,"limit":1}));
        f.code("GitSides", sides(&other["snapshot"], 0), "STALE");
    }
    assert_eq!(fs::metadata(&index).unwrap().modified().unwrap(), stamp);
    assert_eq!(sha256_hex(&fs::read(&index).unwrap()), sha);

    let repeated = (0..900)
        .map(|i| format!("review fixture line {i}\n"))
        .collect::<String>();
    let delta_path = f.project.join("delta.txt");
    fs::write(&delta_path, format!("old\n{repeated}")).unwrap();
    git(&f.project, &["add", "delta.txt"], None);
    let tree = git(&f.project, &["write-tree"], None);
    let left = git(&f.project, &["rev-parse", ":delta.txt"], None);
    let parent = git(
        &f.project,
        &["commit-tree", &tree, "-p", &commit, "-m", "pack base"],
        None,
    );
    git(&f.project, &["update-ref", "HEAD", &parent], None);
    fs::write(&delta_path, format!("new\n{repeated}")).unwrap();
    git(&f.project, &["add", "delta.txt"], None);
    let right = git(&f.project, &["rev-parse", ":delta.txt"], None);
    let tree = git(&f.project, &["write-tree"], None);
    let child = git(
        &f.project,
        &["commit-tree", &tree, "-p", &parent, "-m", "pack delta"],
        None,
    );
    git(
        &f.project,
        &["update-ref", "refs/heads/fixture-delta", &child],
        None,
    );
    git(&f.project, &["gc", "--aggressive", "--prune=now"], None);
    let idx = fs::read_dir(f.project.join(".git/objects/pack"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|v| v == "idx"))
        .unwrap();
    let pack = git(
        &f.project,
        &["verify-pack", "-v", idx.to_str().unwrap()],
        None,
    );
    assert!(pack.lines().any(
        |s| (s.starts_with(&left) || s.starts_with(&right)) && s.split_whitespace().count() > 5
    ));
    let page = f.ok("GitChanges", json!({"groupId":g}));
    let entry = page["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["path"] == "delta.txt" && e["section"] == "staged")
        .unwrap();
    let sides=f.ok("GitSides",json!({"binding":page["binding"],"snapshot":page["snapshot"],"section":"staged","entryId":entry["entryId"]}));
    assert!(sides["text"].as_str().unwrap().starts_with("old\n"));

    let ids: Vec<_> = ["base\n", "ours\n", "theirs\n"]
        .iter()
        .map(|s| git(&f.project, &["hash-object", "-w", "--stdin"], Some(s)))
        .collect();
    let stages = ids
        .iter()
        .enumerate()
        .map(|(i, oid)| format!("100644 {oid} {}\tconflict.txt\n", i + 1))
        .collect::<String>();
    git(&f.project, &["update-index", "--index-info"], Some(&stages));
    let stamp = fs::metadata(&index).unwrap().modified().unwrap();
    let sha = sha256_hex(&fs::read(&index).unwrap());
    let conflicted = f.ok("GitChanges", json!({"groupId":g}));
    let entry = conflicted["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["section"] == "conflict")
        .unwrap();
    assert_eq!(entry["sides"]["conflictStages"], json!([true, true, true]));
    assert_eq!(entry["comparable"], false);
    assert_eq!(fs::metadata(&index).unwrap().modified().unwrap(), stamp);
    assert_eq!(sha256_hex(&fs::read(&index).unwrap()), sha);

    let bind = |dir: &Path| {
        let m = fs::metadata(dir).unwrap();
        let p = f.ok(
            "WorkbenchAddProject",
            json!({"workspace":dir,"workspaceIdentity":format!("{}:{}",m.dev(),m.ino())}),
        );
        f.ok("WorkbenchCreateGroup",json!({"group":{"name":"Nested scope","ownerId":"writer","memberIds":[],"projectId":p["createdId"]}}))["createdId"].clone()
    };
    let nested = f.project.join("nested");
    fs::create_dir(&nested).unwrap();
    f.code(
        "GitChanges",
        json!({"groupId":bind(&nested)}),
        "NO_REPOSITORY",
    );
    let external = f.base.join("external");
    let linked = f.base.join("linked");
    git(
        &f.base,
        &[
            "init",
            "--separate-git-dir",
            external.to_str().unwrap(),
            linked.to_str().unwrap(),
        ],
        None,
    );
    f.code(
        "GitChanges",
        json!({"groupId":bind(&linked)}),
        "OUTSIDE_BINDING",
    );
}

fn scoped_key(s: &Value, group: &str) -> Value {
    let m = s["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["runId"].is_string())
        .unwrap();
    json!({"groupId":group,"turnId":m["turnId"],"runId":m["runId"]})
}

fn request(key: &Value, fields: Value) -> Value {
    let mut result = key.clone();
    result
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    result
}

fn approval(f: &Fixture, key: &Value) -> Value {
    let changes = f.ok(
        "Changes",
        json!({"groupId":key["groupId"],"turnId":key["turnId"],"runIds":[key["runId"]]}),
    );
    f.ok(
        "WorkspacePatch",
        request(
            key,
            json!({"action":"prepare","revision":changes["items"][0]["revision"]}),
        ),
    )
}

fn confirmation(key: &Value, ticket: &Value) -> Value {
    request(
        key,
        json!({"action":"confirm","patchId":ticket["patchId"],"applySeq":ticket["applySeq"],"sha256":ticket["sha256"],"reviewId":ticket["reviewId"],"confirm":true}),
    )
}

#[test]
fn api23_reject_gate_drift_and_retry_attempt_cas() {
    let f = Fixture::new();
    let (_, g) = f.project_group();
    let s = f.session(&g);
    let file = f.project.join("note.txt");
    fs::write(&file, "甲\n").unwrap();
    let key = scoped_key(&f.submit(&s, "approve once"), &g);
    let ticket = approval(&f, &key);
    fs::write(&file, "变更前像\n").unwrap();
    f.code("WorkspacePatch", confirmation(&key, &ticket), "PATCH_STALE");
    fs::write(&file, "甲\n").unwrap();
    let next = approval(&f, &key);
    assert_eq!(next["applySeq"], "2");
    assert_eq!(
        f.ok("WorkspacePatch", confirmation(&key, &next))["publication"],
        "applied"
    );
    let stale = f.call("WorkspacePatch", confirmation(&key, &ticket));
    assert_ne!(stale["ok"], true);
    let db = f.db();
    assert_eq!(
        db.query_row("SELECT apply_seq FROM swarm_patch_applies", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(db.execute("UPDATE swarm_patch_applies SET status='rejected' WHERE apply_seq=1 AND status='starting'",[]).unwrap(),0);
    fs::write(&file, "甲\n").unwrap();
    let rejected = scoped_key(&f.submit(&s, "reject whole patch"), &g);
    let r = approval(&f, &rejected);
    let discard = request(
        &rejected,
        json!({"action":"discard","patchId":r["patchId"],"rejectBatch":true}),
    );
    for _ in 0..2 {
        assert_eq!(f.ok("WorkspacePatch", discard.clone())["discarded"], true);
    }
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM swarm_audit_logs WHERE action='patch.discard' AND target_id=?1",
            [rejected["runId"].as_str().unwrap()],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM swarm_patch_applies WHERE patch_ref=?1",
            [rejected["runId"].as_str().unwrap()],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "甲\n");
    f.ok("WorkbenchSend",json!({"id":s,"text":"gate refused","workspacePaths":["note.txt"],"publishMode":"patch_only",
        "workspacePolicy":{"write_scope_globs":["note.txt"],"forbidden_patterns":[{"ContentLiteral":"乙"}],"objective_gates":[],"max_total_tokens":null}}));
    let gated = scoped_key(&f.settled(&s), &g);
    let r = f.ok(
        "Changes",
        json!({"groupId":g,"turnId":gated["turnId"],"runIds":[gated["runId"]]}),
    );
    assert_eq!(r["items"][0]["originalStatus"], "gate_failed");
    f.code(
        "WorkspacePatch",
        request(
            &gated,
            json!({"action":"prepare","revision":r["items"][0]["revision"]}),
        ),
        "PATCH_NOT_APPLICABLE",
    );
    assert_eq!(fs::read_to_string(file).unwrap(), "甲\n");
}

#[test]
fn db06_recognizes_the_matching_pending_and_published_tuple_after_restart() {
    let mut f = Fixture::new();
    let (_, g) = f.project_group();
    let s = f.session(&g);
    let file = f.project.join("note.txt");
    fs::write(&file, "甲\n").unwrap();
    let key = scoped_key(&f.submit(&s, "complete but lose acknowledgement"), &g);
    let ticket = approval(&f, &key);
    f.ok("WorkspacePatch", confirmation(&key, &ticket));
    f.close();
    let state = f.data.join(".swarmbot-workspaces");
    let run = key["runId"].as_str().unwrap();
    let artifact = state.join(run);
    let receipt: Value =
        serde_json::from_slice(&fs::read(artifact.join("published.json")).unwrap()).unwrap();
    let manifest: Value =
        serde_json::from_slice(&fs::read(artifact.join("manifest.json")).unwrap()).unwrap();
    let root = fs::metadata(&f.project).unwrap();
    let journal = state.join(format!("commit-{}:{}.pending", root.dev(), root.ino()));
    let stage = format!("stage-{}", new_uuid());
    fs::write(artifact.join(&stage), "甲\n").unwrap();
    fs::set_permissions(artifact.join(&stage), fs::Permissions::from_mode(0o600)).unwrap();
    let pending = json!({"patch_id":run,"sha256":ticket["sha256"],"applyId":receipt["applyId"],"applySeq":receipt["applySeq"],"reviewDigest":receipt["reviewDigest"],
        "moves":[{"path":"note.txt","staged_name":stage,"parent_id":manifest["entries"][0]["parent_id"],"before_sha256":sha256_hex("甲\n".as_bytes()),"after_sha256":sha256_hex("甲\n乙\n".as_bytes())}]});
    fs::write(&journal, pending.to_string()).unwrap();
    fs::set_permissions(&journal, fs::Permissions::from_mode(0o600)).unwrap();
    let db = f.db();
    db.execute(
        "UPDATE swarm_patch_applies SET status='starting' WHERE id=?1 AND publish_granted=1",
        [receipt["applyId"].as_str().unwrap()],
    )
    .unwrap();
    drop(db);
    let before = fs::metadata(&file).unwrap().ino();
    f.start();
    let status = f.ok(
        "WorkspacePatch",
        request(
            &key,
            json!({"action":"status","patchId":run,"sha256":ticket["sha256"]}),
        ),
    );
    assert_eq!(status["publication"], "applied");
    assert!(!journal.exists());
    assert_eq!(fs::metadata(&file).unwrap().ino(), before);
    assert_eq!(fs::read_to_string(file).unwrap(), "甲\n乙\n");
}

#[test]
fn db06_restart_never_replays_granted_or_ungranted_confirm() {
    let mut f = Fixture::new();
    let (_, g) = f.project_group();
    let session = f.session(&g);
    let file = f.project.join("note.txt");
    fs::write(&file, "甲\n").unwrap();
    let mut issued = vec![];
    for grant in [0, 1] {
        let k = scoped_key(&f.submit(&session, "crash boundary"), &g);
        let t = approval(&f, &k);
        issued.push((k, t, grant));
    }
    f.close();
    let db = f.db();
    let actor = format!("uid:{}", unsafe { libc::geteuid() });
    for (k, t, grant) in &issued {
        let run = k["runId"].as_str().unwrap();
        db.execute("INSERT INTO swarm_patch_applies(id,turn_id,patch_ref,actor_id,client_apply_id,expected_sha256,status,captured_epoch,updated_at_ms,apply_seq,review_digest,publish_granted)
            VALUES(?1,?2,?3,?4,?3,?5,'starting',0,1,1,?6,?7)",rusqlite::params![new_uuid(),k["turnId"].as_str(),run,actor,t["sha256"].as_str(),"d".repeat(64),grant]).unwrap();
    }
    drop(db);
    f.start();
    for (k, t, grant) in &issued {
        let status=f.ok("WorkspacePatch",request(k,json!({"action":"status","patchId":t["patchId"],"sha256":t["sha256"],"applySeq":"1"})));
        assert_eq!(
            status["publication"],
            if *grant == 0 { "rejected" } else { "unknown" }
        );
    }
    assert_eq!(fs::read_to_string(file).unwrap(), "甲\n");
}

#[test]
fn workbench_stops_only_over_control_and_nochanges_has_positive_evidence() {
    let f = Fixture::new();
    let (_, g) = f.project_group();
    let s = f.session(&g);
    fs::write(f.project.join("note.txt"), "甲\n").unwrap();
    let first = scoped_key(&f.submit(&s, "nochange"), &g);
    let r = f.ok(
        "Changes",
        json!({"groupId":g,"turnId":first["turnId"],"runIds":[first["runId"]]}),
    );
    assert_eq!(r["items"][0]["availability"], "no_changes");
    assert_eq!(f.db().query_row("SELECT count(*) FROM swarm_audit_logs WHERE action='artifact.noChanges' AND target_id=?1",[first["runId"].as_str().unwrap()],|r|r.get::<_,i64>(0)).unwrap(),1);
    let submitted = f.ok(
        "WorkbenchSend",
        json!({"id":s,"text":"wait-stop","publishMode":"patch_only","workspacePaths":["note.txt"]}),
    );
    let turn = &submitted["data"]["groups"][0]["activeTurnId"];
    assert!(turn.is_string());
    os_proc::wait_until(
        || {
            f.ok("ReadSnapshot", json!({"groupId":g,"turnId":turn}))["selectedTurn"]["runs"]
                .as_array()
                .is_some_and(|r| !r.is_empty())
        },
        Duration::from_secs(3),
        "started workbench run",
    )
    .unwrap();
    let bad = runtime::call_uds_v2_on_socket(
        &f.data,
        &SECRET,
        false,
        "StopTurn",
        json!({"groupId":g,"turnId":turn}),
        None,
    )
    .unwrap();
    assert_eq!(bad["code"], "FORBIDDEN");
    let stop = f.ok("StopTurn", json!({"groupId":g,"turnId":turn}));
    assert_eq!(stop["status"], "stopping");
    assert_eq!(f.settled(&s)["status"], "stopped");
    assert_eq!(
        f.ok("ReadSnapshot", json!({"groupId":g,"turnId":turn}))["selectedTurn"]["turn"]["status"],
        "stopped"
    );
}

#[test]
fn workbench_replaces_current_failed_slot_with_new_attempt() {
    let f = Fixture::new();
    let (_, g) = f.project_group();
    let id = f.session(&g);
    fs::write(f.project.join("note.txt"), "甲\n").unwrap();
    let s = f.submit(&id, "retry-first");
    assert_eq!(s["status"], "failed");
    let k = scoped_key(&s, &g);
    let before = f.ok("RunEvents", json!({"rootRunId":k["runId"]}));
    let reports = f.ok(
        "ReadFailureReports",
        json!({"groupId":g,"turnId":k["turnId"]}),
    );
    assert_eq!(reports["reports"][0]["runId"], k["runId"]);
    f.code(
        "ReplaceRun",
        request(&k, json!({"expectedSlotEpoch":2,"revisedTask":"重试文件"})),
        "STATE_CONFLICT",
    );
    let r = f.ok(
        "ReplaceRun",
        request(
            &k,
            json!({"expectedSlotEpoch":1,"newBotId":"writer","revisedTask":"重试文件"}),
        ),
    );
    let s = f.settled(&id);
    assert_eq!(s["status"], "done", "{s}");
    assert_eq!(r["slotEpoch"], 2);
    assert_eq!(r["slotId"], before["nodes"][0]["slotId"]);
    assert_ne!(r["runId"], k["runId"]);
    assert_eq!(r["rootRunId"], k["runId"]);
    let after = f.ok("RunEvents", json!({"rootRunId":r["rootRunId"]}));
    assert_eq!(after["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(
        fs::read_to_string(f.project.join("note.txt")).unwrap(),
        "甲\n"
    );
}

#[test]
fn status_and_ticket_discard_do_not_wait_for_confirm_publish_lock() {
    let f = Fixture::new();
    let (_, g) = f.project_group();
    let s = f.session(&g);
    fs::write(f.project.join("note.txt"), "甲\n").unwrap();
    let other = scoped_key(&f.submit(&s, "discard ticket"), &g);
    let discard = approval(&f, &other);
    let key = scoped_key(&f.submit(&s, "publish lock"), &g);
    let t = approval(&f, &key);
    let lock = f.hold_root(&f.project);
    thread::scope(|scope| {
        let confirm = scope.spawn(|| f.call("WorkspacePatch", confirmation(&key, &t)));
        let db = f.db();
        let reached = os_proc::wait_until(
            || {
                db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM swarm_patch_applies WHERE status='starting')",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap()
            },
            Duration::from_secs(1),
            "confirmation CAS",
        );
        let status = f.call(
            "WorkspacePatch",
            request(
                &key,
                json!({"action":"status","patchId":t["patchId"],"sha256":t["sha256"]}),
            ),
        );
        let revocation = f.call(
            "WorkspacePatch",
            request(
                &other,
                json!({"action":"discard","reviewId":discard["reviewId"]}),
            ),
        );
        let still_waiting = !confirm.is_finished();
        drop(lock);
        let _ = confirm.join().unwrap();
        reached.unwrap();
        assert_eq!(status["publication"], "starting", "{status}");
        assert_eq!(revocation["discarded"], true);
        assert!(
            still_waiting,
            "status/discard were serialized behind confirmation"
        );
    });
}

#[test]
fn api23_confirm_and_batch_discard_ignore_another_root_flock() {
    let f = Fixture::new();
    let (_, a) = f.project_group();
    fs::write(f.project.join("note.txt"), "甲\n").unwrap();
    let key_a = scoped_key(&f.submit(&f.session(&a), "seed work in A"), &a);
    let confirm_a = confirmation(&key_a, &approval(&f, &key_a));
    let b = f.base.join("second");
    fs::create_dir(&b).unwrap();
    let (_, group) = f.project_group_at(&b);
    let session = f.session(&group);
    let file = b.join("note.txt");
    fs::write(&file, "甲\n").unwrap();
    let old = scoped_key(&f.submit(&session, "apply once"), &group);
    let first = confirmation(&old, &approval(&f, &old));
    assert_eq!(
        f.ok("WorkspacePatch", first.clone())["publication"],
        "applied"
    );
    fs::write(&file, "甲\n").unwrap();
    let rejected = scoped_key(&f.submit(&session, "reject whole batch"), &group);
    let discard = approval(&f, &rejected);
    let fresh = scoped_key(&f.submit(&session, "confirm new batch"), &group);
    let confirm = confirmation(&fresh, &approval(&f, &fresh));

    let held_a = f.hold_root(&f.project);
    thread::scope(|scope| {
        let pending_a = scope.spawn(|| f.ok("WorkspacePatch", confirm_a));
        let db = f.db();
        os_proc::wait_until(
            || db.query_row(
                "SELECT EXISTS(SELECT 1 FROM swarm_patch_applies WHERE patch_ref=?1 AND status='starting')",
                [key_a["runId"].as_str().unwrap()], |r| r.get(0),
            ).unwrap(),
            Duration::from_secs(1),
            "A has claimed confirmation while its flock is held",
        ).unwrap();
        assert_eq!(f.ok("WorkspacePatch", first)["deduplicated"], true);
        let discarded = f.ok("WorkspacePatch", request(&rejected, json!({"action":"discard","patchId":discard["patchId"],"reviewId":discard["reviewId"],"rejectBatch":true})));
        assert_eq!(discarded["discarded"], true);
        let applied = f.ok("WorkspacePatch", confirm);
        assert_eq!(applied["publication"], "applied");
        assert_eq!(applied["deduplicated"], false);
        assert!(
            !pending_a.is_finished(),
            "B waited for A to leave its publication path"
        );
        drop(held_a);
        assert_eq!(pending_a.join().unwrap()["publication"], "applied");
    });
    assert_eq!(fs::read_to_string(&file).unwrap(), "甲\n乙\n");
}

#[test]
fn api23_auto_rechecks_same_root_review_occupation_at_publication() {
    let f = Fixture::new();
    let (project, group) = f.project_group();
    let file = f.project.join("note.txt");
    fs::write(&file, "甲\n").unwrap();
    let review = scoped_key(&f.submit(&f.session(&group), "manual apply"), &group);
    let ticket = approval(&f, &review);
    f.ok("WorkspacePatch", confirmation(&review, &ticket));
    fs::write(&file, "甲\n").unwrap();

    let auto = f.session(&group);
    f.ok("WorkbenchSend", json!({"id":auto,"text":"hold-auto","publishMode":"auto","workspacePaths":["note.txt"]}));
    let mut sandbox = None;
    os_proc::wait_until(
        || {
            sandbox = fs::read_dir(f.data.join("sandboxes"))
                .unwrap()
                .find_map(|entry| {
                    let entry = entry.unwrap();
                    entry.path().join("work/.auto-ready").exists().then_some(entry)
                });
            sandbox.is_some()
        },
        Duration::from_secs(3),
        "Auto worker ready before staging",
    )
    .unwrap();
    let sandbox = sandbox.unwrap();
    let artifact = f.data.join(".swarmbot-workspaces").join(sandbox.file_name());
    let mut db = f.db();
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    // Simulate a durable publication awaiting reconciliation, but commit only after Auto has its plan.
    assert_eq!(tx.execute("UPDATE swarm_patch_applies SET status='unknown' WHERE patch_ref=?1 AND status='applied'",
        [review["runId"].as_str().unwrap()]).unwrap(), 1);
    fs::write(sandbox.path().join("work/.auto-resume"), "").unwrap();
    os_proc::wait_until(
        || artifact.join("manifest.json").exists(),
        Duration::from_secs(3),
        "Auto staged a manifest under the root flock",
    )
    .unwrap();
    tx.commit().unwrap();

    let result = f.settled(&auto);
    assert_eq!(result["status"], "failed", "{result}");
    assert!(result["messages"].to_string().contains("WORKSPACE_UNKNOWN"), "{result}");
    assert!(!artifact.join("published.json").exists());
    assert_eq!(
        f.ok("WorkspacePatch", request(&review, json!({"action":"status","patchId":ticket["patchId"],"sha256":ticket["sha256"]})))["publication"],
        "unknown"
    );

    // A bound bot session without a group attempt must go through the same permit.
    let bot = f.ok("WorkbenchCreateSession", json!({"kind":"bot","targetId":"writer","projectId":project}));
    let id = bot["createdId"].as_str().unwrap();
    f.ok("WorkbenchSend", json!({"id":id,"text":"blocked standalone auto","publishMode":"auto"}));
    let result = f.settled(id);
    assert_eq!(result["status"], "failed", "{result}");
    assert!(result["messages"].to_string().contains("WORKSPACE_UNKNOWN"), "{result}");
    assert_eq!(fs::read_to_string(file).unwrap(), "甲\n");
}

#[test]
fn direct_turn_scope_reads_and_confirms_without_group_anchor() {
    use swarmbot::workspace::{FileEdit, PublishMode, RootFence, Workspace, WorkspacePolicy};
    let f = Fixture::new();
    f.ok("Admin",json!({"action":"save_bot","create":true,"bot":{"id":"writer","name":"Writer","agent":"codex","enabled":true}}));
    f.ok("Admin",json!({"action":"save_details","id":"writer","details":{"permissionMode":"agent","seatbeltProfile":"workspace_write"}}));
    let file = f.project.join("note.txt");
    fs::write(&file, "before\n").unwrap();
    let fence = RootFence::default();
    let policy = WorkspacePolicy {
        write_scope_globs: vec!["note.txt".into()],
        ..Default::default()
    };
    let ws = Workspace::open(&f.project, &f.data).unwrap();
    let mut run = ws
        .begin(
            &fence,
            policy.clone(),
            PublishMode::PatchOnly,
            &["note.txt".into()],
        )
        .unwrap();
    run.edit(FileEdit::Write {
        path: "note.txt".into(),
        bytes: b"before\nafter\n".to_vec(),
    })
    .unwrap();
    let report = run.finish().unwrap();
    let id = report.patch_id.unwrap();
    let sha = report.sha256.unwrap();
    let relative = format!(".swarmbot-workspaces/{id}");
    let seal = sha256_hex(&fs::read(f.data.join(&relative).join("manifest.json")).unwrap());
    let turn = new_uuid();
    let grant = new_uuid();
    let slot = new_uuid();
    let dispatch = new_uuid();
    let actor = format!("uid:{}", unsafe { libc::geteuid() });
    let identity = ws.directory_identity();
    let scope = json!({"paths":["note.txt"],"policy":policy});
    // Match the versioned proof produced by the direct-turn writer, not the raw patch hash.
    let material: Vec<_> = ["swarmbot/artifact/v1", "1", seal.as_str(), sha.as_str()]
        .into_iter()
        .flat_map(|part| {
            (part.len() as u64)
                .to_be_bytes()
                .into_iter()
                .chain(part.bytes())
        })
        .collect();
    let revision = sha256_hex(&material);
    let proof = json!({"actor":actor,"directTurnId":turn,"runId":id,"slotEpoch":1,"grantOpId":grant,"grantEpoch":"1",
        "root":f.project,"directoryIdentity":identity,"sha256":sha,"manifestSha256":seal,"revision":revision,"changedPaths":["note.txt"],"scope":scope});
    let db = f.db();
    db.execute("INSERT INTO swarm_direct_turns(id,actor_id,operation_id,kind,project_id,input_json,config_json,status,revision,started_ms,updated_ms,finished_ms)
        VALUES(?1,?2,'direct-fixture','direct','direct-project','{}',?3,'completed',1,1,1,1)",rusqlite::params![turn,actor,json!({"grantOpId":grant,"grantEpoch":"1","workspaceScope":scope}).to_string()]).unwrap();
    db.execute("INSERT INTO swarm_ops(id,actor,scope,op,intent,digest,state,result_json,updated_ms) VALUES(?1,?2,'direct','rootGrant','direct-grant',?3,'done',?4,1)",
        rusqlite::params![grant,actor,"a".repeat(64),json!({"actor":actor,"active":true,"grantEpoch":"1","directoryIdentity":identity,"root":f.project,"workspaceScope":scope}).to_string()]).unwrap();
    db.execute("INSERT INTO swarm_trees(root_run_id,turn_id,project_id,started_ms,finished_ms,run_count,gc_state) VALUES(?1,?2,'direct-project',1,1,1,'live')",rusqlite::params![id,turn]).unwrap();
    db.execute("INSERT INTO swarm_turn_dispatches(id,turn_id,plan_order,root_bot_id,dispatch_state,observed_epoch,receipt_id,updated_at_ms) VALUES(?1,?2,0,'writer','settled',0,?3,1)",rusqlite::params![dispatch,turn,id]).unwrap();
    db.execute("INSERT INTO swarm_slots(id,turn_id,dispatch_id,branch_key,root_run_id,epoch,current_run_id,phase,policy_json,recovery_json,updated_ms) VALUES(?1,?2,?3,'root',?4,1,?4,'closed','{}','{}',1)",rusqlite::params![slot,turn,dispatch,id]).unwrap();
    db.execute("INSERT INTO swarm_turn_runs(run_id,turn_id,dispatch_id,root_run_id,slot_id,slot_epoch,bot_id,created_at_ms,fusion_v5,terminal_receipt_json,drain_receipt_json)
        VALUES(?1,?2,?3,?1,?4,1,'writer',1,1,?5,'{\"verdict\":\"tree_exited\"}')",rusqlite::params![id,turn,dispatch,slot,json!({"status":"completed","outputRef":id}).to_string()]).unwrap();
    db.execute("INSERT INTO swarm_assets(id,run_id,turn_id,kind,relative_key,seal_sha,state,proof_json,updated_ms) VALUES(?1,?1,?2,'direct_patch',?3,?4,'sealed',?5,1)",rusqlite::params![id,turn,relative,seal,proof.to_string()]).unwrap();
    let key = json!({"directTurnId":turn,"runId":id});
    let r = f.ok("Changes", json!({"directTurnId":turn,"runIds":[id]}));
    assert_eq!(r["items"][0]["runKey"], key);
    assert_eq!(r["items"][0]["availability"], "available");
    let revision = &r["items"][0]["revision"];
    assert!(f.ok(
        "ReadChange",
        json!({"runKey":key,"revision":revision,"mode":"raw"})
    )["text"]
        .as_str()
        .unwrap()
        .contains("+after"));
    f.code(
        "WorkspacePatch",
        request(
            &key,
            json!({"action":"prepare","groupId":"other","revision":revision}),
        ),
        "INVALID_REQUEST",
    );
    let t = f.ok(
        "WorkspacePatch",
        request(&key, json!({"action":"prepare","revision":revision})),
    );
    assert_eq!(
        f.ok("WorkspacePatch", confirmation(&key, &t))["publication"],
        "applied"
    );
    assert_eq!(fs::read_to_string(file).unwrap(), "before\nafter\n");
    assert_eq!(
        db.query_row("SELECT count(*) FROM swarm_export_previews", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}
