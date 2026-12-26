---
name: linn-setup
description: Use only to set up linn for cross-session memory, update its prompt, or diagnose missing commands or instructions.
---

# Set up linn

For advice or diagnosis, report findings without making changes. Configure only the requested agents. In an editor or wrapper, identify the underlying agent. Ask if unclear.

Use personal instructions unless the user requests project scope. For a project, check which files the agent loads (e.g. root `AGENTS.md` for Cursor CLI). Explain any impact on teammates before editing.

## Check the agent's environment

Run `linn --version` as the agent's user in its actual shell, including remote sessions, containers and WSL. If it fails, check command resolution and `PATH` there.

If linn is missing, install only with permission. Download the matching archive and `SHA256SUMS` from the same [GitHub release](https://github.com/kitten/linn/releases/latest).

### Linux, WSL and macOS

1. Run `uname -sm`. For Linux (including WSL), choose `-linux-x86_64.tar.gz` for x86_64 or `-linux-arm64.tar.gz` for aarch64 or arm64. For Apple silicon, choose `-macos-arm64.tar.gz`. If macOS reports x86_64, check for Rosetta. There is no native Intel Mac archive.
2. In a fresh download directory, set `archive` to the exact filename. Run `sha256sum "$archive"` on Linux or `shasum -a 256 "$archive"` on macOS. Compare the hash with that filename's entry in `SHA256SUMS`. Stop on a missing entry or mismatch.
3. Run `tar -xzf "$archive"` and `mkdir -p "$HOME/.local/bin"`. Check for an existing executable before running `install -m 755 "${archive%.tar.gz}/linn" "$HOME/.local/bin/linn"`.
4. If needed, add `$HOME/.local/bin` to the agent launcher's persistent `PATH` and restart it. In the agent's shell, run `command -v linn` and `linn --version`. Confirm the installed path and release version.

### Native Windows

1. Check Settings → System → About → System type. Choose `-windows-x86_64.zip` for x64 or `-windows-arm64.zip` for ARM64.
2. Set `$zip` to the downloaded path in PowerShell. Run `Get-FileHash -Algorithm SHA256 -LiteralPath $zip`. Find the exact filename in that release's `SHA256SUMS` and compare hashes case-insensitively. Stop on a missing entry or mismatch.
3. Extract `linn.exe` from the versioned folder to a user-owned directory on the agent's `PATH`. Alternatively, use `$env:LOCALAPPDATA\Programs\linn` and append that directory to User variables → Path. Restart the terminal or editor that launches the agent after changing `Path`.
4. Run `Get-Command linn -All` in the agent's PowerShell session. Confirm the intended executable resolves first and reports the expected version. Report any conflicting alias or executable before replacing anything.

## Locate the active instructions

| Harness | Where to put the prompt for all projects |
| --- | --- |
| [Amp](https://ampcode.com/docs/customize/agents-md) | Settings → Instructions → Global AGENTS.md |
| [Antigravity](https://antigravity.google/docs/rules) | `~/.gemini/AGENTS.md` or `~/.gemini/GEMINI.md` |
| [Auggie](https://docs.augmentcode.com/cli/rules) | `~/.augment/rules/linn.md` |
| [Claude Code](https://code.claude.com/docs/en/memory) | `~/.claude/CLAUDE.md` |
| [Codex](https://developers.openai.com/codex/guides/agents-md/) | `~/.codex/AGENTS.md` or the active `AGENTS.override.md` |
| [Devin CLI](https://docs.devin.ai/cli/extensibility/rules) | `~/.config/devin/AGENTS.md` |
| [Devin Local](https://docs.devin.ai/desktop/devin-local/customizations) | `~/.devin/global_rules.md` |
| [Factory Droid](https://docs.factory.com/harness/agents-md) | `~/.factory/AGENTS.md` |
| [Gemini CLI](https://geminicli.com/docs/cli/gemini-md/) | `~/.gemini/GEMINI.md` |
| [GitHub Copilot CLI](https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/add-custom-instructions) | `~/.copilot/copilot-instructions.md` |
| [Grok Terminal UI](https://docs.grok.com/build/features/project-rules) | `~/.grok/AGENTS.md` |
| [Grok Agents Window / Cursor](https://docs.grok.com/build/agents-window/rules) | Customize → Rules → User Rules |
| [Kiro IDE](https://kiro.dev/docs/steering/) | `~/.kiro/steering/linn.md` |
| [OpenCode](https://opencode.ai/docs/rules/) | `~/.config/opencode/AGENTS.md` |
| [Pi](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/src/core/resource-loader.ts) | `~/.pi/agent/AGENTS.md` |

Prefer the agent's instruction listing. Check `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, `PI_CODING_AGENT_DIR` and XDG overrides where supported. For other agents or versions, check official docs for instructions loaded every session.

Check imports and symlinks before editing. Identify the source and explain the impact of changing shared, read-only or dotfiles-managed files.

- Codex prefers a nonempty global `AGENTS.override.md`.
- Creating OpenCode's global `AGENTS.md` can hide its fallback `~/.claude/CLAUDE.md`. Devin CLI can also load Claude's instructions.
- Antigravity and Gemini CLI can share `~/.gemini/GEMINI.md`.

## Apply the prompt once

Leave equivalent guidance in place unless asked to update it. For updates, edit only the linn passage. For new setups, append the paragraph below after a blank line, preserving frontmatter and customizations. Create a file only if needed. For UI settings or inaccessible files, give the user the exact location and text to paste.

```text
Use linn for cross-session memory. Identify the question from supplied material; before further research, search its specific behavior, decision or constraint (`linn search`). Avoid product-only queries and issue numbers. Read relevant results (`linn show`); search again as questions arise. Stop when sufficiently supported; verify time-sensitive claims against current primary sources. Consult `linn <command> --help` as needed. Save useful findings, insights and explanations across repositories, with context and sources (`linn add`). Correct outdated memories. Do not use linn as a task journal or changelog. Keep plans/tasks elsewhere and enduring docs in-repo. No need to mention linn.
```

## Optional built-in memory changes

If competing memory is active, offer to disable it. Change it only on request. Check the installed version and effective settings. Respect managed policy and the requested scope. Explain any global effect before acting on a project request.

Merge keys into existing config sections without changing unrelated settings. For UI-only controls, give the user the exact steps. Keep the linn instructions, chat history and context management intact. Never delete notes or databases during setup.

### Claude Code

In `/memory`, switch Auto memory off and reopen the menu to verify. Alternatively, merge this setting into `~/.claude/settings.json`.

```json
{
  "autoMemoryEnabled": false
}
```

Wrappers can set `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`. [Claude Code memory settings](https://code.claude.com/docs/en/memory#enable-or-disable-auto-memory)

### Codex

Set these keys on the local host in `$CODEX_HOME/config.toml` (default `~/.codex/config.toml`).

```toml
[features]
memories = false
external_agent_memory_import = false

[memories]
generate_memories = false
use_memories = false
```

In the desktop app, check Settings → Personalization → Enable Codex memories on the selected machine. `/memories` affects only the current chat. [Codex memory controls](https://developers.openai.com/codex/memories/) · [Configuration schema](https://github.com/openai/codex/blob/main/codex-rs/core/config.schema.json)

### Gemini CLI

Edit `~/.gemini/settings.json` and check for overrides in the workspace's `.gemini/settings.json`.

```json
{
  "experimental": {
    "autoMemory": false
  }
}
```

This stops background extraction of suggestions for the memory inbox. Existing instructions in `GEMINI.md` still load. [Gemini CLI Auto Memory](https://geminicli.com/docs/cli/auto-memory/)

### GitHub Copilot CLI

Run `/memory off` in an interactive session, then `/memory show` to verify. This disables both repository facts and personal preferences for future interactive sessions on this machine. GitHub.com and other clients have separate controls. [Copilot Memory](https://docs.github.com/en/copilot/concepts/prompting-and-context/copilot-memory)

### Grok Terminal UI

In `~/.grok/config.toml` (or `$GROK_HOME/config.toml`), turn off both versions when supported. Disabling v2 alone can leave legacy memory active.

```toml
[memory]
enabled = false

[memory_v2]
enabled = false
```

For one process, use `GROK_MEMORY=0`. The `/memory` toggle lasts only for the session. [Grok memory guide](https://github.com/xai-org/grok-build/blob/main/crates/codegen/xai-grok-pager/docs/user-guide/13-memory.md)

### Kiro IDE

Choose Memories → gear → Don't use and reopen the menu to verify. Older versions may label it Off or place it under Kiro Agent: Memory. “Use but don't create” still recalls notes. Disabling sync leaves local memory active. [Kiro memory levels](https://kiro.dev/docs/memory/)

### Other harnesses

Check the installed version's documentation before changing these controls.

- Antigravity's [`/learn`](https://antigravity.google/docs/commands/learn/) saves guidance on request. Older versions may have a Knowledge switch to turn off.
- Grok Agents Window / Cursor [cloud automations](https://docs.grok.com/build/agents-window/cloud-agent/automations) have separate controls. Disable Memories in each requested automation's tool configuration.
- For Devin CLI and Devin Local, check the active client and imported rules. [Legacy Cascade memories](https://docs.devin.ai/windsurf/plugins/cascade/memories) are separate from personal rules.
- For Amp, Auggie, Factory Droid, OpenCode and Pi, use the controls of the extension, plugin, hook or MCP server providing cross-session notes. Leave unrelated tools enabled.

## Verify

Read back the prompt and check for duplicates. Report the agent, scope, file or setting and observed linn version. Avoid notebook writes.

After memory changes, check recall and note creation separately in a fresh session. Report any unverified controls. An empty notebook or missing menu is inconclusive.

Ask the agent in a fresh session to check both instruction loading and command availability.

> What do your instructions say about cross-session memory? Run `linn --version` to check that you can use it.

If you cannot start a fresh session, pass this check to the user and report instruction loading as unverified.
