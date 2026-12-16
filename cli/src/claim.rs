//! A program's hold on the viewer's terminal, whether `pbp -c` takes it for the
//! command it runs or a program takes it for itself.

use std::fs::{self, File};
use std::path::Path;
use std::process;

use play_by_play::log::Log;
use tokio::sync::Notify;

use crate::channel::Channel;
use crate::error::AppResult;
use crate::extension::Extension;
use crate::viewer::Viewer;

/// A program's hold on the viewer, which it draws its board through.
pub struct Claim<'a> {
    channel: Channel,
    viewer: Viewer,
    workspace: &'a Log<'a>,
    command: &'a str,
    live: Option<File>,
}

impl<'a> Claim<'a> {
    /// Opens a channel in `dir` for `command` to draw in the workspace's
    /// viewer, or `None` when nobody is watching.
    ///
    /// # Errors
    ///
    /// When the viewer's size can't be read or the channel can't be opened.
    pub fn open(workspace: &'a Log<'a>, dir: &Path, command: &'a str) -> AppResult<Option<Self>> {
        let Some(viewer) = Viewer::watching(workspace)? else {
            return Ok(None);
        };
        Ok(Some(Claim {
            channel: Channel::open(dir)?,
            viewer,
            workspace,
            command,
            live: None,
        }))
    }

    /// Where a program connects, for [`play_by_play::env::SOCKET`].
    #[must_use]
    pub fn path(&self) -> &Path {
        self.channel.path()
    }

    /// Relays each program that connects to the viewer, until `done`.
    ///
    /// # Errors
    ///
    /// When a program's frames can't be relayed or the viewer can't be told.
    pub async fn serve(mut self, done: &Notify) -> AppResult {
        loop {
            tokio::select! {
                biased;
                accepted = self.channel.accept() => accepted?,
                () = done.notified() => return Ok(()),
            }
            self.serve_program().await?;
        }
    }

    async fn serve_program(&mut self) -> AppResult {
        let pid = process::id();
        let columns = self.workspace.follower_columns_path(pid);
        let rows = self.workspace.follower_rows_path(pid);
        self.channel
            .send_size(self.viewer.columns(), self.viewer.rows(), &columns, &rows)
            .await?;
        if self.live.is_none() {
            self.live = Some(self.claim_viewer().await?);
        }
        let Claim {
            channel,
            workspace,
            live: Some(live),
            ..
        } = self
        else {
            return Ok(());
        };
        channel
            .serve(live, &workspace.follower_dir(pid), &columns, &rows)
            .await
    }

    async fn claim_viewer(&self) -> AppResult<File> {
        let pid = process::id();
        Extension::tell_claimed(&self.workspace.extension_socket_path(), self.command).await?;
        fs::create_dir_all(self.workspace.follower_dir(pid))?;
        Ok(File::create(self.workspace.live_path(pid))?)
    }
}
