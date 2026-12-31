use super::*;
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt};
use std::path::PathBuf;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let dir = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("swarm-personal-{}", new_uuid()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn request(&self, request: Request) -> ApiResult<Snapshot> {
        let response = handle(&self.0, serde_json::to_value(request).unwrap())?;
        assert_eq!(response["ok"], true);
        Ok(serde_json::from_value(response["snapshot"].clone()).unwrap())
    }

    fn get(&self, lane: Lane) -> Snapshot {
        self.request(Request::Read {
            lane,
            session: None,
            before: None,
        })
        .unwrap()
    }

    fn create(&self, lane: Lane, title: &str) -> String {
        self.request(Request::CreateSession {
            lane,
            title: title.into(),
        })
        .unwrap()
        .conversation
        .unwrap()
        .session
        .id
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("remove isolated personal fixture");
    }
}

#[test]
fn separate_sessions_retry_activity_and_history() {
    let root = Fixture::new();
    let a = root.create(Lane::Personal, "个人记录");
    let t = root.create(Lane::Team, "会议记录");
    let t2 = root.create(Lane::Team, "采购记录");
    let client_turn = new_uuid();
    let send = |lane| Request::Send {
        lane,
        session: t.clone(),
        client_turn: client_turn.clone(),
        input: "准备方案\n组织评审".into(),
        operation: Operation::Checklist,
    };
    assert_eq!(
        root.request(send(Lane::Personal)).unwrap_err().code,
        "NOT_FOUND"
    );
    assert_eq!(
        root.request(send(Lane::Team))
            .unwrap()
            .conversation
            .unwrap()
            .turns[0]
            .output,
        "☐ 准备方案\n☐ 组织评审"
    );
    assert_eq!(
        root.request(send(Lane::Team))
            .unwrap()
            .conversation
            .unwrap()
            .turns
            .len(),
        1
    );
    for _ in 0..10 {
        root.request(Request::Send {
            lane: Lane::Team,
            session: t.clone(),
            client_turn: new_uuid(),
            input: "队内记录".into(),
            operation: Operation::Count,
        })
        .unwrap();
    }
    let current = root
        .request(Request::Read {
            lane: Lane::Team,
            session: Some(t.clone()),
            before: None,
        })
        .unwrap();
    assert_eq!(current.activity.len(), 11);
    let before = current.conversation.unwrap().before;
    let older = root
        .request(Request::Read {
            lane: Lane::Team,
            session: Some(t),
            before,
        })
        .unwrap();
    assert_eq!(older.conversation.unwrap().turns[0].id, client_turn);
    let solo = root.get(Lane::Personal).conversation.unwrap();
    assert_eq!(solo.session.id, a);
    assert!(solo.turns.is_empty());
    let other = root.get(Lane::Team).conversation.unwrap();
    assert_eq!(other.session.id, t2);
    assert!(other.turns.is_empty());
}

#[test]
fn schedule_ticks_offline_once_and_stays_stopped() {
    let root = Fixture::new();
    tick(&root.0).unwrap();
    assert!(!root.0.join("personal").exists());
    let snapshot = root
        .request(Request::CreateSchedule {
            title: "会议要点".into(),
            interval_minutes: 1,
            input: "准备方案。组织评审。".into(),
            operation: Operation::Outline,
        })
        .unwrap();
    let initial = &snapshot.schedules[0];
    assert!(initial.next_due_ms.is_none());
    let id = initial.id.clone();
    let enable = |enabled| {
        root.request(Request::SetScheduleEnabled {
            id: id.clone(),
            enabled,
        })
        .unwrap()
    };
    let due = enable(true).schedules[0].next_due_ms.unwrap();
    assert_eq!(enable(true).schedules[0].next_due_ms, Some(due));
    tick_at(&root.0, due - 1).unwrap();
    assert_eq!(root.get(Lane::Personal).schedules[0].run_count, 0);
    let late = due + 7 * MINUTE_MS;
    tick_at(&root.0, late).unwrap();
    tick_at(&root.0, late).unwrap();
    let readback = root.get(Lane::Personal);
    let schedule = &readback.schedules[0];
    assert_eq!(schedule.run_count, 1);
    assert_eq!(
        schedule.last_run.as_ref().unwrap().output,
        "• 准备方案\n• 组织评审"
    );
    assert_eq!(schedule.next_due_ms, Some(late + MINUTE_MS));
    assert!(readback.sessions.is_empty());
    assert!(readback.activity.is_empty());
    enable(false);
    tick_at(&root.0, late + 10 * MINUTE_MS).unwrap();
    assert_eq!(root.get(Lane::Personal).schedules[0].run_count, 1);
    let dir = root.0.join("personal");
    assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
    assert_eq!(
        fs::metadata(dir.join("schedules.json")).unwrap().mode() & 0o777,
        0o600
    );
}

#[test]
fn note_revision_and_path_boundary() {
    let root = Fixture::new();
    assert_eq!(
        root.request(Request::SaveNote {
            revision: 0,
            text: "初稿".into()
        })
        .unwrap()
        .note
        .revision,
        1
    );
    assert_eq!(
        root.request(Request::SaveNote {
            revision: 0,
            text: "旧稿".into()
        })
        .unwrap_err()
        .code,
        "CONFLICT"
    );
    assert_eq!(root.get(Lane::Personal).note.text, "初稿");
    let bad = handle(
        &root.0,
        json!({"action":"save_note","revision":1,"text":"x", "path":"/tmp/x"}),
    );
    assert_eq!(bad.unwrap_err().code, "INVALID_REQUEST");
    let unrelated = root.0.join("other.txt");
    fs::write(&unrelated, "unchanged").unwrap();
    let workbench = root.0.join("personal/workbench.json");
    fs::remove_file(&workbench).unwrap();
    symlink(&unrelated, &workbench).unwrap();
    assert!(root
        .request(Request::SaveNote {
            revision: 0,
            text: "不允许".into()
        })
        .is_err());
    assert_eq!(fs::read_to_string(&unrelated).unwrap(), "unchanged");
    let another = Fixture::new();
    symlink(&root.0, another.0.join("personal")).unwrap();
    assert!(root.get_dir_layout_isolated());
    assert!(tick(&another.0).is_err());
}

impl Fixture {
    fn get_dir_layout_isolated(&self) -> bool {
        fs::symlink_metadata(self.0.join("personal"))
            .unwrap()
            .is_dir()
    }
}

#[test]
fn reads_ooxml_and_exports_without_overwriting_or_following_links() {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    let root = Fixture::new();
    let data = &root.0.join("app");
    fs::create_dir(data).unwrap();
    let doc = root.0.join("会议.docx");
    let xlsx = root.0.join("统计.xlsx");
    let pptx = root.0.join("概要.pptx");
    for (path, entries) in [
        (&doc, vec![("word/document.xml", "<w:document><w:p><w:r><w:t>甲 &amp; 乙</w:t></w:r></w:p></w:document>")]),
        (&xlsx, vec![("xl/sharedStrings.xml", "<sst><si><t>标题</t></si></sst>"), ("xl/worksheets/sheet1.xml", "<worksheet><row><c r='A1' t='s'><v>0</v></c><c r='B1'><f>1+1</f><v>2</v></c></row></worksheet>")]),
        (&pptx, vec![("ppt/slides/slide1.xml", "<p:sld><a:p><a:r><a:t>概要</a:t></a:r></a:p></p:sld>")]),
    ] {
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, content) in entries {
            zip.start_file(name, SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    let before = fs::read(&doc).unwrap();
    assert_eq!(files::preview(data, &doc).unwrap().text, "甲 & 乙");
    let sheet = files::preview(data, &xlsx).unwrap().text;
    assert!(sheet.contains("A1: 标题"));
    assert!(sheet.contains("B1: 2"));
    assert!(!sheet.contains("1+1"));
    assert!(files::preview(data, &pptx)
        .unwrap()
        .text
        .contains("幻灯片 1\n概要"));
    assert_eq!(fs::read(&doc).unwrap(), before);
    let exported = root.0.join("笔记.md");
    files::export_note(data, &exported, "# 会议记录\n").unwrap();
    assert_eq!(fs::metadata(&exported).unwrap().mode() & 0o777, 0o600);
    assert!(files::export_note(data, &exported, "覆盖").is_err());
    assert_eq!(
        files::preview(data, &exported).unwrap().text,
        "# 会议记录\n"
    );
    let alias = root.0.join("链接");
    symlink(&root.0, &alias).unwrap();
    assert!(files::preview(data, &alias.join("会议.docx")).is_err());
    assert!(files::export_note(data, &alias.join("拒绝.md"), "文字").is_err());
    assert!(!root.0.join("拒绝.md").exists());
    assert!(files::export_note(data, &data.join("拒绝.md"), "文字").is_err());
}
