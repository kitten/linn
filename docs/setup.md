# Set up linn for your agent

[Install linn](../README.md#agent-setup) where your agent runs. For a remote workspace or container, check `linn --version` inside that environment.

## Where to put the prompt

Find your harness below and append the [linn prompt](#linn-prompt) once. These are the default personal settings. Use the active profile if you changed your configuration directory.

| Harness | Where to put the prompt for all projects | Optional memory settings |
| --- | --- | --- |
| [Amp](https://ampcode.com/docs/customize/agents-md) | Settings → Instructions → Global AGENTS.md | [What to check](#other-harnesses) |
| [Antigravity](https://antigravity.google/docs/rules) | `~/.gemini/AGENTS.md` or `~/.gemini/GEMINI.md` | [What to check](#other-harnesses) |
| [Auggie](https://docs.augmentcode.com/cli/rules) | `~/.augment/rules/linn.md` | [What to check](#other-harnesses) |
| [Claude Code](https://code.claude.com/docs/en/memory) | `~/.claude/CLAUDE.md` | [Turn off](#claude-code) |
| [Codex](https://developers.openai.com/codex/guides/agents-md/) | `~/.codex/AGENTS.md` or the active `AGENTS.override.md` | [Turn off](#codex) |
| [Devin CLI](https://docs.devin.ai/cli/extensibility/rules) | `~/.config/devin/AGENTS.md` | [What to check](#other-harnesses) |
| [Devin Local](https://docs.devin.ai/desktop/devin-local/customizations) | `~/.devin/global_rules.md` | [What to check](#other-harnesses) |
| [Factory Droid](https://docs.factory.com/harness/agents-md) | `~/.factory/AGENTS.md` | [What to check](#other-harnesses) |
| [Gemini CLI](https://geminicli.com/docs/cli/gemini-md/) | `~/.gemini/GEMINI.md` | [Turn off](#gemini-cli) |
| [GitHub Copilot CLI](https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/add-custom-instructions) | `~/.copilot/copilot-instructions.md` | [Turn off](#github-copilot-cli) |
| [Grok Terminal UI](https://docs.grok.com/build/features/project-rules) | `~/.grok/AGENTS.md` | [Turn off](#grok-terminal-ui) |
| [Grok Agents Window / Cursor](https://docs.grok.com/build/agents-window/rules) | Customize → Rules → User Rules | [What to check](#other-harnesses) |
| [Kiro IDE](https://kiro.dev/docs/steering/) | `~/.kiro/steering/linn.md` | [Turn off](#kiro-ide) |
| [OpenCode](https://opencode.ai/docs/rules/) | `~/.config/opencode/AGENTS.md` | [What to check](#other-harnesses) |
| [Pi](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/src/core/resource-loader.ts) | `~/.pi/agent/AGENTS.md` | [What to check](#other-harnesses) |

<details>
<summary>Custom paths and shared instruction files</summary>

- Claude Code uses `CLAUDE_CONFIG_DIR`, Codex uses `CODEX_HOME`, Grok uses `GROK_HOME` and Pi uses `PI_CODING_AGENT_DIR` when set. Codex prefers a nonempty global `AGENTS.override.md` over `AGENTS.md`.
- OpenCode reads `~/.claude/CLAUDE.md` if it has no global `AGENTS.md`. Creating the latter can hide your Claude instructions. Devin CLI can also load Claude's file.
- Antigravity and Gemini CLI can share `~/.gemini/GEMINI.md`. If several harnesses load the same file, one copy of the prompt is enough.
- For one project, use a repository instruction file your harness reads, such as `AGENTS.md` in the project root for Cursor CLI. Committing it also gives the instructions to teammates.

</details>

## Linn prompt

> Use linn for cross-session memory. Identify the question from supplied material; before further research, search its specific behavior, decision or constraint (`linn search`). Avoid product-only queries and issue numbers. Read relevant results (`linn show`); search again as questions arise. Stop when sufficiently supported; verify time-sensitive claims against current primary sources. Consult `linn <command> --help` as needed. Save useful findings, insights and explanations across repositories, with context and sources (`linn add`). Correct outdated memories. Do not use linn as a task journal or changelog. Keep plans/tasks elsewhere and enduring docs in-repo. No need to mention linn.

## Check your setup

Start a new session and ask:

> What do your instructions say about cross-session memory? Run `linn --version` to check that you can use it.

The agent should mention linn and report its version. If it misses the instructions, check the active profile and any overrides. If the command fails, check the agent's `PATH` and whether it runs under another account.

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
