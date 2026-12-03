use super::super::registry::{block_on, no_arguments, parse, to_value, Tier, Tool};
use crate::modules::mailcatcher::{self, Backend, RunState};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Start,
    Stop,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlArgs {
    action: Action,
    backend: Option<Backend>,
    smtp_port: Option<u16>,
    http_port: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionsArgs {
    start_with_app: Option<bool>,
    keep_running: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UninstallArgs {
    #[serde(default)]
    delete_mail: bool,
}

fn control_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["start", "stop"] },
            "backend": {
                "type": "string",
                "enum": ["native", "docker"],
                "description": "Start only: `native` runs DevsPro's built-in Mailpit (install it first with mailcatcher_install), `docker` runs it in a container. Default: the one last used."
            },
            "smtp_port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "Start only: SMTP port apps send mail to (default: the last used, 1025 unless changed)." },
            "http_port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "Start only: web UI port (default: the last used, 8025 unless changed)." }
        },
        "required": ["action"],
        "additionalProperties": false
    })
}

fn options_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "start_with_app": { "type": "boolean", "description": "Start the mail catcher whenever DevsPro starts." },
            "keep_running": { "type": "boolean", "description": "Leave it running when DevsPro quits." }
        },
        "additionalProperties": false
    })
}

fn uninstall_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "delete_mail": { "type": "boolean", "description": "Also delete the mail the built-in Mailpit caught (default false: kept)." }
        },
        "additionalProperties": false
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "mailcatcher_status",
            title: "Mail catcher status",
            description: "State of DevsPro's Mail Catcher (Mailpit): off, running (DevsPro's own, built-in or \
                          Docker), external (a Mailpit DevsPro didn't start) or conflict (another program holds \
                          a port); its SMTP and web UI ports and URL, whether the built-in binary is installed, \
                          whether a container exists, and the start-with-app / keep-running settings. Call this \
                          before the other mailcatcher tools.",
            module: "mailcatcher",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| mailcatcher::mailcatcher_status(app.clone()).and_then(to_value),
        },
        Tool {
            name: "mailcatcher_control",
            title: "Start or stop the mail catcher",
            description: "Starts the Mail Catcher (Mailpit) on the given backend and ports, or stops it, and \
                          returns the new status. Start fails if a port is taken (status says by what) or if \
                          the `native` backend isn't installed (mailcatcher_install). Stop only stops a \
                          Mailpit DevsPro started; an external one is refused. Starting on different ports or \
                          backend stops DevsPro's running one first.",
            module: "mailcatcher",
            tier: Tier::Write,
            input_schema: control_schema,
            handler: |app, args| {
                let a: ControlArgs = parse(args)?;
                match a.action {
                    Action::Start => {
                        let now = mailcatcher::mailcatcher_status(app.clone())?;
                        mailcatcher::mailcatcher_start(
                            app.clone(),
                            a.backend.unwrap_or(now.backend),
                            a.smtp_port.unwrap_or(now.smtp_port),
                            a.http_port.unwrap_or(now.http_port),
                        )
                    }
                    Action::Stop => {
                        if a.backend.is_some() || a.smtp_port.is_some() || a.http_port.is_some() {
                            return Err("backend, smtp_port and http_port only apply to start".to_string());
                        }
                        mailcatcher::mailcatcher_stop(app.clone())
                    }
                }
                .and_then(to_value)
            },
        },
        Tool {
            name: "mailcatcher_set_options",
            title: "Change mail catcher settings",
            description: "Sets whether the Mail Catcher starts with DevsPro and whether it keeps running after \
                          DevsPro quits. Anything left out keeps its current value. Returns the new status.",
            module: "mailcatcher",
            tier: Tier::Write,
            input_schema: options_schema,
            handler: |app, args| {
                let a: OptionsArgs = parse(args)?;
                let now = mailcatcher::mailcatcher_status(app.clone())?;
                mailcatcher::mailcatcher_set_options(
                    app.clone(),
                    a.start_with_app.unwrap_or(now.start_with_app),
                    a.keep_running.unwrap_or(now.keep_running),
                )
                .and_then(to_value)
            },
        },
        Tool {
            name: "mailcatcher_install",
            title: "Install the built-in Mailpit",
            description: "Downloads the pinned Mailpit release from GitHub into DevsPro's data folder (checksum \
                          verified; no admin rights needed) so the `native` backend can run without Docker. \
                          Doesn't start it: use mailcatcher_control afterwards. Returns the new status.",
            module: "mailcatcher",
            tier: Tier::Write,
            input_schema: no_arguments,
            handler: |app, _args| block_on(mailcatcher::mailcatcher_install(app.clone())).and_then(to_value),
        },
        Tool {
            name: "mailcatcher_uninstall",
            title: "Uninstall the built-in Mailpit",
            description: "Stops DevsPro's built-in Mailpit if it is running, deletes the downloaded binary (and, \
                          with delete_mail, the mail it caught), and turns start-with-app and keep-running off. \
                          The Docker container, if any, is untouched (see mailcatcher_remove_container).",
            module: "mailcatcher",
            tier: Tier::Destructive,
            input_schema: uninstall_schema,
            handler: |app, args| {
                let a: UninstallArgs = parse(args)?;
                mailcatcher::mailcatcher_uninstall(app.clone(), a.delete_mail).and_then(to_value)
            },
        },
        Tool {
            name: "mailcatcher_remove_container",
            title: "Remove the mail catcher container",
            description: "Stops and deletes DevsPro's Mailpit Docker container together with the mail stored in \
                          it. The built-in binary is untouched. Returns the new status.",
            module: "mailcatcher",
            tier: Tier::Destructive,
            input_schema: no_arguments,
            handler: |app, _args| mailcatcher::mailcatcher_remove_container(app.clone()).and_then(to_value),
        },
        Tool {
            name: "mailcatcher_list_messages",
            title: "List caught mail",
            description: "Lists the emails the Mail Catcher (Mailpit) caught, newest first: id, from, to, cc, \
                          subject, date, a short text snippet, attachment count and read/unread. Use it to check \
                          that a local app sent a mail (signup, password reset, notification). `search` takes \
                          Mailpit's search syntax, e.g. `to:alice@example.com subject:welcome`, \
                          `from:noreply@app.test`, `is:unread`, `has:attachment`, or plain words matched anywhere. \
                          Then call mailcatcher_get_message with an id for the body and its links. Fails with a \
                          hint if the Mail Catcher isn't running (start it with mailcatcher_control).",
            module: "mailcatcher",
            tier: Tier::Read,
            input_schema: list_schema,
            handler: |app, args| {
                let a: ListArgs = parse(args)?;
                let port = mailpit_port(app)?;
                let limit = a.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
                let start = a.start.unwrap_or(0);
                let search = a.search.as_deref().map(str::trim).filter(|q| !q.is_empty());
                let (path, mut query) = match search {
                    Some(q) => ("/api/v1/search", vec![("query", q.to_string())]),
                    None => ("/api/v1/messages", Vec::new()),
                };
                query.push(("start", start.to_string()));
                query.push(("limit", limit.to_string()));
                let body = mailpit_get(port, path, &query)?;
                summarize_list(&body, search.is_some())
            },
        },
        Tool {
            name: "mailcatcher_get_message",
            title: "Read a caught email",
            description: "One email the Mail Catcher caught, by id from mailcatcher_list_messages (or `latest` for \
                          the newest): from, to, cc, reply-to, subject, date, the plain-text body (the HTML body \
                          converted to text when there is no plain-text part; long bodies are cut and say so), \
                          every link found in the text and HTML bodies (verification, password reset, magic login \
                          links), and attachment names, types and sizes (not their content). Mailpit marks the \
                          message as read when it is fetched.",
            module: "mailcatcher",
            tier: Tier::Read,
            input_schema: get_schema,
            handler: |app, args| {
                let a: GetArgs = parse(args)?;
                let id = a.id.trim();
                if !valid_id(id) {
                    return Err(format!("`{id}` is not a Mailpit message id; take one from mailcatcher_list_messages"));
                }
                let port = mailpit_port(app)?;
                let body = mailpit_get(port, &format!("/api/v1/message/{id}"), &[])?;
                summarize_message(&body)
            },
        },
    ]
}

// --- Reading mail through Mailpit's own API (v1) ----------------------------

const DEFAULT_LIMIT: u32 = 20;
const MAX_LIMIT: u32 = 100;
/// The most body text one call returns, in characters.
const BODY_CAP: usize = 50_000;
/// The most links one call returns.
const LINK_CAP: usize = 200;
const HTTP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    search: Option<String>,
    limit: Option<u32>,
    start: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetArgs {
    id: String,
}

fn list_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "search": {
                "type": "string",
                "description": "Mailpit search, e.g. `to:alice@example.com subject:welcome`, `from:noreply@app.test is:unread`, `has:attachment`, or plain words. Leave out to list everything."
            },
            "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "description": "How many messages to return (default 20, at most 100)." },
            "start": { "type": "integer", "minimum": 0, "description": "How many of the newest messages to skip, for paging (default 0)." }
        },
        "additionalProperties": false
    })
}

fn get_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": { "type": "string", "description": "The message's id from mailcatcher_list_messages, or `latest` for the newest message." }
        },
        "required": ["id"],
        "additionalProperties": false
    })
}

/// The HTTP port of a Mailpit we can read: DevsPro's own, or an external one
/// the status already confirmed is a Mailpit (on the configured web port, so
/// it is where the user's apps send mail; reading it is what its web UI does).
fn mailpit_port(app: &tauri::AppHandle) -> Result<u16, String> {
    let status = mailcatcher::mailcatcher_status(app.clone())?;
    match status.state {
        RunState::Running | RunState::External => Ok(status.http_port),
        RunState::Off => Err("The Mail Catcher isn't running, so there is no mail to read. Start it with \
                              mailcatcher_control (action: start), then have the app send the mail again: \
                              mail sent while it was off was not caught."
            .to_string()),
        RunState::Conflict => Err(format!(
            "The Mail Catcher can't be read: {} Free the port, or start Mailpit on other ports with mailcatcher_control.",
            status.conflict.unwrap_or_else(|| "another program holds its port.".to_string())
        )),
    }
}

/// GET a Mailpit API path on localhost and parse the JSON reply.
fn mailpit_get(port: u16, path: &str, query: &[(&str, String)]) -> Result<Value, String> {
    let base = format!("http://127.0.0.1:{port}{path}");
    let url = if query.is_empty() {
        reqwest::Url::parse(&base)
    } else {
        reqwest::Url::parse_with_params(&base, query)
    }
    .map_err(|e| format!("bad Mailpit URL: {e}"))?;
    block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .no_proxy()
            .build()
            .map_err(|e| e.to_string())?;
        let response = client
            .get(url)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| format!("could not reach Mailpit on port {port}: {e}"))?;
        let status = response.status();
        let text = response.text().await.map_err(|e| format!("could not read Mailpit's reply: {e}"))?;
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err("Mailpit has no such message (it may have been deleted); list the messages again.".to_string());
        }
        if !status.is_success() {
            return Err(format!("Mailpit answered {status}: {}", cut_chars(text.trim(), 500).0));
        }
        serde_json::from_str(&text).map_err(|e| format!("Mailpit sent something that isn't JSON: {e}"))
    })
}

/// Mailpit ids are short UUID-like strings (or `latest`); anything else could
/// change the request path.
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `Name <address>`, or whichever of the two is there.
fn address(v: &Value) -> Option<String> {
    let addr = str_field(v, "Address").trim();
    let name = str_field(v, "Name").trim();
    match (name.is_empty(), addr.is_empty()) {
        (true, true) => None,
        (true, false) => Some(addr.to_string()),
        (false, true) => Some(name.to_string()),
        (false, false) => Some(format!("{name} <{addr}>")),
    }
}

fn addresses(v: &Value) -> Vec<String> {
    v.as_array().map(|list| list.iter().filter_map(address).collect()).unwrap_or_default()
}

fn str_field<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Mailpit's `/api/v1/messages` or `/api/v1/search` reply, trimmed to what an
/// agent needs to pick a message.
fn summarize_list(body: &Value, searched: bool) -> Result<Value, String> {
    let messages = body.get("messages").and_then(Value::as_array).ok_or("Mailpit's reply has no message list")?;
    let summaries: Vec<Value> = messages
        .iter()
        .map(|m| {
            json!({
                "id": str_field(m, "ID"),
                "from": m.get("From").and_then(address),
                "to": addresses(&m["To"]),
                "cc": addresses(&m["Cc"]),
                "subject": str_field(m, "Subject"),
                "date": str_field(m, "Created"),
                "snippet": str_field(m, "Snippet"),
                "attachments": m.get("Attachments").and_then(Value::as_u64).unwrap_or(0),
                "read": m.get("Read").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect();
    let mut out = json!({
        "total": body.get("total").and_then(Value::as_u64),
        "unread": body.get("unread").and_then(Value::as_u64),
        "start": body.get("start").and_then(Value::as_u64).unwrap_or(0),
        "returned": summaries.len(),
        "messages": summaries,
    });
    if searched {
        out["matching"] = json!(body.get("messages_count").and_then(Value::as_u64));
    }
    Ok(out)
}

fn attachments(v: &Value) -> Vec<Value> {
    v.as_array()
        .map(|list| {
            list.iter()
                .map(|a| {
                    json!({
                        "file_name": str_field(a, "FileName"),
                        "content_type": str_field(a, "ContentType"),
                        "size": a.get("Size").and_then(Value::as_u64).unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Mailpit's `/api/v1/message/{ID}` reply as headers, a capped text body, the
/// links in it, and attachment metadata.
fn summarize_message(m: &Value) -> Result<Value, String> {
    if !m.is_object() {
        return Err("Mailpit's reply isn't a message".to_string());
    }
    let text = str_field(m, "Text");
    let html = str_field(m, "HTML");
    let (body, body_format) = if !text.trim().is_empty() {
        (text.to_string(), "text")
    } else if !html.trim().is_empty() {
        (html_to_text(html), "html_converted_to_text")
    } else {
        (String::new(), "none")
    };
    let full_chars = body.chars().count();
    let (body, truncated) = cut_chars(&body, BODY_CAP);
    let mut links = extract_links(html);
    for link in extract_links(text) {
        if !links.contains(&link) {
            links.push(link);
        }
    }
    let links_truncated = links.len() > LINK_CAP;
    links.truncate(LINK_CAP);
    let mut out = json!({
        "id": str_field(m, "ID"),
        "message_id": str_field(m, "MessageID"),
        "from": m.get("From").and_then(address),
        "to": addresses(&m["To"]),
        "cc": addresses(&m["Cc"]),
        "bcc": addresses(&m["Bcc"]),
        "reply_to": addresses(&m["ReplyTo"]),
        "return_path": str_field(m, "ReturnPath"),
        "subject": str_field(m, "Subject"),
        "date": str_field(m, "Date"),
        "size": m.get("Size").and_then(Value::as_u64),
        "tags": m.get("Tags").cloned().unwrap_or(json!([])),
        "has_text_body": !text.trim().is_empty(),
        "has_html_body": !html.trim().is_empty(),
        "body_format": body_format,
        "body": body,
        "body_truncated": truncated,
        "links": links,
        "attachments": attachments(&m["Attachments"]),
        "inline_parts": attachments(&m["Inline"]),
    });
    if truncated {
        out["body_note"] = json!(format!(
            "The body is {full_chars} characters; only the first {BODY_CAP} are shown. The links list covers the whole message."
        ));
    }
    if links_truncated {
        out["links_note"] = json!(format!("Only the first {LINK_CAP} links are listed."));
    }
    Ok(out)
}

/// The first `max` characters of `s`, and whether anything was cut.
fn cut_chars(s: &str, max: usize) -> (String, bool) {
    match s.char_indices().nth(max) {
        Some((i, _)) => (s[..i].to_string(), true),
        None => (s.to_string(), false),
    }
}

/// The handful of entities mail templates use, so links and text read right.
fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let decoded = rest.find(';').filter(|&e| e <= 10).and_then(|e| {
            let name = &rest[1..e];
            let c = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => {
                    let num = name.strip_prefix('#')?;
                    let code = match num.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok(),
                        None => num.parse().ok(),
                    };
                    code.and_then(char::from_u32)
                }
            };
            c.map(|c| (c, e))
        });
        match decoded {
            Some((c, e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// A readable text version of an HTML body: head, scripts and styles dropped,
/// block ends as line breaks, tags removed, entities decoded, blank runs collapsed.
fn html_to_text(html: &str) -> String {
    // ASCII lowercasing keeps byte offsets, so indexes into `lower` fit `html`.
    let lower = html.to_ascii_lowercase();
    let mut raw = String::with_capacity(html.len());
    let mut i = 0;
    while i < html.len() {
        let Some(off) = html[i..].find('<') else {
            raw.push_str(&html[i..]);
            break;
        };
        raw.push_str(&html[i..i + off]);
        let tag_start = i + off;
        let Some(close) = html[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + close + 1;
        let tag = &lower[tag_start + 1..tag_end - 1];
        let name: String = tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        if !tag.starts_with('/') && matches!(name.as_str(), "script" | "style" | "head") {
            let end_tag = format!("</{name}");
            i = match lower[tag_end..].find(&end_tag) {
                Some(e) => {
                    let after = tag_end + e;
                    html[after..].find('>').map_or(html.len(), |g| after + g + 1)
                }
                None => html.len(),
            };
            continue;
        }
        match name.as_str() {
            "br" | "p" | "div" | "tr" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "table" | "hr" => {
                raw.push('\n')
            }
            "td" | "th" => raw.push(' '),
            _ => {}
        }
        i = tag_end;
    }
    let decoded = decode_entities(&raw);
    let mut out = String::with_capacity(decoded.len());
    let mut blank_run = 0;
    for line in decoded.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            blank_run += 1;
            if blank_run > 1 || out.is_empty() {
                continue;
            }
        } else {
            blank_run = 0;
        }
        out.push_str(&line);
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// Every http(s) URL in `body` (text or HTML), in order, without duplicates.
/// HTML entities in them (`&amp;` in an href) are decoded.
fn extract_links(body: &str) -> Vec<String> {
    let mut links: Vec<String> = Vec::new();
    let lower = body.to_ascii_lowercase();
    let mut i = 0;
    while i < body.len() {
        let next = [lower[i..].find("http://"), lower[i..].find("https://")].into_iter().flatten().min();
        let Some(off) = next else { break };
        let start = i + off;
        let end = body[start..]
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | '\\'))
            .map_or(body.len(), |e| start + e);
        let decoded = decode_entities(&body[start..end]);
        let link = trim_trailing_punctuation(&decoded);
        let has_host = link.split_once("://").is_some_and(|(_, rest)| !rest.is_empty());
        if has_host && !links.iter().any(|l| l == link) {
            links.push(link.to_string());
        }
        i = end.max(start + 1);
    }
    links
}

/// A URL at the end of a sentence or in brackets, "(see https://x.test/a).",
/// shouldn't keep the punctuation; a `)` stays when the URL opened one.
fn trim_trailing_punctuation(link: &str) -> &str {
    let mut link = link;
    while let Some(last) = link.chars().last() {
        let strip = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | ']' | '}' => true,
            ')' => link.matches('(').count() < link.matches(')').count(),
            _ => false,
        };
        if !strip {
            break;
        }
        link = &link[..link.len() - last.len_utf8()];
    }
    link
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_reply_becomes_compact_summaries() {
        let body = json!({
            "total": 3, "unread": 2, "messages_count": 1, "messages_unread": 1, "start": 0, "tags": [],
            "messages": [{
                "ID": "abc123XYZ", "MessageID": "x@app.test", "Read": false,
                "From": { "Name": "My App", "Address": "noreply@app.test" },
                "To": [{ "Name": "", "Address": "alice@example.com" }],
                "Cc": [], "Bcc": [], "ReplyTo": [],
                "Subject": "Welcome!", "Created": "2026-11-23T10:00:00.000Z",
                "Tags": [], "Size": 1234, "Attachments": 2, "Snippet": "Hi Alice, confirm your email"
            }]
        });
        let out = summarize_list(&body, true).unwrap();
        assert_eq!(out["total"], 3);
        assert_eq!(out["matching"], 1);
        assert_eq!(out["returned"], 1);
        let m = &out["messages"][0];
        assert_eq!(m["id"], "abc123XYZ");
        assert_eq!(m["from"], "My App <noreply@app.test>");
        assert_eq!(m["to"], json!(["alice@example.com"]));
        assert_eq!(m["subject"], "Welcome!");
        assert_eq!(m["date"], "2026-11-23T10:00:00.000Z");
        assert_eq!(m["snippet"], "Hi Alice, confirm your email");
        assert_eq!(m["attachments"], 2);
        assert_eq!(m["read"], false);
        assert!(summarize_list(&json!({}), false).is_err());
        assert!(summarize_list(&body, false).unwrap().get("matching").is_none());
    }

    #[test]
    fn message_reply_prefers_text_and_lists_links_and_attachments() {
        let m = json!({
            "ID": "abc", "MessageID": "x@app.test", "Subject": "Reset your password",
            "From": { "Name": "", "Address": "noreply@app.test" },
            "To": [{ "Name": "Bob", "Address": "bob@example.com" }], "Cc": null, "Bcc": [], "ReplyTo": [],
            "Date": "2026-11-23T10:00:00Z",
            "Text": "Reset here: https://app.test/reset?token=abc&email=bob%40example.com.\n",
            "HTML": "<a href=\"https://app.test/reset?token=abc&amp;email=bob%40example.com\">Reset</a> <a href='https://app.test/help'>Help</a>",
            "Attachments": [{ "PartID": "2", "FileName": "invoice.pdf", "ContentType": "application/pdf", "Size": 2048 }],
            "Inline": [], "Size": 4000, "Tags": []
        });
        let out = summarize_message(&m).unwrap();
        assert_eq!(out["body_format"], "text");
        assert_eq!(out["body_truncated"], false);
        assert_eq!(out["from"], "noreply@app.test");
        assert_eq!(out["to"], json!(["Bob <bob@example.com>"]));
        assert_eq!(out["cc"], json!([]));
        assert_eq!(
            out["links"],
            json!(["https://app.test/reset?token=abc&email=bob%40example.com", "https://app.test/help"])
        );
        assert_eq!(out["attachments"][0]["file_name"], "invoice.pdf");
        assert_eq!(out["attachments"][0]["size"], 2048);
    }

    #[test]
    fn html_only_message_is_converted_to_text() {
        let m = json!({
            "ID": "abc", "Text": "",
            "HTML": "<html><head><style>p{color:red}</style></head><body><p>Hello&nbsp;Alice,</p><p>Click <b>here</b> &amp; go</p><script>x()</script></body></html>"
        });
        let out = summarize_message(&m).unwrap();
        assert_eq!(out["body_format"], "html_converted_to_text");
        // Paragraphs stay apart by one blank line; longer blank runs collapse.
        assert_eq!(out["body"], "Hello Alice,\n\nClick here & go");
    }

    #[test]
    fn long_bodies_are_capped_on_character_boundaries() {
        assert_eq!(cut_chars("héllo", 2), ("hé".to_string(), true));
        assert_eq!(cut_chars("hi", 2), ("hi".to_string(), false));
        let m = json!({ "ID": "a", "Text": "é".repeat(BODY_CAP + 10) });
        let out = summarize_message(&m).unwrap();
        assert_eq!(out["body_truncated"], true);
        assert_eq!(out["body"].as_str().unwrap().chars().count(), BODY_CAP);
        assert!(out["body_note"].as_str().unwrap().contains(&(BODY_CAP + 10).to_string()));
    }

    #[test]
    fn links_are_found_trimmed_and_deduplicated() {
        let text = "See (https://a.test/x_(y)) and https://a.test/v?a=1, then HTTP://B.test/p. Again https://a.test/v?a=1";
        assert_eq!(extract_links(text), vec!["https://a.test/x_(y)", "https://a.test/v?a=1", "HTTP://B.test/p"]);
        assert!(extract_links("no links, just https:// alone").is_empty());
        assert_eq!(decode_entities("a&amp;b&#39;c&#x41;&bogus;"), "a&b'cA&bogus;");
    }

    #[test]
    fn ids_cannot_change_the_path() {
        assert!(valid_id("latest"));
        assert!(valid_id("Q5yJr6vVxZ8mwvM9mUk2Yh"));
        assert!(!valid_id("../info"));
        assert!(!valid_id("a/b"));
        assert!(!valid_id(""));
    }
}
