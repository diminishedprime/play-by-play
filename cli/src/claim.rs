//! A program's hold on the viewer's terminal, whether `pbp -c` takes it for the
//! command it runs or a program takes it for itself.

use std::fs::{self, File};
use std::io::Write as _;
use std::path::Path;
use std::process;
use std::time::Duration;

use play_by_play::log::Log;
use play_by_play::{Color, proto};
use prost::Message as _;
use tokio::sync::Notify;

use crate::channel::Channel;
use crate::error::AppResult;
use crate::extension::Extension;
use crate::log::Painted;
use crate::viewer::Viewer;

/// When a program's follower closes once the program has exited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Close {
    /// It stays open.
    Never,
    /// It counts down this long, then closes.
    After(Duration),
}

/// A program's hold on the viewer, which it draws its board through.
pub struct Claim<'a> {
    channel: Channel,
    viewer: Viewer,
    workspace: &'a Log<'a>,
    command: &'a str,
    close: Close,
    live: Option<File>,
}

impl<'a> Claim<'a> {
    /// Opens a channel in `dir` for `command` to draw in the workspace's
    /// viewer, whose follower closes as `close` says once the program has
    /// exited, or `None` when nobody is watching.
    ///
    /// # Errors
    ///
    /// When the viewer's size can't be read or the channel can't be opened.
    pub fn open(
        workspace: &'a Log<'a>,
        dir: &Path,
        command: &'a str,
        close: Close,
    ) -> AppResult<Option<Self>> {
        let Some(viewer) = Viewer::watching(workspace)? else {
            return Ok(None);
        };
        Ok(Some(Claim {
            channel: Channel::open(dir)?,
            viewer,
            workspace,
            command,
            close,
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
    pub async fn serve(&mut self, done: &Notify) -> AppResult {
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

    /// Shows the follower the program's exit `code` and when to close, when a
    /// program ever claimed the viewer.
    ///
    /// # Errors
    ///
    /// When the exit can't be recorded for the follower.
    pub fn end(self, code: u8) -> AppResult {
        let Some(mut live) = self.live else {
            return Ok(());
        };
        let exited = proto::Exited {
            code: u32::from(code),
            close: Some(self.close.into()),
        };
        fs::write(
            self.workspace.exit_path(process::id()),
            exited.encode_to_vec(),
        )?;
        let color = if code == 0 { Color::Green } else { Color::Red };
        let text = format_args!("exit: {code}");
        writeln!(live, "{}", Painted { color, text })?;
        Ok(())
    }

    async fn claim_viewer(&self) -> AppResult<File> {
        let pid = process::id();
        Extension::tell_claimed(&self.workspace.extension_socket_path(), self.command).await?;
        fs::create_dir_all(self.workspace.follower_dir(pid))?;
        Ok(File::create(self.workspace.live_path(pid))?)
    }
}

impl From<Close> for proto::Close {
    fn from(close: Close) -> proto::Close {
        proto::Close {
            when: Some(match close {
                Close::Never => proto::close::When::Never(proto::Never {}),
                Close::After(after) => proto::close::When::After(prost_types::Duration {
                    seconds: i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
                    nanos: i32::try_from(after.subsec_nanos()).unwrap_or_default(),
                }),
            }),
        }
    }
}

impl From<Option<proto::Close>> for Close {
    fn from(close: Option<proto::Close>) -> Close {
        match close.and_then(|close| close.when) {
            Some(proto::close::When::After(after)) => {
                Close::After(Duration::try_from(after).unwrap_or_default())
            }
            Some(proto::close::When::Never(_)) | None => Close::Never,
        }
    }
}
