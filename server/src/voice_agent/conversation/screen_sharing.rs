//! The conversation's side of a shared screen (`shared_screen.rs`): the share starting and ending,
//! the provider's configuration while it runs, and the pictures of each of the user's turns going
//! in right before the reply to it is asked for.

use std::time::Instant;

use serde_json::{json, Value};

use super::{Conversation, Ended};
use crate::voice_agent::shared_screen::{self, Source};

/// Turns whose pictures stay in the provider's conversation. Older ones are deleted there: every
/// reply reads all of them again, and a long call would fill up with old screens.
const TURNS_KEPT: usize = 3;
/// How the ids of the deletions start, so a refused one is not shown as a problem.
const DELETE_EVENT: &str = "ghostex-screen-delete-";

/// What the conversation keeps about the pictures it sent.
#[derive(Default)]
pub(super) struct ScreenItems {
    sent: u64,
    kept: std::collections::VecDeque<String>,
    /// The provider confirmed that it waits for gxserver to ask for replies.
    provider_waits: bool,
}

impl ScreenItems {
    /// Reads a `session.updated`: the provider's own word on who asks for the reply to a spoken
    /// turn, so a turn spoken while the share starts or stops is neither answered twice nor never.
    pub(super) fn session_updated(&mut self, event: &Value) {
        self.provider_waits = event
            .pointer("/session/audio/input/turn_detection/create_response")
            .and_then(Value::as_bool)
            == Some(false);
    }
}

/// Whether a provider `error` answers one of the deletions: the picture was gone already.
pub(super) fn is_refused_delete(event_id: &str) -> bool {
    event_id.starts_with(DELETE_EVENT)
}

impl Conversation {
    /// `update` as the provider gets it: with the shared screen's part while there is one.
    /// `session_update` itself never holds it, so it is gone with the share.
    pub(super) fn with_shared_screen(&self, update: Value) -> Value {
        match self.memory.screen().source() {
            Some(source) => shared_screen::while_sharing(self.provider, update, source),
            None => update,
        }
    }

    pub(super) async fn screen_share_started(
        &mut self,
        id: String,
        source: Source,
    ) -> Result<(), Ended> {
        // A client says it again whenever it gets `ready` (a reattach, another call mode).
        if self.memory.screen().is_on(&id) {
            return Ok(());
        }
        self.last_talk = Instant::now();
        let message = shared_screen::started_message(&source);
        self.memory.screen().start(id.clone(), source);
        let update = self.with_shared_screen(self.session_update.clone());
        self.provider_send(update).await?;
        self.add_user_item(message).await?;
        self.to_client(json!({"type": "screenShare", "state": "sharing", "id": id}));
        Ok(())
    }

    /// The share `id` (any, when `None`) is over; the call goes on. Its pictures are dropped at
    /// once. Nothing happens when it is not the running one.
    pub(super) async fn screen_share_stopped(&mut self, id: Option<&str>) -> Result<(), Ended> {
        if !self.memory.screen().stop(id) {
            return Ok(());
        }
        let update = self.session_update.clone();
        self.provider_send(update).await?;
        self.add_user_item(shared_screen::stopped_message()).await?;
        self.to_client(json!({"type": "screenShare", "state": "stopped"}));
        Ok(())
    }

    /// The provider committed a spoken turn. While it leaves asking for the reply to gxserver, the
    /// reply is asked for here, unless something else will: a running reply's end, Talk's release
    /// or the turn word.
    pub(super) async fn screen_turn_committed(&mut self) -> Result<(), Ended> {
        if self.push_to_talk || self.waits_for_word() {
            return Ok(());
        }
        if !self.provider.sees_pictures() {
            // The model looks for itself (`LOOK_TOOL`); the turn's pictures stay for that.
            self.memory.screen().turn_ended();
            return Ok(());
        }
        if self.screen_items.provider_waits && !self.response_active {
            self.create_response_now().await?;
        }
        Ok(())
    }

    /// Gives the model the pictures of the user's turn that is about to be answered.
    pub(super) async fn show_shared_screen(&mut self) -> Result<(), Ended> {
        if !self.provider.sees_pictures() {
            self.memory.screen().turn_ended();
            return Ok(());
        }
        let item_id = format!("gxscreen{}", self.screen_items.sent + 1);
        let item = {
            let mut screen = self.memory.screen();
            let frames = screen.turn_ended();
            match screen.source() {
                Some(source) if !frames.is_empty() => {
                    shared_screen::pictures_item(&item_id, source, &frames)
                }
                _ => return Ok(()),
            }
        };
        self.screen_items.sent += 1;
        self.provider_send(json!({"type": "conversation.item.create", "item": item}))
            .await?;
        self.screen_items.kept.push_back(item_id);
        while self.screen_items.kept.len() > TURNS_KEPT {
            let Some(old) = self.screen_items.kept.pop_front() else {
                break;
            };
            self.provider_send(json!({
                "type": "conversation.item.delete",
                "event_id": format!("{DELETE_EVENT}{old}"),
                "item_id": old,
            }))
            .await?;
        }
        Ok(())
    }
}
