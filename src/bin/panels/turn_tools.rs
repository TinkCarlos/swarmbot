use super::*;
use iced::widget::column;
use serde_json::{json, Value};

#[derive(Default)]
pub(super) struct Tools {
    pending: bool,
    data: Option<Value>,
    confirm: Option<Action>,
}
#[derive(Clone, Debug)]
pub(super) enum Action {
    Preview(Option<String>),
    Workspace(String),
    Reports,
    Apply,
    Replace(String, String),
    Confirm,
    Dismiss,
    Finished(u64, ApiResult<Value>),
}
impl App {
    pub(super) fn turn_action(&mut self, event: Action) -> Task<Message> {
        let Some(turn) = self.state.selected_turn_summary() else {
            return Task::none();
        };
        let tools = &mut self.tools;
        if let Action::Finished(epoch, res) = event {
            if epoch != self.state.view_epoch {
                return Task::none();
            }
            tools.pending = false;
            match res {
                Err(e) => {
                    self.state.status_banner = Some(e.message);
                    tools.data = None
                }
                Ok(body)
                    if body.get("dispatchId").is_some()
                        || body.get("patch").is_none() && body.get("path").is_some() =>
                {
                    tools.data = None;
                    self.state.status_banner = Some(if let Some(file) = body["path"].as_str() {
                        if body["deduplicated"] == true {
                            format!("此前已交付，本次未重写。请核对当前文件：{file}")
                        } else {
                            format!("已保存：{file}")
                        }
                    } else {
                        "替换已受理，正在读取运行状态。".into()
                    });
                    return self.fetch_snapshot_task(true);
                }
                Ok(body) => {
                    tools.confirm = None;
                    tools.data = Some(body)
                }
            }
            return Task::none();
        }
        if tools.pending {
            return Task::none();
        }
        let event = match event {
            Action::Dismiss => {
                *tools = Tools::default();
                return Task::none();
            }
            Action::Apply | Action::Replace(..) => {
                if tools.data.is_none() || tools.confirm.is_some() {
                    return Task::none();
                }
                tools.confirm = Some(event);
                return Task::none();
            }
            Action::Confirm => match tools.confirm.take() {
                Some(op) => op,
                None => return Task::none(),
            },
            _ => event,
        };
        let mut body = json!({"groupId":turn.group_id,"turnId":turn.id});
        let op = match event {
            Action::Workspace(run) => {
                body["action"] = json!("preview");
                body["runId"] = json!(run);
                "WorkspacePatch"
            }
            Action::Preview(run) => {
                body["action"] = json!("preview");
                body["runId"] = json!(run);
                "Delivery"
            }
            Action::Reports => "ReadFailureReports",
            Action::Apply => {
                let Some(preview) = &tools.data else {
                    return Task::none();
                };
                body["action"] = json!("confirm");
                body["confirm"] = json!(true);
                for key in ["patchId", "sha256", "runId"] {
                    body[key] = preview[key].clone()
                }
                if preview.get("canApply").is_some() {
                    "WorkspacePatch"
                } else {
                    "Delivery"
                }
            }
            Action::Replace(run, bot) => {
                body["runId"] = json!(run);
                body["botId"] = json!(bot);
                "ReplaceRun"
            }
            _ => return Task::none(),
        };
        let client = self.client.clone();
        let epoch = self.state.view_epoch;
        tools.pending = true;
        self.state.status_banner = None;
        run_blocking(move || {
            client.ensure_daemon_running()?;
            let resp = swarmbot::runtime::call_uds(client.data_dir(), op, body)?;
            if resp["ok"] == true {
                Ok(resp)
            } else {
                Err(ApiError::new(
                    "NOT_CONFIRMED",
                    resp["error"]
                        .as_str()
                        .unwrap_or("未取得有效回执，请刷新核对。"),
                ))
            }
        })
        .map(move |res| Message::Turn(Action::Finished(epoch, res)))
    }

    pub(super) fn workspace_label(&self, id: &str) -> Option<&str> {
        let selected = self.state.selected_turn.as_ref()?;
        let run = selected.runs.iter().find(|r| r.run_id == id)?;
        if !selected.workspace_turn {
            return None;
        }
        Some(
            selected
                .dispatches
                .iter()
                .find(|d| d.id == run.dispatch_id)
                .and_then(|d| d.model_key.as_deref())
                .and_then(|k| k.strip_prefix("codex:"))
                .unwrap_or(&run.bot_id),
        )
    }

    pub(super) fn tools_view(&self) -> Option<Element<'_, Message>> {
        let t = &self.tools;
        if t.pending {
            return Some(text("等待本机确认…").into());
        }
        let data = t.data.as_ref()?;
        let mut body = column![].spacing(8);
        let mut foot = row![button("返回")
            .style(ui::outline)
            .on_press(Message::Turn(Action::Dismiss))]
        .spacing(6);
        if let Some(patch) = data["patch"].as_str() {
            let workspace = data.get("canApply").is_some();
            if let Some(model) = data["runId"]
                .as_str()
                .and_then(|id| self.workspace_label(id))
            {
                body = body.push(text(format!("所选分支 · {model}")).size(13));
            }
            let label = if workspace {
                if data["canApply"] == true {
                    "待应用的工作区补丁"
                } else if data["report"]["status"] == "merged" {
                    "此前已应用（不代表当前文件内容）"
                } else {
                    "工作区差异（仅供查看）"
                }
            } else {
                "新建文件（尚未写入）"
            };
            body = body
                .push(
                    text(format!(
                        "{label}：{}",
                        data["path"].as_str().unwrap_or_default()
                    ))
                    .size(14),
                )
                .push(text(patch).size(13));
            if t.confirm.is_none() && (!workspace || data["canApply"] == true) {
                foot = foot.push(
                    button(if workspace {
                        "应用所选补丁"
                    } else {
                        "保存到群目录"
                    })
                    .style(ui::primary)
                    .on_press(Message::Turn(Action::Apply)),
                )
            }
        }
        if let Some(reports) = data["reports"].as_array() {
            if reports.is_empty() {
                body = body.push(text("本轮没有可替换的失败节点。"))
            }
            for report in reports {
                let field = |key: &str| report[key].as_str().unwrap_or("—");
                body = body.push(
                    text(format!(
                        "{} · 第 {} 次\n{}\n{}\n{}",
                        field("botId"),
                        report["slotEpoch"],
                        field("classification"),
                        field("reason"),
                        field("suggestedAction")
                    ))
                    .size(14),
                );
                if let Some(ids) = report["replacementCandidates"].as_array() {
                    for id in ids.iter().filter_map(Value::as_str) {
                        body = body.push(
                            button(text(format!("替换重新跑 · {}", self.bot_name(id))))
                                .style(ui::outline)
                                .on_press_maybe(t.confirm.is_none().then(|| {
                                    Message::Turn(Action::Replace(field("runId").into(), id.into()))
                                })),
                        );
                    }
                }
            }
        }
        if let Some(action) = &t.confirm {
            let label = if let Action::Replace(_, id) = action {
                format!("确认由 {} 接替", self.bot_name(id))
            } else {
                if data.get("canApply").is_some() {
                    "确认修改工作区".into()
                } else {
                    "确认新建文件".into()
                }
            };
            // A second click at the preview action must never confirm a write.
            foot = foot.push(iced::widget::space().width(Fill)).push(
                button(text(label))
                    .style(ui::primary)
                    .on_press(Message::Turn(Action::Confirm)),
            );
        }
        Some(
            column![scrollable(body).height(Fill), foot]
                .spacing(8)
                .into(),
        )
    }
}
