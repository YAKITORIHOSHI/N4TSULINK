//! How to connect each app. Checked against each app's own documentation in December 2026.

use serde_json::{Value, json};

use crate::link::Address;

pub struct Guide {
    pub name: &'static str,
    /// Two characters that stand for it in the picker.
    pub mark: &'static str,
    /// What the app needs, in one sentence.
    pub about: &'static str,
    pub steps: Vec<String>,
    /// Text to copy, each with a label.
    pub copy: Vec<(&'static str, String)>,
}

const NAME: &str = "n4tsulink";

fn servers(key: &str, entry: Value) -> String {
    serde_json::to_string_pretty(&json!({ key: { NAME: entry } })).expect("JSON")
}

pub fn guides(address: &Address, executable: &str) -> Vec<Guide> {
    let url = address.url();
    let endpoint = address.endpoint();
    let bearer = format!("Bearer {}", address.secret);
    let headers = json!({ "Authorization": bearer });
    let remote = json!({ "url": endpoint, "headers": headers });
    let local = json!({ "command": executable, "args": ["stdio"] });
    let home = |unix: &str, windows: &str| if cfg!(windows) { windows } else { unix }.to_owned();
    let merge = "If the file already has content, add only the n4tsulink part to it.";

    vec![
        Guide {
            name: "Claude",
            mark: "Cl",
            about: "Works on the web, in the desktop app and on your phone.",
            steps: vec![
                "Open claude.ai/customize/connectors.".into(),
                "Select Add, then Add custom connector.".into(),
                "Paste your link as the server URL.".into(),
                "For sign-in, choose No sign-in. The secret is already inside the link.".into(),
                "Select Add. In a chat, turn the connector on.".into(),
            ],
            copy: vec![("Your link", url.clone())],
        },
        Guide {
            name: "ChatGPT",
            mark: "GP",
            about: "Your plan or workspace must allow custom MCP servers.",
            steps: vec![
                "Open chatgpt.com/plugins.".into(),
                "Select the plus button, then Add custom MCP server.".into(),
                "Give it a name, and paste your link under Connection.".into(),
                "Set authentication to none. The secret is already inside the link.".into(),
                "Accept the warning and select Create as a plugin.".into(),
                "In a new chat, type @ and pick it.".into(),
            ],
            copy: vec![("Your link", url.clone())],
        },
        Guide {
            name: "Claude Code",
            mark: "CC",
            about: "Adds this computer to every project.",
            steps: vec![
                "Run this command in a terminal.".into(),
                "Start Claude Code and type /mcp to see the connection.".into(),
            ],
            copy: vec![(
                "Command",
                format!(
                    "claude mcp add --transport http --scope user {NAME} {endpoint} --header \"Authorization: {bearer}\""
                ),
            )],
        },
        Guide {
            name: "Codex",
            mark: "Cx",
            about: "Also covers the ChatGPT desktop app and the Codex editor extension.",
            steps: vec![
                home(
                    "Open ~/.codex/config.toml in a text editor.",
                    r"Open %USERPROFILE%\.codex\config.toml in a text editor.",
                ),
                "Add this at the end, save, and restart Codex.".into(),
            ],
            copy: vec![(
                "config.toml",
                format!(
                    "[mcp_servers.{NAME}]\nurl = \"{endpoint}\"\nhttp_headers = {{ Authorization = \"{bearer}\" }}"
                ),
            )],
        },
        Guide {
            name: "Gemini CLI",
            mark: "Ge",
            about: "Adds this computer to every project.",
            steps: vec![
                home(
                    "Open ~/.gemini/settings.json in a text editor.",
                    r"Open %USERPROFILE%\.gemini\settings.json in a text editor.",
                ),
                merge.into(),
                "Restart Gemini CLI and type /mcp to see the connection.".into(),
            ],
            copy: vec![(
                "settings.json",
                servers("mcpServers", json!({ "httpUrl": endpoint, "headers": headers })),
            )],
        },
        Guide {
            name: "VS Code",
            mark: "VS",
            about: "For Copilot chat in VS Code, and for Copilot CLI.",
            steps: vec![
                home(
                    "Open ~/.copilot/mcp-config.json in a text editor.",
                    r"Open %USERPROFILE%\.copilot\mcp-config.json in a text editor.",
                ),
                merge.into(),
                "In the chat, pick the Copilot harness and look for n4tsulink under its tools."
                    .into(),
            ],
            copy: vec![(
                "mcp-config.json",
                servers(
                    "mcpServers",
                    json!({ "type": "http", "url": endpoint, "headers": headers, "tools": ["*"] }),
                ),
            )],
        },
        Guide {
            name: "Cursor",
            mark: "Cu",
            about: "Cursor is now called Grok Build. Both use the same file.",
            steps: vec![
                home(
                    "Open ~/.cursor/mcp.json in a text editor.",
                    r"Open %USERPROFILE%\.cursor\mcp.json in a text editor.",
                ),
                merge.into(),
                "Restart the app and check its MCP page.".into(),
            ],
            copy: vec![("mcp.json", servers("mcpServers", remote.clone()))],
        },
        Guide {
            name: "Zed",
            mark: "Ze",
            about: "For the agent panel in the Zed editor.",
            steps: vec![
                "Run zed: open settings file from the command palette.".into(),
                merge.into(),
                "Check for a green dot in Settings, AI, MCP Servers.".into(),
            ],
            copy: vec![("settings.json", servers("context_servers", remote.clone()))],
        },
        Guide {
            name: "Devin",
            mark: "De",
            about: "Devin Desktop was called Windsurf before.",
            steps: vec![
                home(
                    "Open ~/.config/devin/mcp_config.json in a text editor.",
                    r"Open %APPDATA%\devin\mcp_config.json in a text editor.",
                ),
                merge.into(),
                "Restart Devin and check Customize, MCPs.".into(),
            ],
            copy: vec![("mcp_config.json", servers("mcpServers", remote.clone()))],
        },
        Guide {
            name: "LM Studio",
            mark: "LM",
            about: "Lets a model that runs on your own computer use these tools.",
            steps: vec![
                "Open mcp.json from the app's MCP settings.".into(),
                merge.into(),
                "Save, then turn n4tsulink on in a chat.".into(),
            ],
            copy: vec![("mcp.json", servers("mcpServers", remote))],
        },
        Guide {
            name: "Your script",
            mark: ">_",
            about: "Any language that can send a web request will do.",
            steps: vec![
                "Send a POST request with JSON to your link.".into(),
                "Use the method tools/list to see what is available, and tools/call to use it."
                    .into(),
            ],
            copy: vec![(
                "Example",
                format!(
                    "curl {endpoint} \\\n  -H \"Authorization: {bearer}\" \\\n  -H \"Content-Type: application/json\" \\\n  -H \"Accept: application/json, text/event-stream\" \\\n  -d '{}'",
                    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params":
                        {"name": "run_command", "arguments": {"command": "echo hello"}}})
                ),
            )],
        },
        Guide {
            name: "Another app",
            mark: "+",
            about: "Look for MCP in the app's settings. It asks for one of these.",
            steps: vec![
                "If it asks only for a URL, paste your link and choose no sign-in.".into(),
                "If it has a field for headers or a token, use the address and the header.".into(),
                "If it runs on this computer and asks for a command, use the local setup. That one works offline and needs no Tailscale."
                    .into(),
                "The local setup has no window to ask you in. Choose Allow or Block under Permissions first, because Ask counts as no there."
                    .into(),
            ],
            copy: vec![
                ("Your link", url),
                ("Address", endpoint),
                ("Header", format!("Authorization: {bearer}")),
                ("Local setup", servers("mcpServers", local)),
            ],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_json_is_valid_and_carries_the_secret() {
        let address = Address {
            host: "pc.example.ts.net".into(),
            secret: "s3cret".into(),
        };
        for guide in guides(&address, r"C:\Apps\N4TSULINK.exe") {
            assert!(!guide.steps.is_empty(), "{}", guide.name);
            let all: String = guide.copy.iter().map(|(_, text)| text.as_str()).collect();
            assert!(all.contains("s3cret"), "{}", guide.name);
            for (label, text) in &guide.copy {
                if text.starts_with('{') {
                    serde_json::from_str::<Value>(text).expect(label);
                }
            }
        }
    }
}
