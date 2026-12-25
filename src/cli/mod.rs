//! @ref LLP 0004#runtime
// Human and JSON responses may be piped to a consumer that exits early.
// Keep the command's own status and diagnostics. Export uses fallible raw I/O.
fn allow_closed_pipe(write: io::Result<()>) -> io::Result<()> {
    match write {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

// Non-interactive diagnostics are best effort. Prompts use checked writes
// so an invisible confirmation cannot proceed.
macro_rules! diagnostic {
    ($($args:tt)*) => {{
        crate::diagnostics::stderr_line(format_args!($($args)*));
    }};
}

macro_rules! outln {
    ($($args:tt)*) => {{
        use std::io::Write as _;
        crate::cli::allow_closed_pipe(writeln!(std::io::stdout().lock(), $($args)*))?
    }};
}
macro_rules! out {
    ($($args:tt)*) => {{
        use std::io::Write as _;
        crate::cli::allow_closed_pipe(write!(std::io::stdout().lock(), $($args)*))?
    }};
}

mod bundle;
mod listing;
mod mesh;
pub mod paths;
mod presentation;
use crate::{
    error::{Error, Result, display_record_id},
    retrieval::lexical::centered,
    storage::Call,
};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use serde_json::json;
use std::{
    io::{self, Read, Seek, SeekFrom},
    path::PathBuf,
};
#[derive(Parser)]
#[command(
    name = "linn",
    version,
    disable_version_flag = true,
    arg(clap::Arg::new("version").short('v').long("version").help("Print version").action(clap::ArgAction::Version)),
    about = "Search private notes and documents. Results are pointers; open a section before relying on it.",
    after_help = "Find and read (follow up as needed):\n  linn search '\"git send\" allowed prefixes'\n  linn show <fetch-id>       open selected text\n  linn show:outline <ref>    another section in that document\n  linn search:more <cursor>  more hits for the same query\n\nSearches cover every repository by default.\nA related topic, a different package or version, or shared words is not an answer.\nNear misses are hints, not results. Stop when you have enough evidence; a miss is OK.\nSave reusable engineering discoveries; see linn add --help.\n\nExit codes: 0 results/success, 1 no results/not current, 2 command error, 3 damaged index."
)]
struct Args {
    #[arg(
        long,
        global = true,
        help_heading = "Global options",
        help = "Override the account's local store file"
    )]
    store: Option<PathBuf>,
    #[arg(
        long,
        global = true,
        help_heading = "Global options",
        help = "Print stable machine-readable JSON"
    )]
    json: bool,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    #[command(
        name = "sync:pair",
        about = "Pair stores using an invitation",
        after_help = "Service relays cannot read your private notes or data: transfers are end-to-end encrypted between your devices.\n\nInvitations authorize merging both entire stores and their meshes, including offline members.\nUse --join with a token, piped stdin, or a terminal prompt. Admission is independent of the optional first sync. Use --sync or --no-sync to choose explicitly."
    )]
    SyncPair(mesh::PairArgs),
    #[command(
        name = "sync:status",
        hide = true,
        about = "Show sync status and optionally check peer connections"
    )]
    SyncStatus {
        #[arg(
            long,
            help = "Check authenticated peer connections (up to ten seconds; no records exchanged)"
        )]
        check: bool,
    },
    #[command(
        name = "sync:revoke",
        hide = true,
        about = "Permanently remove a peer using its full ID"
    )]
    SyncRevoke {
        #[arg(help = "Full peer ID from sync:status")]
        peer: String,
    },
    #[command(
        name = "sync:leave",
        hide = true,
        about = "Stop syncing locally and leave the mesh when the service is available"
    )]
    SyncLeave,
    #[command(
        name = "sync:reset-identity",
        hide = true,
        about = "Reset a copied store's identity; preserve records and deletions"
    )]
    SyncReset,
    #[command(
        name = "daemon:status",
        hide = true,
        about = "Inspect this store's background process"
    )]
    DaemonStatus,
    #[command(
        name = "daemon:stop",
        hide = true,
        about = "Stop this store's background process after pending work"
    )]
    DaemonStop,
    #[command(about = "Export original records as a portable JSONL bundle")]
    Export(bundle::ExportArgs),
    #[command(about = "Merge a trusted Linn bundle, preserving IDs; deletions are permanent")]
    Import {
        #[arg(help = "Bundle file, or - for stdin")]
        file: String,
    },
    #[command(
        about = "Exchange records and deletions with paired stores",
        after_help = "Manage sync:\n  linn sync:pair                  Create or redeem an invitation (-y confirms the notice)\n  linn sync:status [--check]      Show sync status; optionally check connections\n  linn sync:revoke <peer-id>      Permanently remove a peer using its full ID\n  linn sync:leave                 Stop syncing locally and leave the mesh\n  linn sync:reset-identity        Remove a copied store's identity; preserve records and deletions\n\nPeer IDs identify store instances, not machines. Use each command with -h for details.\nEach call runs one sync; sync does not run automatically.\nSet LINN_SYNC_DETAILS=1 to see traversal progress and individual routes.\nCompleted changes are kept if sync is interrupted. Retry with linn sync.\nIf an error asks you to rebuild the index, run linn index:rebuild."
    )]
    Sync,
    #[command(
        about = "List current records, newest first; no search terms needed",
        after_help = "Examples:\n  linn list --kind note --since 7d\n  linn list --author person@example.com\n  linn list --scope\n  linn list --scope owner/repo\n  linn list --expiring-within 30d\n\nLists metadata across repositories. Use show <record> to read a record.\nClosed, superseded, expired and unaccepted records are excluded."
    )]
    List(listing::ListArgs),
    #[command(
        about = "Find sections in notes and documents",
        after_help = r#"Use specific source words; keep identifiers exact.
Add distinguishing context when needed.
"double quotes" keep a phrase or name together. Do not add the repository name.
Searches cover all repositories by default.

Scan headings and excerpts; open a promising result with linn show <fetch-id> before relying on it.
Use linn show:outline <ref> only for another section in that document.
Use linn search:more <cursor> only for more hits on the same query.
Stop when you have enough evidence; otherwise refine the query or accept a miss.
Related pointers and near misses are hints, not results.

Filters:
  path:<glob>        source path; use when the task names a file or directory
                     * stops at /; ** crosses directories
  kind:note|doc      stored notes or imported documents
  under:"heading"    heading path contains the value
  id:<ref>           the record a reference names
  writer:<email>     exact stored writer
  scope:<org/repo>   exact repository scope (case-insensitive)

A reference is a record id, a fetch id, or a unique body-hash prefix of at least
8 hex digits.
Use --json for cards, related pointers, near misses and the next cursor."#
    )]
    Search {
        #[arg(help = "Search terms and optional filters in one argument")]
        query: String,
    },
    #[command(
        name = "search:more",
        about = "Read the next results of the same search"
    )]
    More {
        #[arg(help = "Cursor printed by search")]
        cursor: String,
    },
    #[command(about = "Read original bytes; accepts a record id, fetch id, or unique hash prefix")]
    Show {
        #[arg(help = "Record ID, fetch ID or unique hash prefix")]
        reference: String,
        #[arg(
            long,
            help = "Print the entire referenced span instead of the first 1,500 characters"
        )]
        all: bool,
    },
    #[command(
        name = "show:outline",
        about = "List a document's sections as openable pointers",
        after_help = "Up to 20 entries: document start and top two heading levels. Open with linn show <fetch-id>."
    )]
    Outline {
        #[arg(help = "Record ID, fetch ID or unique hash prefix")]
        reference: String,
    },
    #[command(
        about = "Import a file unchanged as a document, or stdin (-) as a note",
        after_help = r#"Save useful engineering discoveries automatically: one finding, its context and
available sources per note. Save new discoveries, not retrieved knowledge or its
summaries. Write original text, not keyword hints.
Keep tasks elsewhere and enduring documentation in the repository.
Correct notes with --parent <ref> or linn add:close <ref> --reason correct.
Use --stale-after only for known expiry."#
    )]
    Add {
        #[arg(help = "Document path, or - to read a note from stdin")]
        file: PathBuf,
        #[arg(
            long,
            help = "Display label; inferred from the file or note when omitted"
        )]
        label: Option<String>,
        #[arg(long, help = "Omit repository scope from this record")]
        unscoped: bool,
        #[arg(long, help = "Correct an existing record with a new child")]
        parent: Option<String>,
        #[arg(
            long,
            help = "UTC expiry timestamp (e.g. 2027-01-01T00:00:00Z), not a duration"
        )]
        stale_after: Option<String>,
        #[arg(long, help = "Source path for a stdin note; derived for files")]
        source_path: Option<String>,
    },
    #[command(
        name = "add:close",
        about = "Mark a record as no longer current; keep its original contents"
    )]
    Close {
        #[arg(help = "Record ID, fetch ID or unique hash prefix")]
        reference: String,
        #[arg(long,value_parser=["supersede","correct","expire"], help = "Reason the target is no longer current")]
        reason: String,
        #[arg(
            long,
            help = "Existing replacement record reference; does not create a replacement"
        )]
        replacement: Option<String>,
    },
    #[command(
        name = "add:forget",
        about = "Permanently delete a record and retain a deletion marker"
    )]
    Forget {
        #[arg(help = "Record ID, fetch ID or unique hash prefix")]
        reference: String,
        #[arg(
            long,
            help = "Decode the reference as a JSON string for a legacy ID containing NUL"
        )]
        id_json: bool,
    },
    #[command(
        name = "index:check",
        hide = true,
        about = "Verify original bytes, database and index integrity"
    )]
    Check,
    #[command(
        name = "index:rebuild",
        hide = true,
        about = "Rebuild search indexes from the stored original records"
    )]
    Rebuild,
}

async fn enrollment(path: &std::path::Path) -> Result<Option<crate::mesh::pairing::Status>> {
    if !path.exists() {
        return Ok(None);
    }
    let reply = crate::runtime::execute(
        path,
        crate::application::Operation::Mesh(crate::mesh::pairing::Command::Status),
        crate::application::Caller {
            scope: None,
            writer: None,
            diagnostics: Default::default(),
        },
        None,
    )
    .await?;
    match reply.value {
        crate::application::Value::Mesh(crate::mesh::pairing::Output::Status(status)) => {
            Ok(Some(status))
        }
        _ => Err(Error::Invalid("unexpected enrollment response".into())),
    }
}
// Enrollment only changes top-level command discovery, never task-specific help.
fn root_help(raw: &[std::ffi::OsString]) -> bool {
    let mut args = raw.iter().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--store" {
            args.next();
            continue;
        }
        if arg == "--json" || arg.to_str().is_some_and(|s| s.starts_with("--store=")) {
            continue;
        }
        if arg == "--help" || arg == "-h" {
            return true;
        }
        if arg == "help" {
            return args.next().is_none();
        }
        return false;
    }
    true
}

async fn parse_args() -> Result<std::ops::ControlFlow<i32, Args>> {
    let raw: Vec<_> = std::env::args_os().collect();
    let policy = presentation::current();
    let mut command = Args::command().color(clap::ColorChoice::Never);
    if root_help(&raw) {
        command.build();
        command = command.mut_subcommand("help", |help| help.hide(true));
    }
    match command.clone().try_get_matches_from(&raw) {
        Ok(matches) => Ok(std::ops::ControlFlow::Continue(
            Args::from_arg_matches(&matches).expect("validated CLI arguments"),
        )),
        Err(error) => {
            let rendered = if root_help(&raw)
                && matches!(
                    error.kind(),
                    clap::error::ErrorKind::DisplayHelp
                        | clap::error::ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
                        | clap::error::ErrorKind::MissingSubcommand
                ) {
                let mut probe = raw.clone();
                let help_index = (error.kind() == clap::error::ErrorKind::DisplayHelp)
                    .then(|| {
                        probe
                            .iter()
                            .rposition(|a| a == "--help" || a == "-h" || a == "help")
                    })
                    .flatten();
                if help_index.is_none() {
                    probe.push("sync:status".into());
                }
                if let Some(index) = help_index {
                    probe[index] = "sync:status".into();
                }
                if let Ok(args) = Args::try_parse_from(probe) {
                    let enrolled = if let Ok(path) = paths::store_path(args.store) {
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(2),
                            crate::runtime::help_enrollment(&path),
                        )
                        .await
                        {
                            Ok(Ok(enrolled)) => Some(enrolled),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let mut command =
                        command.mut_subcommand("sync:pair", |c| c.hide(enrolled != Some(false)));
                    command.render_help()
                } else {
                    error.render()
                }
            } else {
                error.render()
            };
            let style = if error.use_stderr() {
                policy.err
            } else {
                policy.out
            };
            let mut text = if style.0 {
                rendered.ansi().to_string()
            } else {
                rendered.to_string()
            };
            if !text.ends_with('\n') {
                text.push('\n');
            }
            if error.use_stderr() {
                let _ = io::Write::write_fmt(&mut io::stderr().lock(), format_args!("{text}"));
            } else {
                out!("{text}");
            }
            Ok(std::ops::ControlFlow::Break(error.exit_code()))
        }
    }
}

pub async fn run() -> Result<i32> {
    use crate::application::{AddOptions, Caller, Operation as Op};
    let args = match parse_args().await? {
        std::ops::ControlFlow::Continue(args) => args,
        std::ops::ControlFlow::Break(code) => return Ok(code),
    };
    let closing = matches!(&args.command, Command::Close { .. });
    let style = presentation::current().out;
    if let Some(store) = &args.store {
        presentation::select_store(store);
    }
    let path = paths::store_path(args.store)?;
    if matches!(args.command, Command::DaemonStatus | Command::DaemonStop) {
        let state =
            crate::runtime::control(&path, matches!(args.command, Command::DaemonStop)).await?;
        if args.json {
            outln!("{}", serde_json::to_value(&state)?);
        } else {
            if style.0 {
                let text = if state.running {
                    "Background process running"
                } else {
                    "Background process stopped"
                };
                outln!(
                    "{}{}",
                    if state.running {
                        style.success(text)
                    } else {
                        style.title(text)
                    },
                    state
                        .pid
                        .filter(|_| state.running)
                        .map(|pid| format!(" (PID {pid})"))
                        .unwrap_or_default()
                );
                outln!(
                    "{} {}",
                    style.title("Store:"),
                    style.quiet(&path.display().to_string())
                );
                if let Some(runtime) = &state.runtime {
                    outln!("{} {}", style.title("Version:"), runtime.release);
                }
                return Ok(0);
            }
            outln!("{} {}", style.title("Store:"), path.display());
            if let Some(runtime) = &state.runtime {
                outln!("{} {}", style.title("Linn release:"), runtime.release);
            }
            match state.pid.filter(|_| state.running) {
                Some(pid) => outln!(
                    "{} running (PID {pid}).",
                    style.title("Background process:")
                ),
                None => outln!(
                    "{} {}.",
                    style.title("Background process:"),
                    if state.running { "running" } else { "stopped" }
                ),
            }
        }
        return Ok(0);
    }
    let caller = Caller {
        diagnostics: crate::diagnostics::Diagnostics::from_environment(),
        scope: if matches!(
            &args.command,
            Command::Search { .. }
                | Command::Show { .. }
                | Command::Outline { .. }
                | Command::Add { .. }
                | Command::Close { .. }
                | Command::Forget { .. }
                | Command::Export(_)
        ) {
            paths::scope()
        } else {
            None
        },
        writer: if matches!(&args.command, Command::Add { .. } | Command::Close { .. }) {
            paths::writer_email()
        } else {
            None
        },
    };
    if let Command::SyncPair(options) = &args.command {
        let enrolled = if options.needs_confirmation() && path.exists() {
            enrollment(&path).await?.is_some_and(|s| s.head.is_some())
        } else {
            false
        };
        options.confirm(enrolled)?;
    }
    let mesh_context = match &args.command {
        Command::SyncRevoke { peer } => Some(if presentation::current().out.0 {
            format!("Revoked peer ({peer})")
        } else {
            format!("Revoked peer ID: {peer}")
        }),
        Command::SyncPair(options) => options.cancel_context(),
        _ => None,
    };
    let first_sync = if let Command::SyncPair(options) = &args.command {
        options.first_sync()
    } else {
        Some(false)
    };
    let mut input = None;
    let mut output_path = None;
    let mut hygiene_warnings = Vec::new();
    let check = matches!(args.command, Command::Check);
    let op = match args.command {
        Command::Search { query } => Op::Search { query },
        Command::More { cursor } => Op::More { cursor },
        Command::Show { reference, all } => Op::Show { reference, all },
        Command::Outline { reference } => Op::Outline { reference },
        Command::Close {
            reference,
            reason,
            replacement,
        } => Op::Close {
            reference,
            reason,
            replacement,
        },
        Command::Forget { reference, id_json } => {
            let reference = if id_json {
                serde_json::from_str::<String>(&reference)
                    .ok()
                    .filter(|id| id.contains('\0'))
                    .ok_or_else(|| {
                        Error::Invalid("--id-json requires a JSON string containing a NUL".into())
                    })?
            } else {
                reference
            };
            Op::Forget { reference }
        }
        Command::Check => Op::Check,
        Command::Rebuild => Op::Rebuild,
        Command::SyncPair(options) => Op::Mesh(options.resolve()?),
        Command::SyncStatus { check } => Op::Mesh(if check {
            crate::mesh::pairing::Command::CheckStatus
        } else {
            crate::mesh::pairing::Command::Status
        }),
        Command::SyncRevoke { peer } => Op::Mesh(crate::mesh::pairing::Command::Revoke { peer }),
        Command::SyncLeave => Op::Mesh(crate::mesh::pairing::Command::Leave),
        Command::SyncReset => Op::Mesh(crate::mesh::pairing::Command::Reset),
        Command::Sync => Op::Mesh(crate::mesh::pairing::Command::Sync),
        Command::List(options) => Op::List(options.resolve()?),
        Command::Export(options) => {
            let (op, path) = options.resolve();
            output_path = path;
            Op::Export(op)
        }
        Command::Import { file } => {
            let mut bytes = tempfile::tempfile()?;
            if file == "-" {
                io::copy(&mut io::stdin().lock(), &mut bytes)?;
            } else {
                io::copy(&mut std::fs::File::open(file)?, &mut bytes)?;
            }
            input = Some(bytes);
            Op::Import
        }
        Command::Add {
            file,
            label,
            unscoped,
            parent,
            stale_after,
            source_path,
        } => {
            let mut bytes = tempfile::tempfile()?;
            let task = if file == std::path::Path::new("-") {
                io::copy(&mut io::stdin().lock(), &mut bytes)?;
                if let Some(root) = paths::file_input(std::path::Path::new("."))
                    .ok()
                    .and_then(|input| input.repository)
                {
                    use crate::application::hygiene::{Check, scan};
                    bytes.seek(SeekFrom::Start(0))?;
                    let mut body = String::new();
                    if bytes.read_to_string(&mut body).is_ok() {
                        hygiene_warnings = scan(
                            &serde_json::json!({"body": body, "source_path": source_path}),
                            Check::NoteLinks(&root),
                        );
                    }
                }
                crate::application::InputTask::Note { source_path }
            } else {
                if source_path.is_some() {
                    return Err(Error::Invalid("--source-path is only for notes".into()));
                }
                io::copy(&mut std::fs::File::open(&file)?, &mut bytes)?;
                crate::application::InputTask::File(paths::file_input(&file)?)
            };
            input = Some(bytes);
            Op::Add(AddOptions {
                label,
                input_name: file.file_name().map(|s| s.to_string_lossy().into_owned()),
                input: task,
                parent,
                stale_after,
                unscoped,
            })
        }
        _ => unreachable!(),
    };
    if let Some(input) = &mut input {
        input.seek(SeekFrom::Start(0))?;
    }
    let mut progress = mesh::ProgressRenderer::default();
    let mut reply = match progress.execute(&path, op, caller, input).await {
        Ok(r) => r,
        Err(e)
            if check
                && !matches!(&e, Error::Application(error)
            if matches!(error.code, crate::error::ErrorCode::Schema)) =>
        {
            progress.finish();
            let message = e.to_string();
            if args.json {
                outln!("{}", json!({"integrity":"damaged","error":message}));
            }
            diagnostic!(
                "{} {}",
                presentation::current().err.error("Index damaged:"),
                recovery_message(&e)
            );
            if derived_damage(&message) {
                diagnostic!(
                    "Run {} index:rebuild to reconstruct the index from stored originals.",
                    presentation::command()
                );
            }
            return Ok(3);
        }
        Err(e) => {
            progress.finish();
            return Err(e);
        }
    };
    progress.finish();
    if !args.json
        && matches!(
            &reply.value,
            crate::application::Value::Mesh(crate::mesh::pairing::Output::Changed { .. })
        )
        && let Some(context) = mesh_context
    {
        outln!("{context}");
    }
    reply.warnings.append(&mut hygiene_warnings);
    print_warnings(reply.warnings);
    if let Some(mut output) = reply.output {
        bundle::write_output(&mut output, output_path)?;
    }
    if first_sync.is_none()
        && !args.json
        && let crate::application::Value::Mesh(crate::mesh::pairing::Output::Changed {
            operation: crate::mesh::pairing::Change::Paired,
            status,
            ..
        }) = &reply.value
        && mesh::offer_sync()?
    {
        mesh::paired(true)?;
        mesh::membership(status)?;
        let reply = progress
            .execute(
                &path,
                Op::Mesh(crate::mesh::pairing::Command::Sync),
                Caller {
                    scope: None,
                    writer: None,
                    diagnostics: crate::diagnostics::Diagnostics::from_environment(),
                },
                None,
            )
            .await;
        progress.finish();
        let reply = reply?;
        print_warnings(reply.warnings);
        return render(reply.value, false, closing);
    }
    render(reply.value, args.json, closing)
}
fn print_warnings(warnings: Vec<String>) {
    for warning in warnings {
        diagnostic!("{}", presentation::current().err.warning(&warning));
    }
}

fn render(value: crate::application::Value, json_output: bool, closing: bool) -> Result<i32> {
    use crate::application::Value;
    let style = presentation::current().out;
    match value {
        Value::Search(page) => {
            let Some(call) = &page.call else {
                if json_output {
                    outln!(
                        "{}",
                        json!({"status":"nothing_qualified","cards":[],"more":false})
                    );
                } else {
                    outln!("{}", style.quiet("No more results for this search."));
                }
                return Ok(1);
            };
            if json_output {
                let cards:Vec<_>=call.cards.iter().enumerate().map(|(i,c)|{let r=&page.records[&c.record];json!({"n":i+1,"record":c.record,"label":r.label,"heading":c.heading,"excerpt":c.text,"fetch":c.fetch,"labels":c.labels})}).collect();
                outln!(
                    "{}",
                    json!({"cursor":page.cursor,"call":page.number,"status":if cards.is_empty(){"nothing_qualified"}else{"results"},"cards":cards,"related":pointer_json(&call.related),"hints":pointer_json(&call.hints),"more":page.more})
                );
            } else {
                print_call(&page, call)?;
                if !call.cards.is_empty() {
                    style.gap()?;
                }
                if let Some(token) = page.cursor {
                    outln!(
                        "{}",
                        style.quiet(&format!(
                            "more: {} search:more {token}",
                            presentation::command()
                        ))
                    );
                } else if !call.cards.is_empty() {
                    outln!("{}", style.quiet("No more results for this search."));
                }
            }
            return Ok(if call.cards.is_empty() { 1 } else { 0 });
        }
        Value::Show(s) => {
            if json_output {
                let mut value = json!({"fetch":s.fetch,"record":s.record,"label":s.label,"heading":s.heading,"text":s.text,"truncated":s.truncated,"superseded_by":s.superseded_by});
                if s.reason.is_some() {
                    value["status"] = json!("not_current");
                }
                outln!("{value}");
            } else if let Some(reason) = &s.reason {
                outln!("Not current: {reason}.");
            } else {
                outln!(
                    "{}{}",
                    style.title(display_label(&s.label)),
                    if s.heading.is_empty() {
                        String::new()
                    } else {
                        format!(" — {}", s.heading)
                    }
                );
                out!("{}", s.text);
                if !s.text.is_empty() && !s.text.ends_with('\n') {
                    outln!();
                }
                if s.truncated {
                    let remaining = s.characters - 1500;
                    outln!(
                        "{}",
                        style.quiet(&format!(
                            "… ({remaining} more {}; --all to print the rest)",
                            if remaining == 1 {
                                "character"
                            } else {
                                "characters"
                            }
                        ))
                    );
                }
            }
            return Ok(if s.reason.is_some() { 1 } else { 0 });
        }
        Value::OutlineNotCurrent => {
            if json_output {
                outln!(
                    "{}",
                    json!({"status":"not_current","entries":[],"cards":[]})
                );
            } else {
                outln!("Outline unavailable: the record is not current.");
            }
            return Ok(1);
        }
        Value::Outline(cards) => {
            if json_output {
                outln!("{}", json!({"cards":cards}));
            } else {
                for (i, c) in cards.iter().enumerate() {
                    if i > 0 {
                        style.gap()?;
                    }
                    let heading = if c.heading.is_empty() {
                        "(document start)"
                    } else {
                        &c.heading
                    };
                    outln!(
                        "{} {}",
                        style.accent(&format!("[o{}]", i + 1)),
                        style.title(heading)
                    );
                    if !c.text.trim().is_empty() {
                        outln!("    {}", style.excerpt(&c.text));
                    }
                    outln!(
                        "    {}",
                        style.quiet(&format!("fetch {}", c.fetch.as_deref().unwrap()))
                    );
                }
            }
            return Ok(if cards.is_empty() { 1 } else { 0 });
        }
        Value::List { records, next } => {
            let empty = records.is_empty();
            if json_output {
                outln!("{}", json!({"records":records,"next":next}));
            } else {
                let local_writer = paths::writer_email();
                for (i, r) in records.into_iter().enumerate() {
                    let created = if r.created.is_empty() {
                        "unknown"
                    } else {
                        &r.created
                    };
                    let author =
                        list_author_suffix(style.0, r.writer.as_deref(), local_writer.as_deref());
                    let id = display_record_id(r.record)?;
                    let kind = match r.kind.as_str() {
                        "doc" if style.0 => "Document".to_owned(),
                        "note" if style.0 => "Note".to_owned(),
                        value if value.trim().is_empty() => {
                            if style.0 { "Unknown kind" } else { "unknown" }.to_owned()
                        }
                        _ => display_record_id(r.kind)?,
                    };
                    let metadata = format!(
                        "{}  {}  created: {}  expires: {}{}",
                        id,
                        kind,
                        created,
                        r.stale_after.as_deref().unwrap_or("never"),
                        author
                    );
                    let label = display_label(&r.label).replace(['\n', '\r', '\t'], " ");
                    if style.0 {
                        if i > 0 {
                            style.gap()?;
                        }
                        outln!(
                            "{}\n  {} · Created: {} · Expires: {}{}\n  {}",
                            style.title(&label),
                            kind,
                            created,
                            r.stale_after.as_deref().unwrap_or("never"),
                            author,
                            style.quiet(&format!("Record ({id})"))
                        );
                    } else {
                        outln!("{metadata}\n  {label}");
                    }
                }
                if empty {
                    outln!("No matching records.");
                }
                if let Some(next) = next {
                    style.gap()?;
                    outln!(
                        "{}",
                        style.quiet(&format!(
                            "Next: {} list --cursor {next}",
                            presentation::command()
                        ))
                    );
                }
            }
            return Ok(if empty { 1 } else { 0 });
        }
        Value::Added(id) if json_output => outln!("{}", json!({"record":id})),
        Value::Added(id) => {
            let id = display_record_id(id)?;
            if closing && style.0 {
                outln!(
                    "{} {}",
                    style.success("Closed."),
                    style.quiet(&format!("Close record ({id})"))
                );
            } else if style.0 {
                outln!(
                    "{} {}",
                    style.success("Saved"),
                    style.quiet(&format!("({id})"))
                );
            } else {
                outln!("{id}");
            }
        }
        Value::Forgotten(id) if json_output => outln!("{}", json!({"forgotten":id})),
        Value::Forgotten(id) => {
            let id = display_record_id(id)?;
            if style.0 {
                outln!(
                    "{} {}",
                    style.success("Forgotten"),
                    style.quiet(&format!("({id})"))
                );
            } else {
                outln!("{} {id}", style.success("Forgotten:"));
            }
        }
        Value::Checked => {
            if json_output {
                outln!("{}", json!({"integrity":"ok"}));
            } else if style.0 {
                outln!("{}", style.success("Integrity check passed."));
            } else {
                outln!("{} ok", style.success("Index integrity:"));
            }
        }
        Value::Rebuilt => {
            if json_output {
                outln!("{}", json!({"rebuilt":true}));
            } else {
                outln!("{}", style.success("Index rebuilt."));
            }
        }
        Value::Exported => {}
        Value::Imported(c) => {
            if json_output {
                outln!("{}", serde_json::to_string(&c)?);
            } else if style.0 {
                outln!(
                    "{}\n{} {} applied, {} already present.",
                    style.success("Import complete"),
                    c.changed,
                    if c.changed == 1 { "change" } else { "changes" },
                    c.unchanged
                );
            } else {
                outln!(
                    "{} {} record/deletion changes applied; {} items already present.",
                    style.success("Import complete:"),
                    c.changed,
                    c.unchanged
                );
            }
            if !json_output {
                if !c.authors.is_empty() {
                    outln!("{}", style.title("Authors:"));
                    for author in &c.authors {
                        outln!(
                            "  {} {} · {}",
                            author.records,
                            if author.records == 1 {
                                "record"
                            } else {
                                "records"
                            },
                            author
                                .writer
                                .as_deref()
                                .unwrap_or("Unknown")
                                .replace(['\n', '\r', '\t'], " ")
                        );
                    }
                }
                if c.deletion_markers != 0 {
                    outln!(
                        "Deletion markers: {} (no author attribution)",
                        c.deletion_markers
                    );
                }
            }
        }
        Value::Mesh(output) => {
            let incomplete = !output.successful();
            mesh::render(output, json_output)?;
            if incomplete {
                return Ok(2);
            }
        }
    };
    Ok(0)
}
fn list_author_suffix(human: bool, writer: Option<&str>, local: Option<&str>) -> String {
    if writer.is_some() && writer == local {
        return String::new();
    }
    let author = writer
        .unwrap_or(if human { "Unknown" } else { "unknown" })
        .replace(['\n', '\r', '\t'], " ");
    if human {
        format!(" · Author: {author}")
    } else {
        format!("  author: {author}")
    }
}

fn display_label(label: &str) -> &str {
    if label.trim().is_empty() {
        "(untitled)"
    } else {
        label
    }
}

fn relationship(label: &str) -> Result<String> {
    match label.split_once(':') {
        Some((edge, id)) => Ok(format!("{edge}:{}", display_record_id(id.to_owned())?)),
        None => display_record_id(label.to_owned()),
    }
}

fn print_call(store: &crate::application::SearchPage, call: &Call) -> Result<()> {
    let style = presentation::current().out;
    if call.cards.is_empty() {
        let guidance = crate::retrieval::lexical::TEXT_REQUIRED_MESSAGE;
        outln!(
            "{}",
            if call.text.starts_with(guidance) {
                guidance
            } else {
                "Nothing qualified."
            }
        );
    }
    for (i, c) in call.cards.iter().enumerate() {
        if i > 0 {
            style.gap()?;
        }
        let r = &store.records[&c.record];
        let title = format!(
            "{}{}{}",
            display_label(&r.label),
            if r.kind == "doc" { " (doc)" } else { "" },
            if c.heading.is_empty() {
                String::new()
            } else {
                format!(" — {}", c.heading)
            }
        );
        outln!(
            "{} {}",
            style.accent(&format!("[{}]", i + 1)),
            style.title(&title)
        );
        if !c.labels.is_empty() {
            let edges = c
                .labels
                .iter()
                .map(|s| relationship(s))
                .collect::<Result<Vec<_>>>()?;
            let text = if style.0 {
                format!("Related via: {}", edges.join("\n                 "))
            } else {
                edges.join(", ")
            };
            outln!("    {}", style.quiet(&text));
        }
        outln!(
            "    {}\n    {}",
            style.excerpt(&c.text),
            style.quiet(&format!(
                "fetch {}",
                c.fetch.as_deref().expect("application fetch reference")
            ))
        );
    }
    for (title, prefix, list) in [
        ("Related (heading match, not results):", "r", &call.related),
        ("Near misses (not results):", "h", &call.hints),
    ] {
        if !list.is_empty() {
            style.gap()?;
            outln!(
                "{}",
                if prefix == "h" {
                    style.warning(title)
                } else {
                    style.quiet(title)
                }
            );
            for (i, p) in list.iter().enumerate() {
                if i > 0 {
                    style.gap()?;
                }
                let r = &store.records[&p.record];
                let title = format!(
                    "{}{}{}",
                    display_label(&p.label),
                    if r.kind == "doc" { " (doc)" } else { "" },
                    if p.heading.is_empty() {
                        String::new()
                    } else {
                        format!(" — {}", p.heading)
                    }
                );
                let matches = if prefix == "h" {
                    format!(
                        "matched: {}; missing: {}\n    ",
                        p.matched.join(", "),
                        if p.missing.is_empty() {
                            "-".into()
                        } else {
                            p.missing.join(", ")
                        }
                    )
                } else {
                    String::new()
                };
                outln!(
                    "{} {}\n    {}{}\n    {}",
                    style.accent(&format!("[{prefix}{}]", i + 1)),
                    style.title(&title),
                    style.quiet(&matches),
                    style.excerpt(&centered(&p.excerpt, &[])),
                    style.quiet(&format!(
                        "fetch {}",
                        p.fetch.as_deref().expect("application fetch reference")
                    ))
                );
            }
        }
    }
    Ok(())
}

fn pointer_json(pointers: &[crate::storage::Pointer]) -> Vec<serde_json::Value> {
    pointers.iter().enumerate().map(|(i,p)|{json!({"n":i+1,"record":p.record,"label":p.label,"heading":p.heading,"excerpt":p.excerpt,"fetch":p.fetch,"matched":p.matched,"missing":p.missing})}).collect()
}

// Database, staging and original-record damage need separate investigation.
// Never infer a repair from a suffix in a user-controlled record ID.
fn derived_damage(message: &str) -> bool {
    (!message.contains(':') && message.ends_with(" coverage mismatch"))
        || matches!(
            message,
            "canonical index order mismatch"
                | "unexpected navigation reference"
                | "missing navigation reference"
                | "stale POS publication"
                | "invalid POS source"
                | "POS source evidence mismatch"
        )
        || message.starts_with("exact index integrity: ")
        || message.starts_with("stem index integrity: ")
}

// Restrict substitutions to known instructions from application errors.
// Never rewrite an arbitrary record ID, path or embedded diagnostic.
fn recovery_message(error: &Error) -> String {
    recovery_text(error.to_string(), presentation::command())
}
fn recovery_text(message: String, cmd: &str) -> String {
    match message.as_str() {
        "POS projection unavailable or stale; run index:rebuild" => {
            return format!("POS projection unavailable or stale; run {cmd} index:rebuild");
        }
        "invalid list cursor" | "store changed; start a new list" => {
            return format!("{message}. Run {} list again.", cmd);
        }
        "store has left or has conflicting membership; explicitly reset identity before enrolling again"
        | "store has left or has conflicting membership; reset identity explicitly"
        | "this store is enrolled with another mesh service; reset identity explicitly before changing it" =>
        {
            return format!(
                "{message}. Review {} sync:reset-identity --help before resetting.",
                cmd
            );
        }
        _ => {}
    }
    for instruction in [
        "invalid search cursor; run linn search again",
        "this store is not paired; use linn sync:pair or redeem an invitation",
        "embedding index needs `linn index:rebuild` with this binary",
        "index publication incomplete; run linn index:rebuild or linn sync",
        "index publication incomplete; run linn index:rebuild",
        "invalid sync inventory ordinal; run linn index:rebuild",
        "lifecycle coverage mismatch; run linn index:rebuild",
        "import publication failed; run linn index:rebuild:",
        "incompatible daemon protocol/compatibility/schema/store; use a current Linn CLI, or run linn daemon:stop explicitly before switching versions",
    ] {
        if let Some(rest) = message.strip_prefix(instruction) {
            return instruction.replace("linn ", &format!("{cmd} ")) + rest;
        }
    }
    message
}

/// Print a command failure using the same stderr policy as help and progress.
pub fn report_error(error: &crate::error::Error) {
    if let Error::Application(error) = error {
        for line in &error.diagnostics {
            diagnostic!("{line}");
        }
    }
    diagnostic!(
        "{} {}",
        presentation::current().err.error("linn:"),
        recovery_message(error)
    );
}

#[cfg(test)]
mod help_context_tests {
    use super::root_help;
    #[test]
    fn displayed_control_ids_round_trip_without_terminal_controls() {
        let id = "a\0b\n\u{7f}\u{9b}\\\"";
        let shown = super::display_record_id(id.into()).unwrap();
        assert!(!shown.chars().any(char::is_control));
        assert_eq!(serde_json::from_str::<String>(&shown).unwrap(), id);
    }

    #[test]
    fn list_authors_are_inline_and_only_current_git_writer_is_omitted() {
        assert_eq!(
            super::list_author_suffix(true, Some("me@example.com"), Some("me@example.com")),
            ""
        );
        assert_eq!(
            super::list_author_suffix(true, Some("you@example.com"), Some("me@example.com")),
            " · Author: you@example.com"
        );
        assert_eq!(
            super::list_author_suffix(true, None, None),
            " · Author: Unknown"
        );
        assert_eq!(
            super::list_author_suffix(true, Some("name\n@example.com"), None),
            " · Author: name @example.com"
        );
    }

    #[test]
    fn local_recovery_keeps_store_and_leaves_untrusted_suffixes_alone() {
        for message in [
            "invalid search cursor; run linn search again",
            "this store is not paired; use linn sync:pair or redeem an invitation",
            "embedding index needs `linn index:rebuild` with this binary",
            "index publication incomplete; run linn index:rebuild or linn sync",
            "index publication incomplete; run linn index:rebuild",
            "invalid sync inventory ordinal; run linn index:rebuild",
            "lifecycle coverage mismatch; run linn index:rebuild",
            "import publication failed; run linn index:rebuild:",
            "incompatible daemon protocol/compatibility/schema/store; use a current Linn CLI, or run linn daemon:stop explicitly before switching versions",
        ] {
            let cmd = "linn --store 'example'";
            let suffix = " (id: linn sync)";
            assert_eq!(
                super::recovery_text(format!("{message}{suffix}"), cmd),
                message.replace("linn ", &format!("{cmd} ")) + suffix
            );
        }
        for reason in [
            "store has left or has conflicting membership; explicitly reset identity before enrolling again",
            "store has left or has conflicting membership; reset identity explicitly",
            "this store is enrolled with another mesh service; reset identity explicitly before changing it",
        ] {
            let reset = super::recovery_text(reason.into(), "linn --store 'example'");
            assert!(reset.starts_with(reason));
            assert!(
                reset.contains("linn --store 'example' sync:reset-identity --help"),
                "{reset}"
            );
        }
        assert!(!super::derived_damage(
            "original record integrity: block coverage mismatch"
        ));
    }

    #[test]
    fn pos_repair_guidance_is_specific_to_derived_evidence() {
        for reason in [
            "stale POS publication",
            "invalid POS source",
            "POS source evidence mismatch",
        ] {
            assert!(super::derived_damage(reason));
            assert!(!super::derived_damage(&format!(
                "original record integrity: {reason}"
            )));
        }
        for cmd in ["linn", "linn --store 'my db'"] {
            assert_eq!(
                super::recovery_text(
                    "POS projection unavailable or stale; run index:rebuild".into(),
                    cmd
                ),
                format!("POS projection unavailable or stale; run {cmd} index:rebuild")
            );
        }
    }

    #[test]
    fn relationship_ids_quote_controls_and_preserve_colons() {
        let shown = super::relationship("linked-from:id:with\n\x1b\u{9b}").unwrap();
        assert!(!shown.chars().any(char::is_control));
        let id = shown.strip_prefix("linked-from:").unwrap();
        assert_eq!(
            serde_json::from_str::<String>(id).unwrap(),
            "id:with\n\x1b\u{9b}"
        );
    }

    #[test]
    fn contextual_discovery_only_applies_to_root_help() {
        for args in [
            vec!["linn"],
            vec!["linn", "help"],
            vec!["linn", "--store", "add", "--help"],
            vec!["linn", "--json", "--store=x", "-h"],
        ] {
            assert!(root_help(
                &args
                    .iter()
                    .map(|arg| std::ffi::OsString::from(*arg))
                    .collect::<Vec<_>>()
            ));
        }
        for args in [
            vec!["linn", "add", "--help"],
            vec!["linn", "show", "--help"],
            vec!["linn", "help", "add"],
            vec!["linn", "--store", "help", "show", "--help"],
            vec!["linn", "--json", "--store=add", "help", "show"],
        ] {
            assert!(!root_help(
                &args
                    .iter()
                    .map(|arg| std::ffi::OsString::from(*arg))
                    .collect::<Vec<_>>()
            ));
        }
    }
    #[test]
    fn unresolved_admitted_mesh_loss_and_timeout_return_exit_two() {
        use crate::mesh::{
            failure::Kind,
            jobs::{Failure, Phase, Report},
            pairing::Output,
        };
        for kind in [Kind::Unresolved, Kind::Timeout] {
            let report = Report {
                cohort: vec!["root".into(), "child".into()],
                collected: vec!["root".into()],
                distributed: vec!["root".into()],
                failures: vec![Failure {
                    peer: "child".into(),
                    phase: Phase::Collecting,
                    kind,
                    message: "admitted transport lost mid-round".into(),
                }],
                ..Report::default()
            };
            assert_eq!(
                super::render(
                    crate::application::Value::Mesh(Output::Synced(report)),
                    true,
                    false
                )
                .unwrap(),
                2
            );
        }
    }
}
