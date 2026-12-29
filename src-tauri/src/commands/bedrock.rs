//! Desktop-only Converse transport. Never accept a URL, credential or SDK
//! profile name from a webview or from a saved project.
use crate::agent::cancel::AgentCancellationRegistry;
use aws_config::default_provider::credentials::DefaultCredentialsChain;
use aws_config::profile::ProfileFileCredentialsProvider;
use aws_sdk_bedrockruntime::{
    config::{Region, Token},
    primitives::Blob,
    types::{
        ContentBlock, ContentBlockDelta, ConversationRole, ConverseOutput, ConverseStreamOutput,
        ImageBlock, ImageFormat, ImageSource, InferenceConfiguration, Message, StopReason,
        SystemContentBlock,
    },
    Client, Config,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::{env, time::Duration};
use tauri::{ipc::Channel, State};

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Auth {
    ApiKey,
    Iam,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Block {
    Text {
        text: String,
    },
    Image {
        media_type: String,
        data_base64: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Turn {
    role: String,
    content: Vec<Block>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    id: String,
    region: String,
    auth: Auth,
    model: String,
    streaming: bool,
    timeout_minutes: u64,
    messages: Vec<Turn>,
    max_tokens: Option<i32>,
    temperature: Option<f32>,
    top_p: Option<f32>,
    stop: Option<Vec<String>>,
}

#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Event {
    Ready,
    Text { text: String },
    Done { reason: String },
}

fn validate(request: &Request) -> Result<(), String> {
    let parts: Vec<_> = request.region.split('-').collect();
    if parts.len() < 3
        || parts[0].len() != 2
        || !parts[0].bytes().all(|b| b.is_ascii_lowercase())
        || !parts.last().unwrap().bytes().all(|b| b.is_ascii_digit())
        || parts.iter().any(|s| {
            s.is_empty()
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
    {
        return Err("Enter a valid AWS source region.".into());
    }
    if matches!(request.model.as_str(), "" | "." | "..")
        || request.model.contains(char::is_whitespace)
    {
        return Err("Enter a Bedrock model ID or inference profile.".into());
    }
    if !(1..=1440).contains(&request.timeout_minutes)
        || request.max_tokens.is_some_and(|v| v <= 0)
        || request
            .temperature
            .is_some_and(|v| !(0.0..=1.0).contains(&v))
        || request.top_p.is_some_and(|v| !(0.0..=1.0).contains(&v))
    {
        return Err("Invalid Bedrock sampling options or request timeout.".into());
    }
    Ok(())
}

fn image(media_type: &str, data: &str) -> Result<ContentBlock, String> {
    let format = match media_type {
        "image/jpeg" => ImageFormat::Jpeg,
        "image/png" => ImageFormat::Png,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::Webp,
        _ => return Err("Bedrock requires JPEG, PNG, GIF or WebP images.".into()),
    };
    let bytes = STANDARD
        .decode(data)
        .map_err(|_| "Invalid Bedrock image data.")?;
    if bytes.is_empty() {
        return Err("Empty Bedrock image.".into());
    }
    let block = ImageBlock::builder()
        .format(format)
        .source(ImageSource::Bytes(Blob::new(bytes)))
        .build()
        .map_err(|_| "Invalid Bedrock image.")?;
    Ok(ContentBlock::Image(block))
}

fn conversation(turns: Vec<Turn>) -> Result<(Vec<SystemContentBlock>, Vec<Message>), String> {
    let mut system = Vec::new();
    let mut messages = Vec::new();
    for turn in turns {
        if turn.content.is_empty() {
            return Err("Bedrock cannot send an empty message.".into());
        }
        let role = match turn.role.as_str() {
            "system" if messages.is_empty() => {
                for block in turn.content {
                    match block {
                        Block::Text { text } if !text.trim().is_empty() => system.push(SystemContentBlock::Text(text)),
                        _ => return Err("Bedrock system prompts require text.".into()),
                    }
                }
                continue;
            }
            "user" => ConversationRole::User,
            "assistant" => ConversationRole::Assistant,
            _ => return Err("Bedrock expects initial system instructions followed by user and assistant messages.".into()),
        };
        let mut content = Vec::new();
        for block in turn.content {
            content.push(match block {
                Block::Text { text } if !text.trim().is_empty() => ContentBlock::Text(text),
                Block::Image {
                    media_type,
                    data_base64,
                } if role == ConversationRole::User => image(&media_type, &data_base64)?,
                _ => return Err("Bedrock requires non-empty text or a user image.".into()),
            });
        }
        messages.push(
            Message::builder()
                .role(role)
                .set_content(Some(content))
                .build()
                .map_err(|_| "Invalid Bedrock message.")?,
        );
    }
    if !matches!(
        messages.first().map(Message::role),
        Some(ConversationRole::User)
    ) {
        return Err("Bedrock requires a user message first.".into());
    }
    Ok((system, messages))
}

async fn client(region: &str, auth: Auth) -> Result<Client, String> {
    // The SDK version compatible with this project's Rust toolchain does not
    // inherit reqwest's proxy settings. Do not silently bypass the user's proxy.
    if ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
        .iter()
        .any(|name| env::var_os(name).is_some_and(|value| !value.is_empty()))
    {
        return Err("Bedrock requires a direct connection. The desktop proxy is enabled.".into());
    }
    let region = Region::new(region.to_owned());
    let builder = Config::builder()
        .behavior_version_latest()
        .region(region.clone());
    let builder = match auth {
        Auth::ApiKey => {
            let key = env::var("AWS_BEARER_TOKEN_BEDROCK")
                .ok()
                .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic()))
                .ok_or("Set AWS_BEARER_TOKEN_BEDROCK before starting LLM Wiki.")?;
            builder.bearer_token(Token::new(key, None))
        }
        Auth::Iam => match env::var("AWS_PROFILE") {
            Ok(name) if !name.trim().is_empty() && name.trim() == name => {
                let profile = ProfileFileCredentialsProvider::builder()
                    .profile_name(name)
                    .build();
                builder.credentials_provider(profile)
            }
            Err(env::VarError::NotPresent) => {
                let id = env::var("AWS_ACCESS_KEY_ID").unwrap_or_default();
                let secret = env::var("AWS_SECRET_ACCESS_KEY").unwrap_or_default();
                let token = env::var("AWS_SESSION_TOKEN").unwrap_or_default();
                if id.is_empty() != secret.is_empty()
                    || (id.starts_with("ASIA") && token.trim().is_empty())
                    || (id.is_empty() && !token.is_empty())
                {
                    return Err("Incomplete AWS environment credentials. Check the access key, secret and session token.".into());
                }
                let chain = DefaultCredentialsChain::builder()
                    .region(region)
                    .build()
                    .await;
                builder.credentials_provider(chain)
            }
            _ => return Err("Invalid AWS_PROFILE. Select a named profile or unset it.".into()),
        },
    };
    Ok(Client::from_conf(builder.build()))
}

fn finish(reason: StopReason) -> Result<String, String> {
    match reason {
        StopReason::EndTurn | StopReason::StopSequence | StopReason::MaxTokens => {
            Ok(reason.as_str().to_string())
        }
        _ => Err(format!(
            "Bedrock stopped without a usable answer ({reason})."
        )),
    }
}

fn send(events: &Channel<Event>, event: Event) -> Result<(), String> {
    events
        .send(event)
        .map_err(|_| "Bedrock channel closed.".into())
}

// Nova Lite sometimes puts private thinking at the start of its text channel.
// Hold leading blocks and split tags only until the visible answer begins.
struct Answer {
    pending: Option<String>,
    stripped: bool,
}

impl Answer {
    fn new(model: &str) -> Self {
        Self {
            pending: model.ends_with("amazon.nova-lite-v1:0").then(String::new),
            stripped: false,
        }
    }

    fn push(&mut self, text: String, last: bool) -> Result<String, String> {
        let Some(buffer) = &mut self.pending else {
            return Ok(text);
        };
        buffer.push_str(&text);
        while buffer.trim_start().starts_with("<thinking>") {
            let Some(end) = buffer.find("</thinking>") else {
                if last {
                    return Err("Incomplete Nova thinking block.".into());
                }
                return Ok(String::new());
            };
            buffer.drain(..end + "</thinking>".len());
            self.stripped = true;
        }
        if !last && "<thinking>".starts_with(buffer.trim_start()) {
            return Ok(String::new());
        }
        let answer = self.pending.take().unwrap_or_default();
        Ok(if self.stripped {
            answer.trim_start().to_owned()
        } else {
            answer
        })
    }
}

const REQUEST_ERROR: &str = "Bedrock request failed. Check your AWS credentials, model access, source region and inference profile.";

async fn converse(request: Request, events: &Channel<Event>) -> Result<String, String> {
    let mut answer = Answer::new(&request.model);
    let (system, messages) = conversation(request.messages)?;
    let system = (!system.is_empty()).then_some(system);
    let inference = InferenceConfiguration::builder()
        .set_temperature(request.temperature)
        .set_top_p(request.top_p)
        .set_max_tokens(request.max_tokens)
        .set_stop_sequences(request.stop)
        .build();
    let client = client(&request.region, request.auth).await?;
    if !request.streaming {
        let reply = client
            .converse()
            .model_id(request.model)
            .set_messages(Some(messages))
            .set_system(system)
            .inference_config(inference)
            .send()
            .await
            .map_err(|_| REQUEST_ERROR)?;
        let reason = finish(reply.stop_reason)?;
        let Some(ConverseOutput::Message(message)) = reply.output else {
            return Err("Bedrock returned no message.".into());
        };
        if message.role != ConversationRole::Assistant {
            return Err("Bedrock returned an invalid message role.".into());
        }
        let mut text = String::new();
        for block in message.content {
            match block {
                ContentBlock::Text(chunk) => text.push_str(&chunk),
                ContentBlock::ReasoningContent(_) => {}
                _ => return Err("Unsupported Bedrock response content.".into()),
            }
        }
        let text = answer.push(text, true)?;
        if text.trim().is_empty() {
            return Err("Bedrock returned no answer text.".into());
        }
        send(events, Event::Text { text })?;
        return Ok(reason);
    }

    let mut response = client
        .converse_stream()
        .model_id(request.model)
        .set_messages(Some(messages))
        .set_system(system)
        .inference_config(inference)
        .send()
        .await
        .map_err(|_| REQUEST_ERROR)?;
    let mut started = false;
    let mut has_text = false;
    let mut reason = None;
    let mut metadata = false;
    let mut block = None;
    let mut next_index = 0;
    while let Some(event) = response
        .stream
        .recv()
        .await
        .map_err(|_| "Bedrock stream interrupted.")?
    {
        match event {
            ConverseStreamOutput::MessageStart(start)
                if !started && start.role == ConversationRole::Assistant =>
            {
                started = true;
            }
            ConverseStreamOutput::ContentBlockDelta(part) if started && reason.is_none() => {
                if part.content_block_index != next_index {
                    return Err("Bedrock stream changed blocks unexpectedly.".into());
                }
                block = Some(next_index);
                match part.delta {
                    Some(ContentBlockDelta::Text(text)) => {
                        let text = answer.push(text, false)?;
                        if text.is_empty() {
                            continue;
                        }
                        has_text |= !text.trim().is_empty();
                        send(events, Event::Text { text })?;
                    }
                    Some(ContentBlockDelta::ReasoningContent(_)) => {}
                    _ => return Err("Unsupported Bedrock stream content.".into()),
                }
            }
            ConverseStreamOutput::ContentBlockStop(end)
                if block == Some(end.content_block_index) =>
            {
                block = None;
                next_index += 1;
            }
            ConverseStreamOutput::MessageStop(stop)
                if started && reason.is_none() && block.is_none() =>
            {
                reason = Some(finish(stop.stop_reason)?);
                let text = answer.push(String::new(), true)?;
                if !text.is_empty() {
                    has_text |= !text.trim().is_empty();
                    send(events, Event::Text { text })?;
                }
            }
            ConverseStreamOutput::Metadata(event)
                if reason.is_some() && !metadata && event.usage.is_some() =>
            {
                metadata = true
            }
            _ => return Err("Unexpected Bedrock stream event.".into()),
        }
    }
    reason
        .filter(|_| has_text && metadata)
        .ok_or_else(|| "Incomplete or empty Bedrock stream.".into())
}

#[tauri::command]
pub async fn bedrock_converse(
    request: Request,
    events: Channel<Event>,
    registry: State<'_, AgentCancellationRegistry>,
) -> Result<(), String> {
    validate(&request)?;
    let token = registry.start("bedrock", &request.id, "converse");
    send(&events, Event::Ready)?;
    let timeout = Duration::from_secs(request.timeout_minutes * 60);
    let reason = tokio::select! {
        _ = token.cancelled() => return Err("Bedrock request cancelled.".into()),
        result = tokio::time::timeout(timeout, converse(request, &events)) => {
            result.map_err(|_| "Bedrock request timed out.")??
        },
    };
    send(&events, Event::Done { reason })
}

#[tauri::command]
pub fn bedrock_cancel(id: String, registry: State<'_, AgentCancellationRegistry>) {
    registry.cancel("bedrock", &id, Some("converse"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn fixture() -> Value {
        json!({
            "id": "fixture", "auth": "api-key", "region": "us-east-1",
            "model": "us.amazon.nova-lite-v1:0", "streaming": false, "timeoutMinutes": 1,
            "messages": [
                {"role": "system", "content": [{"type":"text", "text":"Answer briefly."}]},
                {"role": "user", "content": [{"type":"text", "text":"Reply only PONG."}]}
            ],
            "maxTokens": 128
        })
    }

    #[test]
    fn rejects_credential_or_endpoint_overrides_and_bad_routes() {
        for key in ["apiKey", "endpoint", "profile", "customHeaders", "tools"] {
            let mut value = fixture();
            value[key] = json!("fixture");
            assert!(serde_json::from_value::<Request>(value).is_err());
        }
        for region in [
            "",
            "us-east-1.example.org",
            "us-east-",
            "us-east-1/other",
            "a-b-c",
        ] {
            let mut value = fixture();
            value["region"] = json!(region);
            assert!(validate(&serde_json::from_value(value).unwrap()).is_err());
        }
        for id in ["", " ", ".", ".."] {
            let mut value = fixture();
            value["model"] = json!(id);
            assert!(validate(&serde_json::from_value(value).unwrap()).is_err());
        }
    }

    #[test]
    fn preserves_ordered_history_and_user_images() {
        let mut value = fixture();
        let turns = value["messages"].as_array_mut().unwrap();
        turns.push(json!({"role":"assistant", "content":[{"type":"text","text":"PONG"}]}));
        turns.push(json!({"role":"user", "content":[
            {"type":"image", "mediaType":"image/png", "dataBase64":"AQID"},
            {"type":"text", "text":"Describe the image."}
        ]}));
        let request: Request = serde_json::from_value(value).unwrap();
        let (system, turns) = conversation(request.messages).unwrap();
        assert_eq!(
            system,
            vec![SystemContentBlock::Text("Answer briefly.".into())]
        );
        assert_eq!(turns.len(), 3);
        assert_eq!(turns[1].role, ConversationRole::Assistant);
        assert!(matches!(&turns[2].content[0], ContentBlock::Image(image)
            if matches!(&image.source, Some(ImageSource::Bytes(blob)) if blob.as_ref() == [1,2,3])));
        assert_eq!(
            turns[2].content[1],
            ContentBlock::Text("Describe the image.".into())
        );
    }

    #[test]
    fn rejects_misplaced_system_turns_and_malformed_content() {
        for role in ["system", "tool", "developer"] {
            let mut request: Request = serde_json::from_value(fixture()).unwrap();
            request.messages.push(Turn {
                role: role.into(),
                content: vec![Block::Text { text: "bad".into() }],
            });
            assert!(conversation(request.messages).is_err());
        }
        assert!(image("image/tiff", "AQID").is_err());
        assert!(image("image/png", "not-base64").is_err());
        assert!(finish(StopReason::GuardrailIntervened).is_err());
        assert!(finish(StopReason::ToolUse).is_err());
        assert_eq!(finish(StopReason::MaxTokens).unwrap(), "max_tokens");
    }

    #[test]
    fn keeps_private_nova_blocks_out_of_streamed_and_buffered_answers() {
        let raw = "<thinking>one</thinking>\n<thinking>two</thinking> PONG <thinking>literal";
        for split in 0..=raw.len() {
            let mut answer = Answer::new("us.amazon.nova-lite-v1:0");
            let mut visible = answer.push(raw[..split].into(), false).unwrap();
            visible += &answer.push(raw[split..].into(), true).unwrap();
            assert_eq!(visible, "PONG <thinking>literal");
        }
        let mut answer = Answer::new("amazon.nova-lite-v1:0");
        assert!(answer.push("<thinking>unfinished".into(), true).is_err());
        let mut answer = Answer::new("amazon.nova-lite-v1:0");
        assert_eq!(answer.push("<".into(), true).unwrap(), "<");
    }

    #[tokio::test]
    #[ignore = "Sends two billable Nova Lite requests. Set LLM_WIKI_BEDROCK_AUTH to api-key or iam."]
    async fn live_desktop_converse() {
        use std::sync::{Arc, Mutex};
        use tauri::ipc::InvokeResponseBody;
        let auth = env::var("LLM_WIKI_BEDROCK_AUTH").unwrap();
        for streaming in [false, true] {
            let mut value = fixture();
            value["auth"] = json!(auth);
            value["streaming"] = json!(streaming);
            // Match the Settings functional test, including the token budget.
            value["messages"][0]["content"][0]["text"] = json!(
                "You are a deterministic API test. Do not explain. Output only the requested token."
            );
            value["messages"][1]["content"][0]["text"] =
                json!("Output exactly this token and nothing else: LLM_WIKI_TEST_OK");
            value["maxTokens"] = json!(512);
            value["temperature"] = json!(0.0);
            let request: Request = serde_json::from_value(value).unwrap();
            validate(&request).unwrap();
            let output = Arc::new(Mutex::new(String::new()));
            let capture = output.clone();
            let events = Channel::new(move |body| {
                if let InvokeResponseBody::Json(raw) = body {
                    let event: Value = serde_json::from_str(&raw).unwrap();
                    assert_eq!(event["type"], "text");
                    if event["type"] == "text" {
                        capture
                            .lock()
                            .unwrap()
                            .push_str(event["text"].as_str().unwrap());
                    }
                }
                Ok(())
            });
            let reason = converse(request, &events).await.unwrap();
            assert_eq!(reason, "end_turn");
            assert!(output.lock().unwrap().trim().contains("LLM_WIKI_TEST_OK"));
        }
    }
}
