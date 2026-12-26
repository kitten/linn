---
name: linn-setup
description: Help a user set up linn for cross-session memory, update an existing linn prompt, or diagnose why a coding agent cannot find linn or load its instructions. Use for setup requests only.
---

# Set up linn

Configure the harness the user asked about. The skill is only for setup. The short prompt below is what future sessions need.

## Find the active environment

1. Identify the harness from the user's request and the current session. In an editor or wrapper, identify the underlying agent. If ambiguous, ask which agent to configure. Configure only requested harnesses.
2. Run `linn --version` in the agent's execution environment. If it fails, check command resolution and `PATH` there. Identify the OS and account the agent uses, including in WSL, containers and remote sessions. If linn is missing, offer the matching binary from [GitHub Releases](https://github.com/kitten/linn/releases/latest). On macOS and Linux, also offer `brew install kitten/tap/linn` if the user uses Homebrew. For native Windows, follow the steps below. Respect the user's package manager. Only install software when authorized. Recheck the version.
3. Use personal instructions across projects unless the user requests project scope. For one project, check which repository instructions the harness loads, such as a root `AGENTS.md` for Cursor CLI. Explain when a change would affect teammates.

### Native Windows installation

1. Check **Settings → System → About → System type** on the Windows machine running the agent. Choose the release ZIP ending in `-windows-x86_64.zip` for x64 or `-windows-arm64.zip` for ARM64. For an agent running inside WSL, use the matching Linux archive instead.
2. In PowerShell, run `Get-FileHash -Algorithm SHA256 -LiteralPath $zip` with `$zip` set to the downloaded ZIP path. Compare the hash with the entry for that exact filename in the same release's `SHA256SUMS`, ignoring letter case. Stop if the entry is missing or the hash differs.
3. Extract the ZIP and find `linn.exe` inside the versioned folder. Place it in a user-owned directory already on the agent's `PATH`, or use `$env:LOCALAPPDATA\Programs\linn` and add that directory to the account's **User variables → Path**. Preserve existing entries. Restart the terminal or editor that launches the agent after changing `Path`.
4. In the agent's PowerShell session, run `Get-Command linn -All` and `linn --version`. Confirm the intended executable resolves first and reports the expected version. If another copy or alias takes precedence, report the conflict before replacing anything.

## Locate the instructions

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

- Check active configuration overrides such as `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, `PI_CODING_AGENT_DIR` and XDG paths where supported. Prefer the harness's own instruction listing when available. For unlisted harnesses or version differences, check current official documentation for always-loaded instructions. Avoid guessing paths.
- Check existing instructions, imports and symlinks before writing. Codex prefers a nonempty global `AGENTS.override.md`. OpenCode falls back to `~/.claude/CLAUDE.md` when its global `AGENTS.md` is absent. Creating that file can hide existing guidance. Devin CLI can also read Claude's instructions. Antigravity and Gemini CLI can share `~/.gemini/GEMINI.md`.
- Preserve existing scope. If a file is shared with another agent, managed by a dotfiles repository, or read-only, identify the source and explain the impact before changing it. If the target is a UI setting or outside your access, give the user the exact location and prompt to paste.

## Apply the prompt once

For a setup request, append just the following paragraph to the active instructions, separated by a blank line. Create a file only if needed. Preserve unrelated text, frontmatter and user customizations. If equivalent guidance already loads, leave it alone. If asked to update it, edit only the existing linn passage. For diagnosis or advice only, report your findings without editing.

```text
Use linn for cross-session memory. Identify the question from supplied material; before further research, search its specific behavior, decision or constraint (`linn search`). Avoid product-only queries and issue numbers. Read relevant results (`linn show`); search again as questions arise. Stop when sufficiently supported; verify time-sensitive claims against current primary sources. Consult `linn <command> --help` as needed. Save useful findings, insights and explanations across repositories, with context and sources (`linn add`). Correct outdated memories. Do not use linn as a task journal or changelog. Keep plans/tasks elsewhere and enduring docs in-repo. No need to mention linn.
```

## Decide whether to change memory settings

Mention the option to disable competing memory when it is active. Only change it when requested. Check the installed version and effective settings first. Respect managed policy and the requested scope. If the only switch affects all projects, explain that before applying it to a project-specific request. For a UI-only step, give the exact action to the user. Never delete notes or databases as part of setup.

## Turn off built-in memory

This is optional. Keep the instruction file that contains the linn prompt. You can stop automatic recall and note-taking without deleting your old notes, clearing chat history or turning off context management.

For file-based settings, merge the keys into the existing sections of the active user configuration. Preserve unrelated settings. Start a new session after editing.

### Claude Code

Open `/memory` and switch **Auto memory** off. Reopen the menu to check it. The equivalent user setting in `~/.claude/settings.json` is:

```json
{
  "autoMemoryEnabled": false
}
```

For a process launched by a wrapper, `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` is another option. Keep `CLAUDE.md` enabled. [Claude Code memory settings](https://code.claude.com/docs/en/memory#enable-or-disable-auto-memory)

### Codex

For the local Codex host, set these keys in `~/.codex/config.toml` (or `$CODEX_HOME/config.toml`):

```toml
[features]
memories = false
external_agent_memory_import = false

[memories]
generate_memories = false
use_memories = false
```

The feature switch disables local memories. The other keys turn off imports from other agents, generation and recall explicitly. In the desktop app, check **Settings → Personalization → Enable Codex memories** on the selected machine. `/memories` changes only the current chat. [Codex memory controls](https://developers.openai.com/codex/memories/) · [Configuration schema](https://github.com/openai/codex/blob/main/codex-rs/core/config.schema.json)

### Gemini CLI

Set the following in `~/.gemini/settings.json` and check for a workspace override in `.gemini/settings.json`:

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

Open **Memories → gear → Don't use** (formerly **Off**). Reopen the menu to verify. Earlier versions put the control under **Kiro Agent: Memory**. **Use but don't create** still recalls notes, and switching off sync alone leaves local memory active. [Kiro memory levels](https://kiro.dev/docs/memory/)

### Other harnesses

- **Antigravity** — Keep the global rules containing the linn prompt. [`/learn`](https://antigravity.google/docs/commands/learn/) saves guidance on request. On older Antigravity IDE versions with a **Knowledge** switch, turn it off if enabled.
- **Grok Agents Window / Cursor** — Check the installed version's memory settings. For [cloud automations](https://docs.grok.com/build/agents-window/cloud-agent/automations), disable Memories in the individual automation's tool configuration. Terminal settings do not cover those runs.
- **Devin CLI and Devin Local** — Check the active client and any imported rules. [Legacy Cascade memories](https://docs.devin.ai/windsurf/plugins/cascade/memories) are separate from personal rules. Keep the rules that load linn.
- **Amp, Auggie, Factory Droid, OpenCode and Pi** — Check for an enabled memory extension, plugin, hook or MCP server. If one supplies cross-session notes, use its own controls. Leave unrelated tools and session compaction enabled.

For these other harnesses, there is no single verified off switch here. Check the installed version's documentation before changing settings.

## Verify

If changing memory, verify the effective settings in a new session where possible. Distinguish disabled recall, disabled creation, and any unverified controls. Do not infer that memory is off from an empty notebook or a missing menu.

Read back the changed passage and check for duplicate instructions. Report the harness, scope, file or setting, and the version you actually observed. Avoid test writes to the notebook. To check that the instructions load, use a fresh session and ask:

> What do your instructions say about cross-session memory? Run `linn --version` to check that you can use it.

If you cannot start a fresh session, give the user this check and say that instruction loading is unverified. Running the binary alone only confirms command availability.
