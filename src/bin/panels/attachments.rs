use super::{ui, ApiError, ApiResult, App, Message};
use crate::native_picker::{picker, Choice};
use iced::futures::channel::oneshot;
use iced::widget::{button, column, row, scrollable, text};
use iced::{Element, Fill, Task};
use swarmbot::attachments::{self, Attachment, MAX_ATTACHMENTS};

#[derive(Default)]
pub(super) struct Draft {
    open: bool,
    busy: bool,
    candidate: Option<Attachment>,
}

#[derive(Clone, Debug)]
pub(super) enum Msg {
    Toggle,
    Choose(Choice),
    Ready(u64, ApiResult<Option<Attachment>>),
    Confirm,
    Cancel,
    Remove(usize),
}

impl Draft {
    pub(super) fn awaiting_confirmation(&self) -> bool {
        self.busy || self.candidate.is_some()
    }
}

impl App {
    pub(super) fn attachment_event(&mut self, msg: Msg) -> Task<Message> {
        if self.state.composer_locked() {
            return Task::none();
        }
        let draft = &mut self.attachments;
        match msg {
            Msg::Toggle if !draft.awaiting_confirmation() => draft.open = !draft.open,
            Msg::Choose(choice)
                if !draft.awaiting_confirmation()
                    && self.state.draft_attachments().len() < MAX_ATTACHMENTS =>
            {
                let Some(group) = self.state.selected_group_id.clone() else {
                    return Task::none();
                };
                let selected = match picker(choice) {
                    Ok(selected) => selected,
                    Err(error) => {
                        self.state.status_banner = Some(error);
                        return Task::none();
                    }
                };
                self.state.status_banner = None;
                draft.busy = true;
                let epoch = self.state.view_epoch;
                let client = self.client.clone();
                return Task::perform(
                    async move {
                        let invalid =
                            |message: String| ApiError::new("INVALID_ATTACHMENT", message);
                        let path = selected
                            .await
                            .map_err(|_| invalid("系统选取窗口未返回结果。".into()))?
                            .map_err(invalid)?;
                        let Some(path) = path else { return Ok(None) };
                        let (tx, rx) = oneshot::channel();
                        std::thread::spawn(move || {
                            let result = if matches!(choice, Choice::WorkspacePath) {
                                client.attachment_group(&group).and_then(|group| {
                                    attachments::selected_workspace_path(
                                        client.data_dir(),
                                        &path,
                                        group,
                                    )
                                })
                            } else {
                                attachments::selected_file(client.data_dir(), &path)
                            };
                            drop(tx.send(result));
                        });
                        rx.await
                            .map_err(|_| invalid("附件预览未完成。".into()))?
                            .map(Some)
                    },
                    move |result| Message::Attachment(Msg::Ready(epoch, result)),
                );
            }
            Msg::Ready(epoch, result) if epoch == self.state.view_epoch => {
                draft.busy = false;
                match result {
                    Ok(item) => draft.candidate = item,
                    Err(err) => self.state.status_banner = Some(err.message),
                }
            }
            Msg::Confirm => {
                if let Some(item) = draft.candidate.take() {
                    match self.state.add_attachment(item) {
                        Ok(()) => draft.open = false,
                        Err(err) => self.state.status_banner = Some(err.message),
                    }
                }
            }
            Msg::Cancel => draft.candidate = None,
            Msg::Remove(index) => self.state.remove_attachment(index),
            _ => {}
        }
        Task::none()
    }

    pub(super) fn attachment_draft(&self) -> Element<'_, Message> {
        let mut body = column![].spacing(4);
        let draft = &self.attachments;
        let disabled = self.state.composer_locked();
        if !disabled
            && draft.open
            && !draft.awaiting_confirmation()
            && self.state.draft_attachments().len() < MAX_ATTACHMENTS
        {
            body = body.push(
                row![
                    button("文件预览")
                        .style(ui::outline)
                        .on_press(Message::Attachment(Msg::Choose(Choice::Preview))),
                    button("工作区路径")
                        .style(ui::outline)
                        .on_press(Message::Attachment(Msg::Choose(Choice::WorkspacePath))),
                ]
                .spacing(6),
            );
        }
        if draft.busy {
            body = body.push(text("正在选取或生成只读预览…").size(13));
        }
        if let Some(item) = draft.candidate.as_ref().filter(|_| !disabled) {
            body = body.push(text("确认后，以下只读内容随消息保存在本群。请检查没有敏感信息；不会授予文件访问或执行权限。").size(13));
            body = body.push(scrollable(preview(item)).height(105));
            body = body.push(
                row![
                    button("同意添加到本群")
                        .style(ui::primary)
                        .on_press(Message::Attachment(Msg::Confirm)),
                    button("取消")
                        .style(ui::outline)
                        .on_press(Message::Attachment(Msg::Cancel)),
                ]
                .spacing(6),
            );
        }
        for (index, item) in self.state.draft_attachments().iter().enumerate() {
            body = body.push(
                row![
                    text(label(item)).size(13).width(Fill),
                    button(text("移除").size(12))
                        .style(ui::tool)
                        .on_press_maybe(
                            (!disabled).then_some(Message::Attachment(Msg::Remove(index)))
                        ),
                ]
                .align_y(iced::Center),
            );
        }
        body.into()
    }
}

pub(super) fn label(item: &Attachment) -> String {
    match item {
        Attachment::File { truncated, .. } => format!(
            "文件快照 · {}{}",
            item.label(),
            if *truncated { "（已截短）" } else { "" }
        ),
        Attachment::WorkspacePath { .. } => format!("工作区相对路径 · {}", item.label()),
    }
}

pub(super) fn preview(item: &Attachment) -> Element<'_, Message> {
    let mut out = column![text(label(item)).size(13)].spacing(4);
    if let Attachment::File {
        preview: Some(body),
        ..
    } = item
    {
        out = out.push(text(body).size(14).width(Fill));
    }
    out.into()
}
