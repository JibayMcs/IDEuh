//! Conversation détaillée d'un agent, lue dans un journal `stream-json` de Claude Code.

use serde_json::Value;

use super::describe_tool;
use crate::assistants::chat::{Chat, ChatEntry, clip};

/// Range une ligne du journal dans la conversation ; `false` : pas une ligne de Claude.
pub(super) fn read(v: &Value, chat: &mut Chat) -> bool {
    let content = || v["message"]["content"].as_array().into_iter().flatten();
    match (v["type"].as_str().unwrap_or(""), v["subtype"].as_str()) {
        ("system", Some("init")) => {
            chat.push(ChatEntry::new("start", v["model"].as_str().unwrap_or_default().into()));
        }
        ("assistant", _) => {
            for item in content() {
                match item["type"].as_str() {
                    Some("text") => {
                        let t = item["text"].as_str().unwrap_or("").trim();
                        if !t.is_empty() {
                            chat.push(ChatEntry::new("assistant", clip(t)));
                        }
                    }
                    Some("tool_use") => chat.push_call(
                        item["id"].as_str(),
                        ChatEntry {
                            tool: item["name"].as_str().map(str::to_string),
                            input: serde_json::to_string_pretty(&item["input"]).ok().map(|s| clip(&s)),
                            ..ChatEntry::new("tool", describe_tool(item).unwrap_or_default())
                        },
                    ),
                    _ => {}
                }
            }
        }
        ("user", _) => {
            for item in content().filter(|i| i["type"] == "tool_result") {
                if let Some(id) = item["tool_use_id"].as_str() {
                    let output = clip(tool_output(&item["content"]).trim());
                    chat.answer_call(id, output, item["is_error"].as_bool() == Some(true));
                }
            }
        }
        ("result", _) => {
            let failed = v["is_error"].as_bool() == Some(true);
            let mut text = v["result"].as_str().map(clip).unwrap_or_default();
            // Le message final répète d'ordinaire la dernière réponse : pas deux fois.
            if chat.last_message() == Some(text.trim()) {
                text.clear();
            }
            chat.push(ChatEntry {
                output: Some(format!("{} échange(s)", v["num_turns"].as_u64().unwrap_or(0))),
                cost_usd: v["total_cost_usd"].as_f64(),
                failed,
                ..ChatEntry::new(if failed { "error" } else { "result" }, text)
            });
        }
        _ => return false,
    }
    true
}

/// Texte du résultat d'un outil (chaîne, ou liste de blocs de texte).
pub(crate) fn tool_output(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|i| i["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(chat: &mut Chat, line: &str) -> bool {
        read(&serde_json::from_str(line).unwrap(), chat)
    }

    #[test]
    fn chat_pairs_tools_with_results() {
        let mut log = Chat::default();
        for line in [
            r#"{"type":"system","subtype":"init","model":"claude-haiku"}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":""},{"type":"text","text":"Je regarde."},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.txt\nb.txt"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t2","name":"Read","input":{"file_path":"/x/c.rs"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","is_error":true,"content":[{"type":"text","text":"introuvable"}]}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Bilan."}]}}"#,
            r#"{"type":"result","is_error":false,"result":"Bilan.","num_turns":3,"total_cost_usd":0.05}"#,
        ] {
            assert!(feed(&mut log, line), "{line}");
        }
        let chat = log.select(100, 0);
        let kinds: Vec<&str> = chat.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["start", "assistant", "tool", "tool", "assistant", "result"]);
        assert_eq!(chat[0].text, "claude-haiku");
        assert_eq!(chat[2].tool.as_deref(), Some("Bash"));
        assert!(chat[2].input.as_deref().unwrap().contains("\"ls\""));
        assert_eq!(chat[2].output.as_deref(), Some("a.txt\nb.txt"));
        assert!(!chat[2].failed);
        assert_eq!((chat[3].output.as_deref(), chat[3].failed), (Some("introuvable"), true));
        assert_eq!(chat[5].text, "", "réponse finale déjà affichée");
        assert_eq!(chat[5].output.as_deref(), Some("3 échange(s)"));
        assert_eq!(chat[5].cost_usd, Some(0.05));
        assert_eq!(log.select(2, 0).len(), 2);
        // Fin du fil seulement : rangs conservés.
        let tail = log.select(100, 1);
        assert_eq!(tail.first().map(|e| e.seq), Some(1));
        assert_eq!(tail.len(), chat.len() - 1);
    }

    #[test]
    fn result_joins_its_call_later() {
        let mut log = Chat::default();
        feed(
            &mut log,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
        );
        assert_eq!(log.select(100, 0)[0].output, None);
        feed(
            &mut log,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.txt"}]}}"#,
        );
        let chat = log.select(100, 0);
        assert_eq!((chat.len(), chat[0].output.as_deref()), (1, Some("a.txt")));
    }

    #[test]
    fn leaves_other_lines() {
        let mut log = Chat::default();
        assert!(!feed(&mut log, r#"{"type":"turn.completed","usage":{}}"#));
        assert!(!feed(&mut log, r#"{"type":"system","subtype":"autre"}"#));
        assert!(log.select(100, 0).is_empty());
    }
}
