//! Only a description the user submits goes to Ollama. Build a name filter from
//! the answer here so a model cannot choose a folder, command or search scope.
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Debug, PartialEq)]
pub(super) enum Error {
    Connection,
    NoModel,
    InvalidFilter,
}

pub(super) fn agent(seconds: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(2)))
        .timeout_global(Some(Duration::from_secs(seconds)))
        .build().into()
}

pub(super) fn read(response: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Value, Error> {
    let response = response.map_err(|_| Error::Connection)?;
    if !response.status().is_success() { return Err(Error::Connection); }
    let bytes = response.into_body().into_with_config().limit(2 * 1024 * 1024).read_to_vec().map_err(|_| Error::Connection)?;
    serde_json::from_slice(&bytes).map_err(|_| Error::Connection)
}

pub(super) fn local(model: &Value) -> bool {
    model.get("remote_host").is_none() && model.get("remote_model").is_none()
}

pub(super) fn names(tags: &Value) -> Result<Vec<String>, Error> {
    let mut names: Vec<_> = tags["models"].as_array().ok_or(Error::Connection)?.iter()
        .filter(|m| local(m)).filter_map(|m| m["name"].as_str())
        .filter(|s| !s.is_empty() && s.len() <= 160 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-/:".contains(&b)))
        .filter(|s| {
            let name = s.to_ascii_lowercase();
            !name.ends_with("-cloud") && !name.ends_with(":cloud")
        })
        .map(str::to_owned).collect();
    names.sort();
    names.dedup();
    if names.is_empty() { Err(Error::NoModel) } else { Ok(names) }
}

pub(super) fn models() -> Result<Vec<String>, Error> {
    names(&read(agent(5).get("http://127.0.0.1:11434/api/tags").call())?)
}

const INSTRUCTIONS: &str = r#"Translate a file search into a literal filename substring and file extensions without dots. Only filename and file type are supported.
Preserve the user's spelling and language. Use an empty name for a type alone, an empty extensions array for a name alone.
Decide whether all constraints are supported before translating. Never guess other search criteria.
"PDFs with invoice in the name" means {"supported":true,"name":"invoice","extensions":["pdf"]}.
"Find pictures from last week" and "files containing the text budget" both require unsupported filters.
For contents, dates, sizes or other unsupported conditions, return {"supported":false,"name":"","extensions":[]}."#;

fn request(model: &str, description: &str) -> Value {
    json!({
        "model": model, "stream": false, "think": false,
        "options": {"temperature": 0, "num_predict": 160},
        "messages": [
            {"role":"system","content":INSTRUCTIONS},
            {"role":"user","content":description}
        ],
        "format": {
            "type":"object", "additionalProperties":false, "required":["supported","name","extensions"],
            "properties":{"supported":{"type":"boolean"},"name":{"type":"string"},"extensions":{"type":"array","items":{"type":"string"}}}
        }
    })
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    supported: bool,
    name: String,
    extensions: Vec<String>,
}

fn filter(text: &str) -> Option<String> {
    let Filter { supported: true, name, extensions } = serde_json::from_str(text).ok()? else { return None };
    if name.len() > 256 || name.contains([':', '/', '\\', '*', '?', '"', '<', '>', '|', ';']) || name.chars().any(char::is_control)
        || extensions.len() > 24 { return None; }
    let name = name.trim();
    if name.is_empty() && extensions.is_empty() { return None; }
    // A glob keeps this a name search even in folders where Windows Search would
    // otherwise interpret the words as a query about the contents of files.
    let mut query = if name.is_empty() { "*".to_string() } else { format!("*{name}*") };
    let mut exts = Vec::new();
    for ext in extensions {
        let ext = ext.trim_start_matches('.').to_ascii_lowercase();
        if ext.is_empty() || ext.len() > 16 || !ext.bytes().all(|b| b.is_ascii_alphanumeric()) { return None; }
        if !exts.contains(&ext) { exts.push(ext); }
    }
    if !exts.is_empty() {
        query.push_str(" ext:");
        query.push_str(&exts.join(","));
    }
    Some(query)
}

fn local_chat(info: &Value) -> bool {
    local(info) && info["capabilities"].as_array().is_some_and(|c| c.iter().any(|v| v == "completion"))
}

pub(super) fn suggest(model: &str, description: &str) -> Result<String, Error> {
    // A cloud model can have a local alias. Check the model before sending the description.
    let info = read(agent(8).post("http://127.0.0.1:11434/api/show")
        .header("Content-Type", "application/json").send(json!({"model":model}).to_string()))?;
    if !local_chat(&info) { return Err(Error::NoModel); }
    let reply = read(agent(60).post("http://127.0.0.1:11434/api/chat")
        .header("Content-Type", "application/json").send(request(model, description).to_string()))?;
    reply["message"]["content"].as_str().and_then(filter).ok_or(Error::InvalidFilter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_alias_must_still_point_to_a_local_chat_model_when_the_user_submits() {
        assert!(local_chat(&json!({"capabilities":["completion","tools"]})));
        assert!(!local_chat(&json!({"capabilities":["embedding"]})));
        assert!(!local_chat(&json!({"capabilities":["completion"],"remote_host":"https://example.org"})));
        assert!(!local_chat(&json!({})));
    }

    #[test]
    fn the_suggestion_uses_the_same_filter_as_a_typed_search() {
        let q = filter(r#"{"supported":true,"name":"invoice","extensions":[".PDF","docx","pdf"]}"#).unwrap();
        assert_eq!(q, "*invoice* ext:pdf,docx");
        let matcher = rf_win::search::Matcher::new(&q);
        assert!(matcher.is_match("my invoice 42.PDF"));
        assert!(!matcher.is_match("invoice 42.png"));
        assert!(!matcher.is_match("summary.pdf"));
        assert_eq!(filter(r#"{"supported":true,"name":"çizim","extensions":[]}"#).as_deref(), Some("*çizim*"));
        assert_eq!(filter(r#"{"supported":true,"name":"","extensions":["jpg"]}"#).as_deref(), Some("* ext:jpg"));
    }

    #[test]
    fn the_model_cannot_add_search_operators_or_choose_a_folder() {
        for invalid in [
            "not JSON", r#"{"supported":false,"name":"report","extensions":["pdf"]}"#,
            r#"{"supported":true,"name":"","extensions":[]}"#, r#"{"supported":true,"name":"*","extensions":[]}"#,
            r#"{"supported":true,"name":"red;blue","extensions":[]}"#,
            r#"{"supported":true,"name":"report ext:exe","extensions":[]}"#, r#"{"supported":true,"name":"x","extensions":["pdf,exe"]}"#,
            r#"{"supported":true,"name":"x","extensions":[],"root":"C:\\"}"#, r#"{"supported":true,"name":"../photo","extensions":[]}"#,
        ] {
            assert_eq!(filter(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn the_picker_leaves_out_cloud_models_and_remote_aliases() {
        let tags = json!({"models":[{"name":"local:3b"},{"name":"large:cloud"},{"name":"large:70b-cloud"},
            {"name":"alias","remote_host":"https://example.org"},{"name":"other","remote_model":"large"}]});
        assert_eq!(names(&tags).unwrap(), ["local:3b"]);
        assert_eq!(names(&json!({"models":[]})), Err(Error::NoModel));
        assert_eq!(agent(5).config().max_redirects(), 0);
    }
}
