use super::*;

struct Target {
    path: String,
    location: Location,
    current: Option<Snapshot>,
    result: Option<Vec<u8>>,
    touched: bool,
}

pub(super) struct Plan {
    targets: Vec<Target>,
    pub(super) conflicts: Vec<String>,
}

impl Plan {
    pub(super) fn build(
        workspace: &Workspace,
        dir: &File,
        manifest: &Manifest,
        exact: bool,
    ) -> Result<Self> {
        let mut plan = Self {
            targets: Vec::new(),
            conflicts: Vec::new(),
        };
        let mut ids = Vec::new();
        for (i, entry) in manifest.entries.iter().enumerate() {
            let base = read_version(dir, "base", i, &entry.base_sha256)?;
            let work = read_version(dir, "work", i, &entry.work_sha256)?;
            let touched = base != work;
            let inspected: Result<_> = (|| {
                let location = workspace.locate(&entry.path)?;
                let current = fs::read(&location.parent, &location.name, MAX_FILE_BYTES)?;
                Ok((location, current))
            })();
            let (location, current) = match inspected {
                Ok(pair) => pair,
                Err(e) if matches!(e.code, "UNSAFE_PATH" | "WORKSPACE_CHANGED" | "FILE_LIMIT") => {
                    plan.conflicts.push(entry.path.clone());
                    continue;
                }
                Err(e) => return Err(e),
            };
            if location.parent_id != entry.parent_id
                || current.as_ref().is_some_and(|c| ids.contains(&c.id))
            {
                plan.conflicts.push(entry.path.clone());
                continue;
            }
            if let Some(current) = &current {
                ids.push(current.id);
            }
            let live = contents(&current);
            let next = if exact && touched {
                if base.as_deref() != live || entry.base_id != current.as_ref().map(|s| s.id) {
                    plan.conflicts.push(entry.path.clone());
                    continue;
                }
                Some(work)
            } else {
                three_way(base.as_deref(), work.as_deref(), live)
            };
            if let Some(result) =
                next.filter(|r| r.as_deref().is_none_or(|bytes| text(bytes).is_ok()))
            {
                plan.targets.push(Target {
                    path: entry.path.clone(),
                    location,
                    current,
                    result,
                    touched,
                });
            } else {
                plan.conflicts.push(entry.path.clone());
            }
        }
        Ok(plan)
    }

    pub(super) fn review_digest(
        &self,
        revision: &str,
        context: &[u8],
        policy: &WorkspacePolicy,
    ) -> Result<String> {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        super::review::hash_parts(
            &mut hash,
            &[
                b"swarmbot/review/v1",
                revision.as_bytes(),
                context,
                &serde_json::to_vec(policy)?,
            ],
        );
        for t in &self.targets {
            let stamp = t.current.as_ref().map(|s| s.stamp);
            let stamp: Vec<u8> = stamp
                .into_iter()
                .flatten()
                .flat_map(u64::to_be_bytes)
                .collect();
            super::review::hash_parts(
                &mut hash,
                &[
                    t.path.as_bytes(),
                    t.location.parent_id.tag().as_bytes(),
                    &stamp,
                    digest(contents(&t.current))
                        .as_deref()
                        .unwrap_or_default()
                        .as_bytes(),
                    digest(t.result.as_deref())
                        .as_deref()
                        .unwrap_or_default()
                        .as_bytes(),
                ],
            );
        }
        Ok(format!("{:x}", hash.finalize()))
    }

    pub(super) fn check(&self, policy: &WorkspacePolicy) -> Result<()> {
        for target in self.targets.iter().filter(|t| t.touched) {
            policy.write_allowed(&target.path, target.result.as_deref())?;
        }
        policy.check_objectives(|path| {
            self.targets
                .iter()
                .find(|t| t.path == path)
                .and_then(|t| t.result.as_deref())
        })
    }
}

// shortcut: one contiguous edit span per side; consider full diff3 when shared-file conflict frequency warrants it.
pub(super) fn three_way(
    base: Option<&[u8]>,
    work: Option<&[u8]>,
    live: Option<&[u8]>,
) -> Option<Option<Vec<u8>>> {
    if base == live || work == live {
        return Some(work.map(Vec::from));
    }
    if base == work {
        return Some(live.map(Vec::from));
    }
    let (base, work, live) = (text(base?).ok()?, text(work?).ok()?, text(live?).ok()?);
    let lines = |s: &str| s.split_inclusive('\n').count();
    if [lines(base), lines(work), lines(live)]
        .into_iter()
        .any(|n| n > 16_384)
    {
        return None;
    }
    let base: Vec<_> = base.split_inclusive('\n').collect();
    let work: Vec<_> = work.split_inclusive('\n').collect();
    let live: Vec<_> = live.split_inclusive('\n').collect();
    let span = |new: &[&str]| {
        let start = base.iter().zip(new).take_while(|(a, b)| a == b).count();
        let tail = base[start..]
            .iter()
            .rev()
            .zip(new[start..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        (start, base.len() - tail, new.len() - tail)
    };
    let (a, b, w_end) = span(&work);
    let (c, d, l_end) = span(&live);
    if a == c || (b > c && d > a) {
        return None;
    }
    let mut merged = Vec::new();
    for segment in if b <= c {
        [
            &base[..a],
            &work[a..w_end],
            &base[b..c],
            &live[c..l_end],
            &base[d..],
        ]
    } else {
        [
            &base[..c],
            &live[c..l_end],
            &base[d..a],
            &work[a..w_end],
            &base[b..],
        ]
    } {
        for line in segment {
            merged.extend_from_slice(line.as_bytes());
        }
    }
    Some(Some(merged))
}

pub(super) fn append_patch(
    out: &mut String,
    path: &str,
    base: Option<&[u8]>,
    work: Option<&[u8]>,
) -> Result<()> {
    use std::fmt::Write as _;
    let label = |prefix: &str| {
        let file = format!("{prefix}/{path}");
        if file.contains([' ', '"']) {
            format!("\"{}\"", file.replace('"', "\\\""))
        } else {
            file
        }
    };
    let (a, b) = (label("a"), label("b"));
    let orig = if base.is_some() {
        a.as_str()
    } else {
        "/dev/null"
    };
    let next = if work.is_some() {
        b.as_str()
    } else {
        "/dev/null"
    };
    let old = text(base.unwrap_or_default())?;
    let new = text(work.unwrap_or_default())?;
    let left = old.split_inclusive('\n').count();
    let right = new.split_inclusive('\n').count();
    writeln!(out, "diff --git {a} {b}").expect("String writes are infallible");
    if base.is_none() {
        out.push_str("new file mode 100644\n");
    }
    if work.is_none() {
        out.push_str("deleted file mode 100644\n");
    }
    if left == 0 && right == 0 {
        return check_patch_size(out);
    }
    let left_start = usize::from(left != 0);
    let right_start = usize::from(right != 0);
    writeln!(
        out,
        "--- {orig}\n+++ {next}\n@@ -{left_start},{left} +{right_start},{right} @@"
    )
    .expect("String writes are infallible");
    for (sign, body) in [('-', old), ('+', new)] {
        for line in body.split_inclusive('\n') {
            out.push(sign);
            out.push_str(line);
            if !line.ends_with('\n') {
                out.push_str("\n\\ No newline at end of file\n");
            }
        }
    }
    check_patch_size(out)
}

fn check_patch_size(out: &str) -> Result<()> {
    if out.len() > MAX_PATCH_BYTES {
        return Err(error("PATCH_LIMIT", "补丁超过 4 MiB 上限"));
    }
    Ok(())
}

struct Staged {
    index: usize,
    name: CString,
    new: Option<Snapshot>,
}

fn verify_target(
    workspace: &Workspace,
    target: &Target,
    expected: Option<&Snapshot>,
) -> Result<()> {
    let here = workspace.locate(&target.path)?;
    if here.parent_id != target.location.parent_id
        || !fs::same(
            fs::read(&here.parent, &here.name, MAX_FILE_BYTES)?.as_ref(),
            expected,
        )
    {
        return Err(error(
            "WORKSPACE_CHANGED",
            format!("写回准备期间文件或父目录变化：{}", target.path),
        ));
    }
    Ok(())
}

fn undo(workspace: &Workspace, dir: &File, staged: &Staged, target: &Target) -> Result<()> {
    use fs::Rename::{Exchange, Exclusive};
    let Location { parent, name, .. } = &target.location;
    if workspace.locate(&target.path)?.parent_id != target.location.parent_id
        || !fs::same(
            fs::read(dir, &staged.name, MAX_FILE_BYTES)?.as_ref(),
            target.current.as_ref(),
        )
        || !fs::same(
            fs::read(parent, name, MAX_FILE_BYTES)?.as_ref(),
            staged.new.as_ref(),
        )
    {
        return Err(error(
            "WORKSPACE_UNKNOWN",
            format!("目标已被外部进程变更，不能安全回滚：{}", target.path),
        ));
    }
    match (&target.current, &staged.new) {
        (Some(_), Some(_)) => fs::rename(dir, &staged.name, parent, name, Exchange),
        (Some(_), None) => fs::rename(dir, &staged.name, parent, name, Exclusive),
        (None, Some(_)) => fs::rename(parent, name, dir, &staged.name, Exclusive),
        (None, None) => unreachable!(),
    }?;
    parent.sync_all()?;
    dir.sync_all()?;
    Ok(())
}

pub(super) fn publish(
    workspace: &Workspace,
    state: &File,
    dir: &File,
    fence: &RootFence,
    report: &WorkspaceReport,
    plan: Plan,
) -> Result<WorkspaceReport> {
    publish_with_permit(workspace, (state, dir), fence, report, plan, None, || Ok(()))
}

pub(super) fn publish_with_permit(
    workspace: &Workspace,
    dirs: (&File, &File),
    fence: &RootFence,
    report: &WorkspaceReport,
    plan: Plan,
    approval: Option<&ApplyAttempt>,
    permit: impl FnOnce() -> Result<()>,
) -> Result<WorkspaceReport> {
    let (state, dir) = dirs;
    use fs::Rename::{Exchange, Exclusive};
    let mut staged = Vec::new();
    for (index, target) in plan.targets.iter().enumerate() {
        if contents(&target.current) == target.result.as_deref() {
            continue;
        }
        fence.check()?;
        let name = name(&format!("stage-{}", new_uuid()));
        if let Some(bytes) = &target.result {
            if let Some(current) = &target.current {
                fs::clone_file(&current.file, dir, &name)?;
                fs::overwrite_clone(dir, &name, bytes)?;
            } else {
                fs::create(dir, &name, bytes)?;
            }
        }
        let new = fs::read(dir, &name, MAX_FILE_BYTES)?;
        if contents(&new) != target.result.as_deref() {
            return Err(error("WORKSPACE_CHANGED", "准备写回的内容已变化"));
        }
        staged.push(Staged { index, name, new });
    }
    let mut result = report.clone();
    result.status = WorkspaceStatus::Merged;
    result.conflicting_paths.clear();
    result.reason = None;
    let bytes = serde_json::to_vec(&StoredReceipt {
        report: result.clone(),
        attempt: ApplyFields::from_attempt(approval),
    })?;
    dir.sync_all()?;
    for target in &plan.targets {
        verify_target(workspace, target, target.current.as_ref())?;
        if approval.is_some()
            && target
                .current
                .as_ref()
                .is_some_and(|s| s.file.metadata().map_or(true, |m| fs::stamp(&m) != s.stamp))
        {
            return Err(error("WORKSPACE_CHANGED", "申请时的前像版本已变化"));
        }
    }
    if approval.is_some() {
        for item in &staged {
            if !fs::same(
                fs::read(dir, &item.name, MAX_FILE_BYTES)?.as_ref(),
                item.new.as_ref(),
            ) {
                return Err(error("WORKSPACE_CHANGED", "已暂存的文件发生变化"));
            }
        }
    }
    let _permit = fence.enter()?;
    permit()?;
    if staged.is_empty() {
        fs::atomic_file(dir, RECEIPT, &bytes).map_err(|e| {
            fence.unconfirmed();
            error("WORKSPACE_UNKNOWN", e.to_string())
        })?;
        return Ok(result);
    }
    let id = report
        .patch_id
        .as_deref()
        .expect("only a persisted patch can be published");
    let journal = PendingCommit {
        patch_id: id.to_owned(),
        sha256: result
            .sha256
            .clone()
            .expect("only a persisted patch can be published"),
        attempt: ApplyFields::from_attempt(approval),
        moves: staged
            .iter()
            .map(|item| {
                let target = &plan.targets[item.index];
                PendingMove {
                    path: target.path.clone(),
                    staged_name: item.name.to_string_lossy().into_owned(),
                    before_sha256: digest(contents(&target.current)),
                    after_sha256: digest(contents(&item.new)),
                    parent_id: approval.map(|_| target.location.parent_id),
                }
            })
            .collect(),
    };
    // Stages are on the same APFS volume, but never in the authorized root before commit.
    let pending = workspace.pending_name();
    fs::atomic_file(state, &pending, &serde_json::to_vec(&journal)?).map_err(|e| {
        fence.unconfirmed();
        error("WORKSPACE_UNKNOWN", e.to_string())
    })?;
    let mut applied = Vec::new();
    let attempt = (|| -> Result<()> {
        for item in &staged {
            let target = &plan.targets[item.index];
            verify_target(workspace, target, target.current.as_ref())?;
            if approval.is_some()
                && !fs::same(
                    fs::read(dir, &item.name, MAX_FILE_BYTES)?.as_ref(),
                    item.new.as_ref(),
                )
            {
                return Err(error("WORKSPACE_CHANGED", "暂存文件在许可后变化"));
            }
            let Location { parent, name, .. } = &target.location;
            match (&target.current, &item.new) {
                (Some(_), Some(_)) => fs::rename(dir, &item.name, parent, name, Exchange),
                (Some(_), None) => fs::rename(parent, name, dir, &item.name, Exclusive),
                (None, Some(_)) => fs::rename(dir, &item.name, parent, name, Exclusive),
                (None, None) => unreachable!(),
            }?;
            applied.push(item);
            if !fs::same(
                fs::read(dir, &item.name, MAX_FILE_BYTES)?.as_ref(),
                target.current.as_ref(),
            ) {
                return Err(error(
                    "WORKSPACE_CHANGED",
                    format!("发布时前像已发生并发变化：{}", target.path),
                ));
            }
            parent.sync_all()?;
        }
        for (index, target) in plan.targets.iter().enumerate() {
            let expected = staged
                .iter()
                .find(|item| item.index == index)
                .map_or(target.current.as_ref(), |item| item.new.as_ref());
            verify_target(workspace, target, expected)?;
        }
        dir.sync_all()?;
        Ok(())
    })();
    if let Err(e) = attempt {
        let mut rollback_failed = false;
        for item in applied.into_iter().rev() {
            if undo(workspace, dir, item, &plan.targets[item.index]).is_err() {
                rollback_failed = true;
            }
        }
        if rollback_failed {
            fence.unconfirmed();
            return Err(error(
                "WORKSPACE_UNKNOWN",
                format!("写回未确认，保留日志和工件 {id}：{e}"),
            ));
        }
        if let Err(cleanup) = fs::unlink(state, &pending).and_then(|_| state.sync_all()) {
            fence.unconfirmed();
            return Err(error(
                "WORKSPACE_UNKNOWN",
                format!("回滚日志未确认：{cleanup}"),
            ));
        }
        return Err(e);
    }
    fs::atomic_file(dir, RECEIPT, &bytes).map_err(|e| {
        fence.unconfirmed();
        error(
            "WORKSPACE_UNKNOWN",
            format!("文件落地但回执未确认，保留日志和工件 {id}：{e}"),
        )
    })?;
    // A missing cleanup acknowledgement must not turn a durable published receipt into another write.
    if let Err(e) = fs::unlink(state, &pending).and_then(|_| state.sync_all()) {
        result.reason = Some(format!("已写回；私有日志清理待回执对账：{e}"));
    }
    Ok(result)
}
