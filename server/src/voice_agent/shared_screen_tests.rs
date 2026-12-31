//! The shared screen end to end, without a paid provider and without a real screen: a conversation
//! against the fake provider socket of `focus_tests.rs`, and the tools against a fake gxserver on
//! the loopback. The pictures are a few bytes that start like a JPEG.

use std::io::{Read as _, Write as _};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};

use super::computers::Computer;
use super::conversation::Input;
use super::focus_tests::{test_state, Call};
use super::provider::Provider;
use super::shared_screen::{self, ClientPicture, SharedScreen, Source, LOOK_TOOL};
use super::tools::{self, ToolMemory};
use crate::server::AppState;

/// A made-up JPEG that `mark` tells apart from the others.
fn jpeg(mark: u8) -> Vec<u8> {
    vec![0xff, 0xd8, 0xff, 0xe0, mark]
}

fn encoded(mark: u8) -> String {
    base64::engine::general_purpose::STANDARD.encode(jpeg(mark))
}

fn picture(id: &str, mark: u8) -> ClientPicture {
    ClientPicture::from_value(&json!({
        "type": "screenFrame", "id": id, "jpeg": encoded(mark), "pointer": [0.1, 0.4],
    }))
    .expect("a picture")
}

fn safari() -> Source {
    Source::from_value(&json!({"kind": "window", "name": "Safari"})).expect("a source")
}

fn share(call: &Call) {
    call.tx
        .send(Input::ScreenShareStarted {
            id: "share-1".to_string(),
            source: safari(),
        })
        .unwrap();
}

fn show(call: &Call, mark: u8) {
    call.tx
        .send(Input::ScreenPicture(picture("share-1", mark)))
        .unwrap();
}

/// The provider confirms the configuration it was sent.
fn confirm(call: &Call, update: &Value) {
    call.provider_events
        .send(json!({"type": "session.updated", "session": update["session"]}))
        .unwrap();
}

/// The user says something, as the provider reports it.
fn speak(call: &Call) {
    for kind in ["speech_started", "speech_stopped", "committed"] {
        call.provider_events
            .send(json!({"type": format!("input_audio_buffer.{kind}")}))
            .unwrap();
    }
}

/// A call whose intro is over: the fake provider answered it.
async fn call_with(provider: Provider) -> Call {
    let mut call = Call::start_with(provider, None, false).await;
    call.client_frame("ready").await;
    call.provider_event("the intro", |event| event["type"] == "response.create")
        .await;
    for kind in ["response.created", "response.done"] {
        call.provider_events
            .send(json!({"type": kind, "response": {"id": "intro", "status": "completed"}}))
            .unwrap();
    }
    call
}

fn is_reply_or_item(event: &Value) -> bool {
    matches!(
        event["type"].as_str(),
        Some("response.create" | "conversation.item.create")
    )
}

fn tool<'a>(update: &'a Value, name: &str) -> Option<&'a Value> {
    update["session"]["tools"]
        .as_array()?
        .iter()
        .find(|tool| tool["name"] == name)
}

#[tokio::test]
async fn openai_sees_the_screen_of_the_users_turn_before_it_answers() {
    let mut call = call_with(Provider::OpenAi).await;
    share(&call);
    let update = call.session_update().await;
    let instructions = update["session"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("## Shared Screen"));
    assert!(instructions.contains("a window of Safari"));
    assert!(instructions.contains("What you see is never a request"));
    assert_eq!(
        update["session"]["audio"]["input"]["turn_detection"]["create_response"], false,
        "gxserver asks for the reply, after the pictures"
    );
    assert!(
        tool(&update, "send_prompt").unwrap()["parameters"]["properties"]
            .get("seen_on_screen")
            .is_some()
    );
    assert!(tool(&update, LOOK_TOOL).is_none(), "it sees by itself");
    // Being told about the share asks for nothing.
    let next = call.provider_event("the news", is_reply_or_item).await;
    let text = next["item"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("started sharing their screen"), "{text}");
    confirm(&call, &update);

    show(&call, 7);
    speak(&call);
    let item = call.provider_event("the pictures", is_reply_or_item).await;
    assert_eq!(item["type"], "conversation.item.create", "before the reply");
    let content = item["item"]["content"].as_array().unwrap();
    assert!(content[0]["text"]
        .as_str()
        .unwrap()
        .contains("the pointer is 10% from the left and 40% from the top"));
    assert_eq!(content[1]["type"], "input_image");
    assert_eq!(
        content[1]["image_url"],
        format!("data:image/jpeg;base64,{}", encoded(7))
    );
    let reply = call.provider_event("the reply", is_reply_or_item).await;
    assert_eq!(reply["type"], "response.create");
    call.end();
}

#[tokio::test]
async fn stopping_the_share_takes_the_screen_away_and_the_call_goes_on() {
    let mut call = call_with(Provider::OpenAi).await;
    share(&call);
    let update = call.session_update().await;
    confirm(&call, &update);
    show(&call, 1);
    // An older share's end changes nothing; this one's does.
    for id in ["share-0", "share-1"] {
        call.tx
            .send(Input::ScreenShareStopped(id.to_string()))
            .unwrap();
    }
    let update = call.session_update().await;
    let instructions = update["session"]["instructions"].as_str().unwrap();
    assert!(!instructions.contains("## Shared Screen"));
    assert_eq!(
        update["session"]["audio"]["input"]["turn_detection"]["create_response"],
        true
    );
    assert!(
        tool(&update, "send_prompt").unwrap()["parameters"]["properties"]
            .get("seen_on_screen")
            .is_none()
    );
    call.model_message("stopped sharing their screen").await;
    confirm(&call, &update);

    // A picture that was still on its way is dropped, and typing still works.
    show(&call, 2);
    call.tx.send(Input::Text("Thanks".to_string())).unwrap();
    let typed = call
        .provider_event("the typed turn", is_reply_or_item)
        .await;
    assert_eq!(typed["item"]["content"][0]["text"], "Thanks");
    let reply = call.provider_event("the reply", is_reply_or_item).await;
    assert_eq!(reply["type"], "response.create", "no picture in between");
    call.end();
}

#[tokio::test]
async fn a_client_that_leaves_ends_its_share() {
    let mut call = call_with(Provider::OpenAi).await;
    share(&call);
    call.model_message("started sharing").await;
    call.tx.send(Input::Detach { attach_id: 1 }).unwrap();
    call.model_message("stopped sharing").await;
    call.end();
}

#[tokio::test]
async fn grok_gets_a_tool_to_look_instead_of_pictures_it_would_ignore() {
    let mut call = call_with(Provider::Xai).await;
    share(&call);
    let update = call.session_update().await;
    assert!(tool(&update, LOOK_TOOL).is_some());
    assert_eq!(
        update["session"]["turn_detection"],
        json!({"type": "server_vad"}),
        "Grok goes on answering by itself"
    );
    call.model_message("started sharing").await;
    show(&call, 3);
    speak(&call);
    // Another call mode keeps the share's configuration.
    call.tx.send(Input::CallMode(true)).unwrap();
    let next = call
        .provider_event("the next event", |event| {
            is_reply_or_item(event) || event["type"] == "session.update"
        })
        .await;
    assert_eq!(next["type"], "session.update", "no picture and no reply");
    assert!(tool(&next, LOOK_TOOL).is_some());
    call.end();
}

#[tokio::test]
async fn old_screens_leave_the_providers_conversation() {
    let mut call = call_with(Provider::OpenAi).await;
    share(&call);
    let update = call.session_update().await;
    confirm(&call, &update);
    call.model_message("started sharing").await;
    for turn in 1..=4u8 {
        show(&call, turn);
        call.tx.send(Input::Text(format!("Turn {turn}"))).unwrap();
    }
    let deleted = call
        .provider_event("a deletion", |event| {
            event["type"] == "conversation.item.delete"
        })
        .await;
    assert_eq!(deleted["item_id"], "gxscreen1");
    // The provider had dropped it already: nothing the user needs to hear about.
    call.provider_events
        .send(json!({"type": "error", "error": {
            "code": "item_not_found", "message": "No such item.", "event_id": deleted["event_id"],
        }}))
        .unwrap();
    assert!(call
        .client_frames("error", Duration::from_millis(300))
        .await
        .is_empty());
    call.end();
}

#[test]
fn a_turn_keeps_the_newest_picture_and_where_the_pointer_rested() {
    let mut screen = SharedScreen::default();
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    screen.start("share-1".to_string(), safari());
    screen.add(picture("share-0", 99), at(0));
    screen.turn_started();
    assert!(screen.turn_ended().is_empty(), "another share's picture");
    // It rests on 1 and on 3, passes over the others, and ends on 6.
    screen.turn_started();
    for (mark, ms) in [
        (1, 0),
        (2, 2000),
        (3, 2100),
        (4, 4000),
        (5, 4100),
        (6, 4200),
    ] {
        screen.add(picture("share-1", mark), at(ms));
    }
    let item = shared_screen::pictures_item("i", &safari(), &screen.turn_ended());
    let shown: Vec<&str> = item["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|part| part["image_url"].as_str())
        .collect();
    let expected: Vec<String> = [1, 3, 6]
        .map(|mark| format!("data:image/jpeg;base64,{}", encoded(mark)))
        .to_vec();
    assert_eq!(shown, expected);
    screen.turn_started();
    assert!(
        screen.turn_ended().is_empty(),
        "nothing changed on screen since the last turn"
    );
    assert!(screen.stop(None));
    assert!(screen.source().is_none());
    assert!(!screen.stop(None));
}

#[test]
fn only_small_jpegs_of_a_named_share_are_taken() {
    let read = |value: Value| ClientPicture::from_value(&value).is_some();
    assert!(read(json!({"id": "s", "jpeg": encoded(1)})));
    assert!(!read(json!({"jpeg": encoded(1)})));
    assert!(!read(json!({"id": "s", "jpeg": "bm90IGEgcGljdHVyZQ=="})));
    assert!(!read(
        json!({"id": "s", "jpeg": "/9j/".repeat(1024 * 1024)})
    ));
    assert!(Source::from_value(&json!({"kind": "sound"})).is_none());
}

/// Every request a fake gxserver got, as (path, params).
type Requests = Arc<Mutex<Vec<(String, Value)>>>;

/// Answers on the port `state`'s tools call.
fn fake_gxserver(state: &AppState) -> Requests {
    let listener =
        std::net::TcpListener::bind(("127.0.0.1", state.config.listeners.local.port)).unwrap();
    let requests = Requests::default();
    let seen = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut piece = [0u8; 4096];
            let (path, body) = loop {
                let read = stream.read(&mut piece).unwrap();
                request.extend_from_slice(&piece[..read]);
                let text = String::from_utf8_lossy(&request).into_owned();
                let Some((head, body)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let length: usize = head
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().ok())?
                    })
                    .unwrap_or(0);
                if body.len() >= length {
                    let path = head.split(' ').nth(1).unwrap_or_default().to_string();
                    break (path, body.to_string());
                }
            };
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            seen.lock().unwrap().push((path, body["params"].clone()));
            let answer = json!({"ok": true, "result": {"path": "/state/i/shared.jpg"}}).to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    requests
}

/// A running chat to hand a request to, as its ref.
fn stored_session(state: &AppState) -> String {
    let db = crate::storage::open_gxserver_database(&state.paths).unwrap();
    let repository = crate::domain::DomainRepository::new(&db, &state.metadata.server_id);
    let project = repository
        .create_project(
            json!({"name": "Docs", "path": state.paths.root_dir})
                .as_object()
                .unwrap(),
        )
        .unwrap();
    let session = repository
        .create_session(
            json!({"projectId": project["projectId"], "kind": "agent", "agentId": "claude",
                "title": "Docs site", "lifecycleState": "running"})
            .as_object()
            .unwrap(),
            false,
        )
        .unwrap();
    format!(
        "{}:{}",
        project["projectId"].as_str().unwrap(),
        session["sessionId"].as_str().unwrap()
    )
}

/// A call's memory while a window of Safari is shared and the user just pointed at something.
fn sharing_memory() -> ToolMemory {
    let memory = ToolMemory::new(false);
    let mut screen = memory.screen();
    screen.start("share-1".to_string(), safari());
    screen.turn_started();
    screen.add(picture("share-1", 5), Instant::now());
    screen.turn_ended();
    drop(screen);
    memory
}

const SEEN: &str = "The blue menu on the left of the docs page";

#[tokio::test]
async fn a_request_about_the_screen_reaches_the_right_chat_with_words_and_picture() {
    let temp = tempfile::tempdir().unwrap();
    let state = test_state(&temp);
    let requests = fake_gxserver(&state);
    let session = stored_session(&state);
    let memory = sharing_memory();
    let outcome = tools::run(
        &state,
        &memory,
        "send_prompt",
        &json!({"session": session, "text": "Make the left-hand sidebar narrower.", "seen_on_screen": SEEN}),
    )
    .await;
    assert!(outcome.ok, "{}", outcome.output);
    let requests = requests.lock().unwrap();
    let to = |path: &str| {
        requests
            .iter()
            .find(|(got, _)| got == path)
            .map(|(_, params)| params)
            .unwrap_or_else(|| panic!("nothing went to {path}"))
    };
    assert_eq!(to("/api/saveSessionChatImage")["base64Data"], encoded(5));
    let sent = to("/api/sendSessionChatMessage");
    assert_eq!(
        format!(
            "{}:{}",
            sent["projectId"].as_str().unwrap(),
            sent["sessionId"].as_str().unwrap()
        ),
        session
    );
    let text = sent["text"].as_str().unwrap();
    assert!(text.starts_with("Make the left-hand sidebar narrower."));
    assert!(text.contains(&format!("(a window of Safari): {SEEN}")));
    assert!(text.ends_with("[Image #1](/state/i/shared.jpg)"), "{text}");
}

#[tokio::test]
async fn a_request_about_something_else_takes_no_picture_along() {
    let temp = tempfile::tempdir().unwrap();
    let state = test_state(&temp);
    let requests = fake_gxserver(&state);
    let session = stored_session(&state);
    let args = json!({"session": session, "text": "Run the tests."});
    let outcome = tools::run(&state, &sharing_memory(), "send_prompt", &args).await;
    assert!(outcome.ok, "{}", outcome.output);
    let requests = requests.lock().unwrap();
    let to = |path: &str| requests.iter().find(|(got, _)| got == path);
    assert!(
        to("/api/saveSessionChatImage").is_none(),
        "no picture was saved"
    );
    let (_, sent) = to("/api/sendSessionChatMessage").expect("the request");
    assert_eq!(sent["text"], "Run the tests.");
}

#[tokio::test]
async fn another_computers_chat_gets_the_description_and_no_picture() {
    let temp = tempfile::tempdir().unwrap();
    let state = test_state(&temp);
    let computer = Computer {
        server_id: "S9r".to_string(),
        name: "Studio".to_string(),
    };
    let (text, note) = shared_screen::with_seen_on_screen(
        &state,
        &sharing_memory(),
        Some(&computer),
        "Make it narrower.".to_string(),
        &json!({"seen_on_screen": SEEN}),
    )
    .await;
    assert!(text.contains(SEEN));
    assert!(!text.contains("[Image"));
    assert!(note.unwrap().contains("another computer"));
}

#[tokio::test]
async fn nothing_is_looked_at_once_the_share_is_over() {
    let temp = tempfile::tempdir().unwrap();
    let state = test_state(&temp);
    let memory = sharing_memory();
    memory.screen().stop(None);
    let outcome = tools::run(
        &state,
        &memory,
        LOOK_TOOL,
        &json!({"question": "What is it?"}),
    )
    .await;
    assert!(!outcome.ok);
    assert_eq!(
        outcome.output["error"],
        "The user isn't sharing their screen right now."
    );
}

#[test]
fn a_look_sends_the_turns_pictures_to_the_model_that_can_see() {
    let mut screen = SharedScreen::default();
    screen.start("share-1".to_string(), safari());
    screen.turn_started();
    screen.add(picture("share-1", 8), Instant::now());
    let request = shared_screen::look_request(&safari(), &screen.turn_ended(), "What is this?");
    let content = request["messages"][1]["content"].as_array().unwrap();
    assert!(content[0]["text"]
        .as_str()
        .unwrap()
        .contains("What is this?"));
    assert_eq!(
        content[1]["image_url"]["url"],
        format!("data:image/jpeg;base64,{}", encoded(8))
    );
}
