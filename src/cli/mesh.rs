use super::presentation::guidance;
use crate::{
    error::{Error, Result},
    mesh::pairing::{Command, Output},
};
use clap::Args;
use std::io::{IsTerminal, Read, Write};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

// Prompt input echo may go to a different terminal than stderr, or be disabled.
// End the prompt even on early errors before the caller prints a diagnostic.
struct PromptLine;
impl Drop for PromptLine {
    fn drop(&mut self) {
        let mut stderr = std::io::stderr().lock();
        let _ = writeln!(stderr);
        let _ = stderr.flush();
    }
}

#[derive(Args)]
pub(super) struct PairArgs {
    #[arg(long, num_args = 0..=1, default_missing_value = "", conflicts_with = "cancel", help = "Join using a token argument, piped stdin, or an interactive prompt")]
    join: Option<String>,
    #[arg(
        short = 'y',
        long,
        help = "Confirm whole-store invitation creation or redemption without prompting"
    )]
    yes: bool,
    #[arg(
        long,
        conflicts_with = "no_sync",
        help = "Run the first sync after successful admission"
    )]
    sync: bool,
    #[arg(long, help = "Skip the interactive first-sync offer")]
    no_sync: bool,
    #[arg(
        long,
        help = "Mesh service origin for a new mesh (default: https://linn.kitten.sh)"
    )]
    service: Option<String>,
    #[arg(
        long,
        help = "Cancel an unused invitation by its full ID",
        conflicts_with = "service"
    )]
    cancel: Option<String>,
}
impl PairArgs {
    pub(super) fn first_sync(&self) -> Option<bool> {
        if self.sync {
            Some(true)
        } else if self.no_sync || self.join.is_none() {
            Some(false)
        } else {
            None
        }
    }
    pub(super) fn cancel_context(&self) -> Option<String> {
        self.cancel
            .as_ref()
            .map(|id| format!("Cancelled invitation ID: {id}"))
    }
    pub(super) fn needs_confirmation(&self) -> bool {
        self.cancel.is_none()
    }
    pub(super) fn confirm(&self, enrolled: bool) -> Result<()> {
        if !self.needs_confirmation() {
            return Ok(());
        }
        diagnostic!(
            "{}",
            super::presentation::current().err.warning(PAIR_NOTICE)
        );
        if enrolled {
            diagnostic!(
                "{}",
                guidance(
                    "This store already belongs to a mesh. Pairing can invite another peer or merge meshes. For a copied store that must run alongside its original, use linn sync:reset-identity first; it removes local enrollment while preserving records and deletions."
                )
            );
        }
        if self.yes {
            return Ok(());
        }
        if !std::io::stdin().is_terminal() {
            return Err(Error::Invalid("pairing requires confirmation; pass -y to confirm when using piped input or running unattended".into()));
        }
        use std::io::BufRead;
        let prompt_line = PromptLine;
        write!(std::io::stderr().lock(), "Continue with pairing? [y/N] ")?;
        std::io::stderr().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        drop(prompt_line);
        if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            Ok(())
        } else {
            Err(Error::Invalid(
                "pairing cancelled; no invitation created or redeemed".into(),
            ))
        }
    }
    pub(super) fn resolve(self) -> Result<Command> {
        let value = self.join;
        let invitation = match value.as_deref() {
            Some("") if std::io::stdin().is_terminal() => {
                let token = prompt_invitation()?;
                Some(token.trim().to_owned())
            }
            Some("") | Some("-") => {
                let mut token = String::new();
                std::io::stdin()
                    .lock()
                    .take(32769)
                    .read_to_string(&mut token)?;
                if token.len() > 32768 {
                    return Err(Error::Invalid("invitation token is too large".into()));
                }
                Some(token.trim().to_owned())
            }
            _ => value,
        };
        let command = Command::Pair {
            service: self.service,
            invitation,
            cancel: self.cancel,
            initial_sync: self.sync,
        };
        command.validate()?;
        Ok(command)
    }
}

// Invitations can exceed the terminal's canonical line buffer. Read a bounded
// line without canonical buffering; keyboard interrupts return through the guard.
#[cfg(unix)]
fn prompt_invitation() -> Result<String> {
    use std::os::fd::AsRawFd;
    struct Restore(i32, libc::termios);
    impl Drop for Restore {
        fn drop(&mut self) {
            unsafe {
                libc::tcsetattr(self.0, libc::TCSANOW, &self.1);
            }
        }
    }
    let stdin = std::io::stdin();
    let fd = stdin.as_raw_fd();
    let mut original = std::mem::MaybeUninit::uninit();
    if unsafe { libc::tcgetattr(fd, original.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let original = unsafe { original.assume_init() };
    let mut input = original;
    input.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
    input.c_cc[libc::VMIN] = 1;
    input.c_cc[libc::VTIME] = 0;
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &input) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let _restore = Restore(fd, original);
    read_invitation(stdin)
}
#[cfg(windows)]
fn prompt_invitation() -> Result<String> {
    use windows_sys::Win32::{Foundation::HANDLE, System::Console::*};
    struct Restore(HANDLE, u32);
    impl Drop for Restore {
        fn drop(&mut self) {
            unsafe {
                SetConsoleMode(self.0, self.1);
            }
        }
    }
    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut mode = 0;
    if unsafe {
        GetConsoleMode(handle, &mut mode) == 0
            || SetConsoleMode(
                handle,
                mode & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT),
            ) == 0
    } {
        return Err(std::io::Error::last_os_error().into());
    }
    let _restore = Restore(handle, mode);
    read_invitation(std::io::stdin())
}
fn read_invitation(stdin: std::io::Stdin) -> Result<String> {
    let prompt_line = PromptLine;
    write!(std::io::stderr().lock(), "Invitation: ")?;
    std::io::stderr().flush()?;
    let mut bytes = Vec::new();
    let mut reader = stdin.lock();
    loop {
        let mut byte = [0];
        reader.read_exact(&mut byte)?;
        match byte[0] {
            b'\n' | b'\r' => break,
            3 | 4 => return Err(Error::Invalid("invitation input cancelled".into())),
            8 | 127 => {
                bytes.pop();
            }
            value if value.is_ascii_graphic() || value == b' ' => {
                if bytes.len() == 32768 {
                    return Err(Error::Invalid("invitation token is too large".into()));
                }
                bytes.push(value);
            }
            _ => return Err(Error::Invalid("invalid invitation input".into())),
        }
    }
    drop(prompt_line);
    if bytes.is_empty() {
        return Err(Error::Invalid("empty invitation input".into()));
    }
    Ok(String::from_utf8(bytes).expect("ASCII input"))
}

pub(super) fn offer_sync() -> Result<bool> {
    use std::io::BufRead;
    if !std::io::stdin().is_terminal() {
        return Ok(false);
    }
    loop {
        let prompt_line = PromptLine;
        write!(
            std::io::stderr().lock(),
            "This store joined the mesh. Start the first sync now? [Y/n] "
        )?;
        std::io::stderr().flush()?;
        let mut answer = String::new();
        let read = std::io::stdin().lock().read_line(&mut answer)?;
        drop(prompt_line);
        if read == 0 {
            return Ok(false);
        }
        match answer.trim().to_ascii_lowercase().as_str() {
            "" | "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => diagnostic!("Enter yes or no."),
        }
    }
}

const PAIR_NOTICE: &str = "An invitation authorizes merging both entire stores and their meshes, including offline members. Share it only with a trusted peer. Pairing does not itself transfer records.";

fn sync_details() -> bool {
    std::env::var_os("LINN_SYNC_DETAILS").is_some_and(|value| value == "1")
}

// @ref LLP 0009#transient-progress
pub(super) struct ProgressRenderer {
    last: Option<String>,
    phase: Option<u8>,
    drawn: Option<std::time::Instant>,
    columns: Option<usize>,
    human: bool,
    details: bool,
    interactive: bool,
    active: bool,
    message: Option<(u8, String)>,
    indexing_logged: bool,
    frame: usize,
}
impl Default for ProgressRenderer {
    fn default() -> Self {
        Self::with_details(super::presentation::current().err.0, sync_details())
    }
}
impl ProgressRenderer {
    #[cfg(test)]
    fn new(interactive: bool) -> Self {
        Self::with_details(interactive, false)
    }
    fn with_details(human: bool, details: bool) -> Self {
        Self {
            last: None,
            phase: None,
            drawn: None,
            columns: None,
            human,
            details,
            interactive: human && !details,
            active: false,
            message: None,
            indexing_logged: false,
            frame: 0,
        }
    }
    pub(super) fn render(&mut self, progress: &crate::mesh::status::Progress) {
        let (phase, line) = self.format_progress(progress);
        self.message = Some((phase, line.clone()));
        let _ = self.present(
            phase,
            &line,
            std::time::Instant::now(),
            if self.interactive {
                super::presentation::stderr_columns()
            } else {
                None
            },
            &mut std::io::stderr().lock(),
        );
    }
    fn format_progress(&self, progress: &crate::mesh::status::Progress) -> (u8, String) {
        match progress {
            crate::mesh::status::Progress::Admitted(_) => (
                0,
                "Joined the mesh. Starting the requested first sync.".into(),
            ),
            crate::mesh::status::Progress::Sync(job) => (
                if job.indexing {
                    u8::MAX
                } else {
                    (if !self.details {
                        human_phase(job)
                    } else {
                        job.phase
                    }) as u8
                        + 1
                },
                if !self.details {
                    human_progress_line(job)
                } else {
                    progress_line(job)
                },
            ),
            crate::mesh::status::Progress::Checked(probe) => (
                // Alternate between distinct phases for successive probes.
                // The indexing sentinel must never suppress a checked peer.
                if self.phase == Some(0) { 1 } else { 0 },
                checked_peer_text(super::presentation::Style(self.human), probe),
            ),
        }
    }
    pub(super) async fn execute(
        &mut self,
        path: &std::path::Path,
        op: crate::application::Operation,
        caller: crate::application::Caller,
        input: Option<std::fs::File>,
    ) -> Result<crate::application::Reply> {
        if !self.interactive || !matches!(&op, crate::application::Operation::Mesh(_)) {
            return crate::runtime::execute_with_progress(path, op, caller, input, |event| {
                self.render(event)
            })
            .await;
        }
        let renderer = std::cell::RefCell::new(self);
        let operation = crate::runtime::execute_with_progress(path, op, caller, input, |event| {
            renderer.borrow_mut().render(event);
        });
        tokio::pin!(operation);
        let mut ticks = tokio::time::interval(std::time::Duration::from_millis(200));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                result = &mut operation => return result,
                _ = ticks.tick() => renderer.borrow_mut().tick(),
            }
        }
    }
    fn tick(&mut self) {
        let _ = self.spin(
            std::time::Instant::now(),
            super::presentation::stderr_columns(),
            &mut std::io::stderr().lock(),
        );
    }
    fn spin(
        &mut self,
        now: std::time::Instant,
        width: Option<usize>,
        out: &mut impl Write,
    ) -> std::io::Result<()> {
        if !self.interactive {
            return Ok(());
        }
        let Some((phase, message)) = self.message.clone() else {
            return Ok(());
        };
        let Some(columns) = width.filter(|w| *w > 1) else {
            return Ok(());
        };
        self.present(phase, &message, now, Some(columns), out)
    }
    fn present(
        &mut self,
        phase: u8,
        message: &str,
        now: std::time::Instant,
        width: Option<usize>,
        out: &mut impl Write,
    ) -> std::io::Result<()> {
        if self.interactive
            && width.is_some_and(|n| n > 1)
            && (!self.active || self.columns == width)
        {
            let frames = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
            let line = format!("{} {message}", frames[self.frame % frames.len()]);
            self.draw(&line, phase, now, width, out)?;
            if self.last.as_deref() == Some(&line) {
                self.frame += 1;
            }
            Ok(())
        } else {
            self.draw(message, phase, now, width, out)
        }
    }
    fn draw(
        &mut self,
        line: &str,
        phase: u8,
        now: std::time::Instant,
        width: Option<usize>,
        out: &mut impl Write,
    ) -> std::io::Result<()> {
        if self.active && self.columns != width {
            // Reflow may have moved the old status across rows. Do not erase a row
            // whose contents we can no longer identify; use line output from here.
            writeln!(out)?;
            out.flush()?;
            self.active = false;
            self.interactive = false;
        }
        if self.last.as_deref() == Some(line) {
            return Ok(());
        }
        let columns = width.filter(|w| *w > 1);
        if self.interactive
            && let Some(columns) = columns
        {
            if self.phase == Some(phase)
                && self.drawn.is_some_and(|last| {
                    now.duration_since(last) < std::time::Duration::from_millis(200)
                })
            {
                return Ok(());
            }
            let visible = progress_prefix(line, columns - 1);
            write!(out, "\r\x1b[2K{visible}")?;
            self.active = true;
            self.columns = Some(columns);
            self.drawn = Some(now);
        } else {
            // A resize ends animation, but keep the human format and avoid
            // logging each subsequent counter update or spinner frame.
            if !self.details && self.phase == Some(phase) {
                return Ok(());
            }
            if !self.details
                && phase == u8::MAX
                && std::mem::replace(&mut self.indexing_logged, true)
            {
                return Ok(());
            }
            writeln!(out, "{line}")?;
        }
        out.flush()?;
        self.last = Some(line.into());
        self.phase = Some(phase);
        Ok(())
    }
    fn clear(&mut self, width: Option<usize>, out: &mut impl Write) -> std::io::Result<()> {
        if self.active {
            if self.columns == width {
                write!(out, "\r\x1b[2K")?;
            } else {
                writeln!(out)?;
            }
            out.flush()?;
            self.active = false;
        }
        self.last = None;
        self.message = None;
        self.phase = None;
        self.drawn = None;
        Ok(())
    }
    pub(super) fn finish(&mut self) {
        let width = if self.active {
            super::presentation::stderr_columns()
        } else {
            None
        };
        let _ = self.clear(width, &mut std::io::stderr().lock());
    }
}
impl Drop for ProgressRenderer {
    fn drop(&mut self) {
        self.finish();
    }
}
fn phase_name(phase: crate::mesh::jobs::Phase) -> &'static str {
    use crate::mesh::jobs::Phase::*;
    match phase {
        Collecting => "Collecting from peers",
        Collected => "Collection finished",
        Distributing => "Distributing to peers",
        Complete => "Finishing sync",
        Failed => "Sync failed",
        Cancelled => "Sync cancelled",
    }
}
fn progress_line(job: &crate::mesh::status::Job) -> String {
    use crate::mesh::jobs::Phase;
    let r = &job.report;
    let (action, count) = match job.phase {
        Phase::Collecting => ("Collecting", r.collected.len()),
        Phase::Collected => ("Collected", r.collected.len()),
        Phase::Distributing => ("Distributing", r.distributed.len()),
        Phase::Complete => ("Finishing sync", r.distributed.len()),
        Phase::Failed => ("Sync failed", r.distributed.len()),
        Phase::Cancelled => ("Sync cancelled", r.distributed.len()),
    };
    let indexing = if job.indexing {
        "; indexing received changes"
    } else {
        ""
    };
    let traversal = r.traversal.as_ref().map_or(String::new(), |state| {
        format!(
            "; round {}, L{}, direct {}, {} reached, {} contacts pending{}",
            state.round,
            state.level,
            if state.direct_complete {
                "complete"
            } else {
                "pending"
            },
            state.reached,
            state.pending.len(),
            if state.discovery_expired {
                "; discovery window expired"
            } else {
                ""
            }
        )
    });
    format!(
        "{action}: {count}/{} peers (includes this peer); changes applied here: {}{indexing}{traversal}",
        r.cohort.len(),
        r.received
    )
}

fn human_phase(job: &crate::mesh::status::Job) -> crate::mesh::jobs::Phase {
    use crate::mesh::jobs::Phase;
    if job.sharing_started && matches!(job.phase, Phase::Collecting | Phase::Collected) {
        Phase::Distributing
    } else {
        job.phase
    }
}

fn human_progress_line(job: &crate::mesh::status::Job) -> String {
    use crate::mesh::jobs::Phase;
    let r = &job.report;
    let action = match human_phase(job) {
        _ if job.indexing => "Indexing received changes",
        Phase::Collecting => "Receiving changes",
        Phase::Collected => "Received changes",
        Phase::Distributing => "Sharing changes",
        Phase::Complete => "Finishing sync",
        Phase::Failed => "Sync failed",
        Phase::Cancelled => "Sync cancelled",
    };
    format!(
        "{action} (changes: {} sent / {} received)",
        r.sent, r.received
    )
}

fn human_summary(report: &crate::mesh::jobs::Report) -> String {
    let outcome = if report.cohort.is_empty() && report.complete {
        guidance("Sync complete\nThis store has not joined a mesh. Pair with linn sync:pair.")
    } else if report.cohort.len() == 1 && report.complete {
        "Sync complete\nNo paired stores to sync with.".into()
    } else if report.complete {
        format!(
            "Sync complete\n{} synced.",
            counted(report.cohort.len().saturating_sub(1), "peer", "peers")
        )
    } else {
        format!(
            "Sync {}\nReceived from {}/{} peers; shared with {}/{} peers.",
            if report.unavailable_only() {
                "partial"
            } else {
                "incomplete"
            },
            report.collected.len().saturating_sub(1),
            report.cohort.len().saturating_sub(1),
            report.distributed.len().saturating_sub(1),
            report.cohort.len().saturating_sub(1)
        )
    };
    let changes = format!(
        "{} {} applied, {} {} sent.",
        report.received,
        if report.received == 1 {
            "change"
        } else {
            "changes"
        },
        report.sent,
        if report.sent == 1 {
            "change"
        } else {
            "changes"
        }
    );
    let mut text = format!("{outcome}\n{changes}");
    if !report.complete
        && report
            .traversal
            .as_ref()
            .is_some_and(|s| s.discovery_expired)
    {
        text.push_str("\nStopped looking for more stores; transfers already started kept running.");
    }
    text
}

fn counted(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

fn summary(report: &crate::mesh::jobs::Report) -> String {
    let mut text = if report.cohort.is_empty() && report.complete {
        guidance("Sync complete: no enrolled peers to sync with. Pair with linn sync:pair.")
    } else if report.complete {
        format!(
            "Sync complete across {}, including this peer.",
            counted(report.cohort.len(), "peer", "peers")
        )
    } else {
        format!(
            "Sync {}: collected from {}/{} peers; distributed to {}/{} peers (includes this peer).",
            if report.unavailable_only() {
                "partial"
            } else {
                "incomplete"
            },
            report.collected.len(),
            report.cohort.len(),
            report.distributed.len(),
            report.cohort.len()
        )
    };
    if !report.complete
        && report
            .traversal
            .as_ref()
            .is_some_and(|state| state.discovery_expired)
    {
        text.push_str(
            "\nThe discovery window expired; admitted work retained its progress deadlines.",
        );
    }
    if let Some(state) = &report.traversal {
        for (source, target) in &state.no_known_direct_routes {
            let source = crate::mesh::names::reference(source, &report.names);
            let target = crate::mesh::names::reference(target, &report.names);
            text.push_str(&format!(
                "\nPeer {source}: no known direct route to peer {target}."
            ));
        }
    }
    if report.received == 0 {
        text.push_str("\nNo changes applied to this store.");
    } else {
        text.push_str(&format!(
            "\n{} {} applied to this store (records and deletions).",
            report.received,
            if report.received == 1 {
                "change"
            } else {
                "changes"
            }
        ));
    }
    text.push_str(&format!(
        "\n{} {} sent.",
        report.sent,
        if report.sent == 1 {
            "change"
        } else {
            "changes"
        }
    ));
    text
}
fn render_report(report: &crate::mesh::jobs::Report) -> Result<()> {
    let style = super::presentation::current().out;
    let details = sync_details();
    let text = if !details {
        human_summary(report)
    } else {
        summary(report)
    };
    let complete = report.complete;
    let label = if complete {
        "Sync complete"
    } else if report.unavailable_only() {
        "Sync partial"
    } else {
        "Sync incomplete"
    };
    outln!(
        "{}{}",
        if complete {
            style.success(label)
        } else if report.unavailable_only() {
            style.warning(label)
        } else {
            style.error(label)
        },
        &text[label.len()..]
    );
    if !report.complete {
        super::allow_closed_pipe(report_diagnostics(
            report,
            super::presentation::current().err,
            details,
            &mut std::io::stderr().lock(),
        ))?;
    }
    Ok(())
}

fn report_diagnostics(
    report: &crate::mesh::jobs::Report,
    err: super::presentation::Style,
    details: bool,
    out: &mut impl Write,
) -> std::io::Result<()> {
    for peer in &report.cohort {
        let collected = report.collected.contains(peer);
        let distributed = report.distributed.contains(peer);
        if (!collected || !distributed)
            && (details || !report.failures.iter().any(|f| &f.peer == peer))
        {
            if !details {
                if let Some(name) = crate::mesh::names::label(peer, &report.names) {
                    write!(out, "{name}: ")?;
                }
                writeln!(
                    out,
                    "{} receiving {}; sharing {} ({})",
                    err.warning("Sync unfinished:"),
                    if collected { "complete" } else { "incomplete" },
                    if distributed {
                        "complete"
                    } else {
                        "incomplete"
                    },
                    err.quiet(peer)
                )?;
                continue;
            }
            let peer = crate::mesh::names::reference(peer, &report.names);
            writeln!(
                out,
                "Peer ID {peer}: collection {}; distribution {}.",
                if collected {
                    "complete"
                } else {
                    "not completed"
                },
                if distributed {
                    "complete"
                } else {
                    "not completed"
                }
            )?;
        }
    }
    let mut unreachable = std::collections::HashSet::new();
    for failure in &report.failures {
        if !details {
            if failure.kind == crate::mesh::failure::Kind::Offline
                && !unreachable.insert(&failure.peer)
            {
                continue;
            }

            let text = styled_failure(err, failure);
            if let Some(name) = crate::mesh::names::label(&failure.peer, &report.names) {
                writeln!(out, "{name}: {text}")?;
            } else {
                writeln!(out, "{text}")?;
            }
            continue;
        }
        let kind = serde_json::to_value(failure.kind).expect("failure kind serializes");
        writeln!(
            out,
            "Peer ID {} — {} [{}]: {}",
            crate::mesh::names::reference(&failure.peer, &report.names),
            phase_name(failure.phase),
            kind.as_str().unwrap(),
            failure.message
        )?;
        use crate::mesh::failure::Kind;
        match failure.kind {
            Kind::Publication => writeln!(
                out,
                "{}",
                guidance("Repair publication with linn index:rebuild before retrying.")
            )?,
            Kind::Version => writeln!(
                out,
                "Use compatible Linn versions on both peers before retrying."
            )?,
            Kind::Authentication | Kind::Conflict => writeln!(
                out,
                "{}",
                guidance(
                    "Inspect enrollment with linn sync:status; resolve the authorization or history conflict before retrying."
                )
            )?,
            _ => (),
        }
    }
    writeln!(
        out,
        "{}",
        if !details {
            guidance("Changes kept. Retry with linn sync when peers are available.")
        } else {
            guidance(
                "Accepted partial progress is durable. Retry with linn sync when peers are available.",
            )
        }
    )?;
    Ok(())
}

fn reachability_text(peer: &str, state: &crate::mesh::status::Reachability) -> String {
    use crate::mesh::{failure::Kind, status::Reachability};
    match state {
        Reachability::Failed {
            kind: Kind::Version,
            message,
        } if message == &format!("update linn on peer {peer}, then retry") => {
            "update Linn on this peer, then retry".into()
        }
        Reachability::Failed { message, .. } if message.trim().is_empty() => {
            "connection check failed".into()
        }
        _ => state.to_string(),
    }
}

fn human_reachability(
    peer: &str,
    style: super::presentation::Style,
    state: Option<&crate::mesh::status::Reachability>,
) -> String {
    use crate::mesh::{failure::Kind, status::Reachability};
    let text = sentence_case(
        &state
            .map(|state| reachability_text(peer, state))
            .unwrap_or_else(|| "unknown (not checked)".into()),
    );
    match state {
        Some(Reachability::Reachable) => style.success(&text).into_owned(),
        Some(Reachability::Failed { kind, .. }) if *kind != Kind::Offline => {
            style.error(&text).into_owned()
        }
        _ => style.warning(&text).into_owned(),
    }
}

fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn human_failure(failure: &crate::mesh::jobs::Failure) -> String {
    use crate::mesh::failure::Kind;
    if failure.kind == Kind::Offline {
        return format!("Unreachable peer ({})", failure.peer);
    }
    if failure.kind == Kind::Version
        && failure.message == format!("update linn on peer {}, then retry", failure.peer)
    {
        return format!("Update Linn on this peer, then retry. ({})", failure.peer);
    }
    let message = failure.message.replace(['\n', '\r'], " ");
    let reason = message.trim().trim_end_matches('.');
    let reason = if reason.is_empty() {
        "Sync failed"
    } else {
        reason
    };
    let recovery = match failure.kind {
        Kind::Publication => " Run linn index:rebuild before retrying.",
        Kind::Version => " Use compatible Linn versions on both peers.",
        Kind::Authentication | Kind::Conflict => " Check enrollment with linn sync:status.",
        _ => "",
    };
    let recovery = guidance(recovery);
    format!("{}.{recovery} ({})", sentence_case(reason), failure.peer)
}

fn styled_failure(
    style: super::presentation::Style,
    failure: &crate::mesh::jobs::Failure,
) -> String {
    let text = human_failure(failure);
    let suffix = format!(" ({})", failure.peer);
    let message = &text[..text.len() - suffix.len()];
    let message = if failure.kind == crate::mesh::failure::Kind::Offline {
        style.warning(message)
    } else {
        style.error(message)
    };
    format!("{message} ({})", style.quiet(&failure.peer))
}

fn transport_text(
    style: super::presentation::Style,
    transport: &crate::mesh::status::Transport,
) -> String {
    let ready = if transport.ready { "ready" } else { "stopped" };
    let relay = if transport.relay_connected {
        "connected"
    } else {
        "disconnected"
    };
    let discovery = if transport.local_discovery {
        "ready"
    } else {
        "unavailable"
    };
    if style.0 {
        format!(
            "{} {ready}\n{} {relay}\n{} {discovery}",
            style.title("Local transport:"),
            style.title("Relay:"),
            style.title("Local discovery:")
        )
    } else {
        format!("Local transport: {ready}; relay {relay}; local discovery {discovery}.")
    }
}

// @ref LLP 0009#transient-progress
fn progress_prefix(line: &str, budget: usize) -> &str {
    let mut used = 0;
    for (offset, grapheme) in line.grapheme_indices(true) {
        let width = UnicodeWidthStr::width(grapheme);
        if width > budget - used {
            return &line[..offset];
        }
        used += width;
    }
    line
}

fn peer_text(
    style: super::presentation::Style,
    member: &str,
    reachability: &str,
    local: bool,
) -> String {
    if style.0 {
        format!(
            "  {} ({})",
            if local {
                style.title("This store").into_owned()
            } else {
                sentence_case(reachability)
            },
            style.quiet(member)
        )
    } else if local {
        format!("  {member} (this store)")
    } else {
        format!("  {member}: {reachability}")
    }
}

fn named_peer_text(
    style: super::presentation::Style,
    peer: &str,
    reachability: &str,
    local: bool,
    names: &crate::mesh::names::Names,
    show_named_id: bool,
) -> String {
    let Some(name) = crate::mesh::names::label(peer, names) else {
        if style.0 && !show_named_id {
            // Compact lines are transient progress, including the unnamed-ID fallback.
            return format!("  {} ({peer})", sentence_case(reachability));
        }
        return peer_text(style, peer, reachability, local);
    };
    if style.0 {
        let state = if local {
            style.title("This store").into_owned()
        } else {
            sentence_case(reachability)
        };
        if show_named_id {
            format!("  {name}: {state} ({})", style.quiet(peer))
        } else {
            format!("  {name}: {state}")
        }
    } else {
        format!(
            "  {peer}: {name}; {}",
            if local { "this store" } else { reachability }
        )
    }
}

fn checked_peer_text(
    style: super::presentation::Style,
    probe: &crate::mesh::status::Probe,
) -> String {
    let line = named_peer_text(
        style,
        &probe.peer,
        &reachability_text(&probe.peer, &probe.result),
        false,
        &probe.names,
        false,
    );
    line.strip_prefix("  ").unwrap_or(&line).to_owned()
}

fn local_peer_heading(
    style: super::presentation::Style,
    peer: &str,
    names: &crate::mesh::names::Names,
    listed: bool,
) -> String {
    let name = crate::mesh::names::label(peer, names);
    if style.0 && listed {
        return name.map_or_else(|| "This store".into(), |name| format!("This store: {name}"));
    }
    if style.0 {
        let identity = name.map_or_else(
            || style.quiet(peer).into_owned(),
            |name| format!("{name} ({})", style.quiet(peer)),
        );
        format!("This store: {identity}")
    } else {
        let suffix = name.map_or_else(String::new, |name| format!(" ({name})"));
        format!("This store's peer ID: {peer}{suffix}")
    }
}

fn mesh_diagnostic(output: &Output, json: bool) -> Option<String> {
    match output {
        Output::Changed {
            initial_sync_error: Some(error),
            ..
        } => Some(format!(
            "Joined the mesh; initial sync failed: {error}. Retry with {} sync.",
            super::presentation::command()
        )),
        Output::Status(_) if json && !output.successful() => {
            Some("Connection check failed. Use compatible Linn versions on both peers.".into())
        }
        Output::Synced(_)
        | Output::Changed {
            initial_sync: Some(_),
            ..
        } if json && !output.successful() => Some(guidance(
            "Sync incomplete; accepted partial progress is durable. Inspect the JSON report for peer failures and retry with linn sync.",
        )),
        _ => None,
    }
}

pub(super) fn membership(status: &crate::mesh::pairing::Status) -> Result<()> {
    let style = super::presentation::current().out;
    if let Some(endpoint) = &status.endpoint {
        outln!(
            "{}",
            local_peer_heading(style, endpoint, &status.names, false)
        );
    }
    if let Some(head) = &status.head
        && !style.0
    {
        outln!("Membership revision: {head}");
    }
    Ok(())
}

pub(super) fn paired(starting: bool) -> Result<()> {
    let style = super::presentation::current().out;
    outln!(
        "{}",
        style.success(if style.0 {
            "Pairing complete"
        } else {
            "This store joined the mesh."
        })
    );
    if !starting {
        outln!(
            "{}",
            guidance("Run linn sync to exchange records and deletions.")
        );
    }
    Ok(())
}

pub(super) fn render(output: Output, json: bool) -> Result<()> {
    if let Some(message) = mesh_diagnostic(&output, json) {
        diagnostic!("{message}");
    }
    if json {
        outln!("{}", serde_json::to_string(&output)?);
        return Ok(());
    }
    let style = super::presentation::current().out;
    match output {
        Output::Synced(report) => render_report(&report)?,
        Output::Invitation {
            token,
            invitation,
            expires,
            members,
        } => {
            diagnostic!(
                "{}",
                super::presentation::current().err.warning(PAIR_NOTICE)
            );
            let expiry = i64::try_from(expires)
                .ok()
                .and_then(|t| time::OffsetDateTime::from_unix_timestamp(t).ok())
                .and_then(|t| {
                    t.format(&time::format_description::well_known::Rfc3339)
                        .ok()
                })
                .unwrap_or_else(|| format!("Unix time {expires}"));
            let err = super::presentation::current().err;
            diagnostic!(
                "{} {invitation}\n{} {expiry} (single use)\n{}",
                err.title(if err.0 {
                    "Invitation:"
                } else {
                    "Invitation ID:"
                }),
                err.title("Expires:"),
                err.title(if err.0 {
                    "Known peers:"
                } else {
                    "Known peer IDs (store instances, not machines):"
                })
            );
            for member in members {
                if err.0 {
                    diagnostic!("  Known peer ({member})");
                } else {
                    diagnostic!("  {member}");
                }
            }
            diagnostic!("{}", err.title("On the other installation, run linn sync:pair --join and paste the invitation token."));
            if super::presentation::current().out.0 {
                outln!(
                    "\n{}",
                    super::presentation::current()
                        .out
                        .title("Invitation token:")
                );
            }
            outln!("{token}");
        }
        Output::Status(status) => {
            if let Some(endpoint) = status.endpoint {
                outln!(
                    "{}",
                    local_peer_heading(
                        style,
                        &endpoint,
                        &status.names,
                        status.members.contains(&endpoint)
                    )
                );
                if let Some(service) = status.service {
                    outln!("{} {service}", style.title("Mesh service:"));
                }
                if let Some(head) = status.head {
                    if !style.0 {
                        outln!("Membership revision: {head}");
                    }
                } else {
                    outln!(
                        "{}",
                        style.warning(if style.0 {
                            "Pairing incomplete."
                        } else {
                            "Enrollment incomplete."
                        })
                    );
                }
                if status.conflict {
                    outln!(
                        "{}",
                        style.error(if style.0 {
                            "Sync blocked: membership histories conflict."
                        } else {
                            "Conflicting signed histories; network authorization suspended."
                        })
                    );
                }
                if status.pending_leave {
                    outln!(
                        "{}", style.warning(&if style.0 { guidance("Leaving paused: sync is disabled locally. Retry with linn sync:leave when the service is available.") } else { guidance("Local transport disabled; remote revocation outstanding. Retry linn sync:leave when the service is available.") })
                    );
                } else if !status.enabled {
                    outln!(
                        "{}",
                        style.warning(if style.0 {
                            "Sync disabled on this store."
                        } else {
                            "Local transport disabled."
                        })
                    );
                }
                outln!("{}", transport_text(style, &status.transport));
                if let Some(error) = status.transport.error {
                    diagnostic!(
                        "{}",
                        super::presentation::current().err.error(&format!(
                            "{}: {error}",
                            if super::presentation::current().err.0 {
                                "Connection error"
                            } else {
                                "Transport"
                            }
                        ))
                    );
                }
                outln!(
                    "{}",
                    style.labelled(if style.0 {
                        "Peers:"
                    } else {
                        "Peers (IDs identify store instances, not machines):"
                    })
                );
                style.gap()?;
                for member in status.members {
                    let state = status.reachability.as_ref().and_then(|r| r.get(&member));
                    let reachability = if style.0 {
                        human_reachability(&member, style, state)
                    } else {
                        state
                            .map(|state| reachability_text(&member, state))
                            .unwrap_or_else(|| "unknown (not checked)".into())
                    };
                    outln!(
                        "{}",
                        named_peer_text(
                            style,
                            &member,
                            &reachability,
                            member == endpoint,
                            &status.names,
                            true,
                        )
                    );
                }
                if status.reachability.is_none() {
                    outln!(
                        "{}",
                        style.quiet(&if style.0 {
                            guidance("Check connections: linn sync:status --check")
                        } else {
                            guidance("Use linn sync:status --check to check peer transport reachability.")
                        })
                    );
                } else {
                    outln!(
                        "{}", style.quiet(if style.0 { "Connections checked; a successful sync is not guaranteed." } else { "Reachability confirms membership authentication at check time; it does not guarantee a successful sync." })
                    );
                }
            } else {
                outln!(
                    "{}",
                    guidance("This store has not joined a mesh. Pair with linn sync:pair.")
                );
            }
        }
        Output::Changed {
            operation,
            status,
            initial_sync,
            initial_sync_error,
        } => {
            use crate::mesh::pairing::Change;
            match operation {
                Change::Paired => paired(initial_sync.is_some() || initial_sync_error.is_some())?,
                Change::Revoked => outln!("{}", style.success(if style.0 { "Peer removed. Offline peers will learn this when they reconnect." } else { "Peer revoked from the mesh. Offline peers learn the revocation when they reconnect." })),
                Change::Left => {
                    outln!(
                        "{}",
                        style.title(if style.0 { "Sync disabled on this store." } else { "This store's peer transport is disabled." })
                    );
                    if status.pending_leave {
                        outln!(
                            "{}", style.warning(&if style.0 { guidance("Leaving paused. Retry with linn sync:leave when the service is available.") } else { guidance("Remote revocation is outstanding. Retry linn sync:leave when the service is available.") })
                        );
                    } else {
                        outln!(
                            "{}",
                            style.success(if style.0 { "Left the mesh." } else { "This store's peer ID has been revoked from the mesh." })
                        );
                    }
                }
                Change::Cancelled => outln!("{}", style.success("Unused invitation cancelled.")),
                Change::IdentityReset => {
                    if style.0 { outln!("{}\nRecords and deletions kept. Pair again with {} sync:pair.", style.success("Identity reset"),super::presentation::command()); }
                    else { outln!("{}",guidance("This store's identity and local enrollment were removed. Records and deletions were preserved. Enroll as a new peer with linn sync:pair.")); }
                },
            }
            membership(&status)?;
            if let Some(report) = initial_sync {
                render_report(&report)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn checked_progress_omits_redundant_ids_only_for_named_human_peers() {
        use super::super::presentation::Style;
        use crate::mesh::{
            names::Names,
            status::{Probe, Reachability},
        };
        let id = format!("a3f9{}", "0".repeat(60));
        let other = format!("b123{}", "0".repeat(60));
        let mut probe = Probe {
            peer: id.clone(),
            result: Reachability::Reachable,
            names: Names::from([
                (id.clone(), "agent@macbook".into()),
                (other, "agent@macbook".into()),
            ]),
        };
        assert_eq!(
            checked_peer_text(Style(true), &probe),
            "agent@macbook (A3F9): Reachable (membership authenticated)"
        );
        let plain = checked_peer_text(Style(false), &probe);
        assert!(plain.starts_with(&format!("{id}:")));
        assert!(plain.contains("agent@macbook (A3F9)"));
        probe.names.clear();
        assert!(checked_peer_text(Style(true), &probe).contains(&id));
    }

    #[test]
    fn local_heading_keeps_ids_when_no_member_row_will_show_them() {
        use super::super::presentation::Style;
        use crate::mesh::names::Names;
        let id = "a".repeat(64);
        let names = Names::from([(id.clone(), "agent@macbook".into())]);
        assert_eq!(
            local_peer_heading(Style(true), &id, &names, true),
            "This store: agent@macbook"
        );
        assert!(local_peer_heading(Style(true), &id, &names, false).contains(&id));
        assert!(
            local_peer_heading(Style(false), &id, &names, true)
                .starts_with(&format!("This store's peer ID: {id}"))
        );
        assert_eq!(
            local_peer_heading(Style(true), &id, &Names::new(), true),
            "This store"
        );
        assert!(local_peer_heading(Style(true), &id, &Names::new(), false).contains(&id));
    }

    #[test]
    fn named_peers_keep_full_ids_and_plain_id_first_layout() {
        let a = format!("a3f9{}", "0".repeat(60));
        let b = format!("b123{}", "0".repeat(60));
        let names = crate::mesh::names::Names::from([
            (a.clone(), "agent@macbook".into()),
            (b, "agent@macbook".into()),
        ]);
        let human = named_peer_text(
            super::super::presentation::Style(true),
            &a,
            "reachable",
            false,
            &names,
            true,
        );
        assert!(human.contains("agent@macbook (A3F9)"));
        assert!(human.contains(&a));
        let plain = named_peer_text(
            super::super::presentation::Style(false),
            &a,
            "reachable",
            false,
            &names,
            true,
        );
        assert!(plain.starts_with(&format!("  {a}:")));
        assert!(plain.contains("agent@macbook (A3F9)"));
        assert_eq!(
            named_peer_text(
                super::super::presentation::Style(false),
                &a,
                "reachable",
                false,
                &Default::default(),
                true,
            ),
            peer_text(
                super::super::presentation::Style(false),
                &a,
                "reachable",
                false
            )
        );
    }

    use super::*;
    use crate::mesh::{
        jobs::{Phase, Report},
        status::Job,
    };

    #[test]
    fn human_sync_reports_local_changes_without_claiming_global_freshness() {
        let mut report = Report {
            cohort: vec!["local".into(), "remote".into()],
            complete: true,
            ..Default::default()
        };
        assert_eq!(
            human_summary(&report),
            "Sync complete\n1 peer synced.\n0 changes applied, 0 changes sent."
        );
        report.complete = false;
        report.received = 1;
        let text = human_summary(&report);
        assert!(text.starts_with("Sync incomplete\n"));
        assert!(text.contains("1 change applied, 0 changes sent."));
        assert!(!text.contains("up to date"));
    }

    #[test]
    fn compact_sync_is_independent_of_stream_color_and_counter_updates() {
        use crate::mesh::{failure::Kind, jobs::Failure, status::Progress};
        let mut job = Job {
            id: String::new(),
            phase: Phase::Collecting,
            sharing_started: false,
            indexing: false,
            report: Report {
                cohort: vec!["local".into(), "remote".into()],
                collected: vec!["local".into()],
                distributed: vec!["local".into()],
                failures: [Phase::Collecting, Phase::Distributing]
                    .into_iter()
                    .map(|phase| Failure {
                        peer: "remote".into(),
                        phase,
                        kind: Kind::Offline,
                        message: "offline".into(),
                    })
                    .collect(),
                ..Default::default()
            },
        };
        for color in [false, true] {
            let mut output = Vec::new();
            report_diagnostics(
                &job.report,
                super::super::presentation::Style(color),
                false,
                &mut output,
            )
            .unwrap();
            let text = String::from_utf8(output).unwrap();
            assert_eq!(text.contains('\x1b'), color);
            assert_eq!(text.matches("remote").count(), 1);
            assert!(text.contains("Changes kept"));
        }
        for details in [false, true] {
            let mut renderer = ProgressRenderer::new(false);
            renderer.details = details;
            let mut output = Vec::new();
            for received in [239, 256, 555] {
                job.report.received = received;
                let (phase, line) = renderer.format_progress(&Progress::Sync(job.clone()));
                renderer
                    .draw(&line, phase, std::time::Instant::now(), None, &mut output)
                    .unwrap();
            }
            let text = String::from_utf8(output).unwrap();
            assert_eq!(text.lines().count(), if details { 3 } else { 1 });
            assert_eq!(text.contains("includes this peer"), details);
        }
    }

    #[test]
    fn unfinished_peer_has_one_identity_and_a_styled_status() {
        let id = "a".repeat(64);
        let mut report = Report {
            cohort: vec![id.clone()],
            ..Default::default()
        };
        report.names.insert(id.clone(), "user@host".into());
        for collision in [false, true] {
            if collision {
                report.names.insert("b".repeat(64), "user@host".into());
            }
            for color in [false, true] {
                let mut out = Vec::new();
                report_diagnostics(
                    &report,
                    super::super::presentation::Style(color),
                    false,
                    &mut out,
                )
                .unwrap();
                let text = String::from_utf8(out).unwrap();
                assert!(text.starts_with(if collision {
                    "user@host (AAAA): "
                } else {
                    "user@host: "
                }));
                assert_eq!(text.matches(&id).count(), 1);
                assert_eq!(text.contains(&format!("\x1b[2m{id}")), color);
                assert!(!text.contains("))"));
            }
        }
    }

    #[test]
    fn json_errors_describe_only_the_operation_that_failed() {
        use crate::mesh::{
            failure::Kind,
            pairing::{Change, Status},
            status::Reachability,
        };
        let mut status:Status=serde_json::from_value(serde_json::json!({"enabled":true,"pending_leave":false,"conflict":false,"members":[],"revoked":[]})).unwrap();
        status.reachability = Some(
            [(
                "peer".into(),
                Reachability::Failed {
                    kind: Kind::Version,
                    message: "upgrade".into(),
                },
            )]
            .into(),
        );
        let check = Output::Status(status.clone());
        assert!(!check.successful());
        let text = mesh_diagnostic(&check, true).unwrap();
        assert!(text.contains("Connection check") && !text.contains("Sync incomplete"));
        let paired = Output::Changed {
            operation: Change::Paired,
            status,
            initial_sync: None,
            initial_sync_error: Some(Box::new(crate::error::ApplicationError::new(
                Error::Invalid("timeout".into()),
                true,
            ))),
        };
        assert!(!paired.successful());
        let text = mesh_diagnostic(&paired, true).unwrap();
        assert!(text.contains("initial sync failed: timeout") && !text.contains("JSON report"));
        assert_eq!(mesh_diagnostic(&paired, false).unwrap(), text);
        let failed = Output::Synced(Report::default());
        assert!(
            mesh_diagnostic(&failed, true)
                .unwrap()
                .contains("Sync incomplete")
        );
        assert!(mesh_diagnostic(&failed, false).is_none());
    }

    #[test]
    fn human_failures_are_single_line_and_keep_recovery_advice() {
        let mut failure = crate::mesh::jobs::Failure {
            peer: "remote".into(),
            phase: Phase::Collecting,
            kind: crate::mesh::failure::Kind::Offline,
            message: "protocol details".into(),
        };
        assert_eq!(human_failure(&failure), "Unreachable peer (remote)");
        use crate::mesh::failure::Kind;
        failure.kind = Kind::Version;
        failure.message = "update linn on peer remote, then retry".into();
        assert_eq!(
            human_failure(&failure),
            "Update Linn on this peer, then retry. (remote)"
        );
        failure.kind = Kind::Timeout;
        failure.message.clear();
        assert!(human_failure(&failure).starts_with("Sync failed."));
        failure.kind = crate::mesh::failure::Kind::Publication;
        failure.message = "publication\nfailed.".into();
        assert_eq!(
            human_failure(&failure),
            "Publication failed. Run linn index:rebuild before retrying. (remote)"
        );
    }

    #[test]
    fn human_progress_keeps_transfer_counters_in_every_phase() {
        let mut job = Job {
            id: String::new(),
            sharing_started: false,
            indexing: false,
            phase: Phase::Collecting,
            report: Report {
                sent: 6,
                received: 5,
                ..Default::default()
            },
        };
        assert_eq!(
            human_progress_line(&job),
            "Receiving changes (changes: 6 sent / 5 received)"
        );
        job.sharing_started = true;
        job.report.cohort = vec!["local".into(), "remote".into()];
        job.report.collected.push("local".into());
        assert!(progress_line(&job).starts_with("Collecting: 1/2"));
        assert!(human_progress_line(&job).starts_with("Sharing changes"));
        job.sharing_started = false;
        let old = serde_json::to_value(&job).unwrap();
        assert!(old.get("indexing").is_none());
        assert!(!serde_json::from_value::<Job>(old).unwrap().indexing);
        job.indexing = true;
        assert_eq!(
            human_progress_line(&job),
            "Indexing received changes (changes: 6 sent / 5 received)"
        );
        assert!(progress_line(&job).contains("indexing received changes"));
        job.indexing = false;
        job.phase = Phase::Complete;
        assert_eq!(
            human_progress_line(&job),
            "Finishing sync (changes: 6 sent / 5 received)"
        );
    }

    #[test]
    fn peer_colors_follow_semantics_and_keep_ids_dim() {
        use super::super::presentation::Style;
        use crate::mesh::{failure::Kind, status::Reachability};
        assert_eq!(
            human_reachability("peer", Style(true), Some(&Reachability::Reachable)),
            "\x1b[32mReachable (membership authenticated)\x1b[0m"
        );
        assert_eq!(
            human_reachability("peer", Style(true), None),
            "\x1b[33mUnknown (not checked)\x1b[0m"
        );
        let failure = Reachability::Failed {
            kind: Kind::Authentication,
            message: "not authorized".into(),
        };
        assert_eq!(
            human_reachability("peer", Style(true), Some(&failure)),
            "\x1b[31mNot authorized\x1b[0m"
        );
        assert_eq!(
            human_reachability("peer", Style(false), Some(&failure)),
            "Not authorized"
        );
        let failure = crate::mesh::jobs::Failure {
            peer: "Ab09".into(),
            phase: Phase::Collecting,
            kind: Kind::Offline,
            message: String::new(),
        };
        assert_eq!(
            styled_failure(Style(true), &failure),
            "\x1b[33mUnreachable peer\x1b[0m (\x1b[2mAb09\x1b[0m)"
        );
        assert_eq!(
            styled_failure(Style(false), &failure),
            "Unreachable peer (Ab09)"
        );
    }

    #[test]
    fn human_status_uses_sentence_case_without_changing_identifiers() {
        assert_eq!(
            sentence_case("reachable (membership authenticated)"),
            "Reachable (membership authenticated)"
        );
        assert_eq!(
            sentence_case("unknown: TLS handshake failed"),
            "Unknown: TLS handshake failed"
        );
        assert_eq!(sentence_case(""), "");
        let id = "aB09";
        let text = peer_text(super::super::presentation::Style(true), id, "", true);
        assert!(text.contains("This store"));
        assert!(text.ends_with("aB09\x1b[0m)"));
    }

    #[test]
    fn human_status_prioritizes_state_while_plain_status_keeps_its_format() {
        use super::super::presentation::Style;
        let transport = crate::mesh::status::Transport {
            ready: true,
            relay_connected: false,
            local_discovery: true,
            ..Default::default()
        };
        assert_eq!(
            super::transport_text(Style(false), &transport),
            "Local transport: ready; relay disconnected; local discovery ready."
        );
        let human = super::transport_text(Style(true), &transport)
            .replace("\x1b[1m", "")
            .replace("\x1b[0m", "");
        assert_eq!(
            human,
            "Local transport: ready\nRelay: disconnected\nLocal discovery: ready"
        );
        let id = "a".repeat(64);
        assert_eq!(
            super::peer_text(Style(false), &id, "unknown (not checked)", false),
            format!("  {id}: unknown (not checked)")
        );
        assert_eq!(
            super::peer_text(Style(false), &id, "", true),
            format!("  {id} (this store)")
        );
        let human = super::peer_text(Style(true), &id, "unknown (not checked)", false)
            .replace("\x1b[1m", "")
            .replace("\x1b[2m", "")
            .replace("\x1b[0m", "");
        assert_eq!(human, format!("  Unknown (not checked) ({id})"));
    }
    #[test]
    fn peer_phase_counts_do_not_imply_record_changes() {
        let report = Report {
            cohort: vec!["local".into(), "remote".into()],
            collected: vec!["local".into(), "remote".into()],
            distributed: vec!["local".into(), "remote".into()],
            complete: true,
            ..Default::default()
        };
        let text = summary(&report);
        assert!(text.contains("across 2 peers"));
        assert!(text.contains("No changes applied to this store"));
        assert!(!text.contains("up to date"));
        let line = progress_line(&Job {
            id: String::new(),
            sharing_started: false,
            indexing: false,
            phase: Phase::Collecting,
            report,
        });
        assert!(line.contains("Collecting: 2/2 peers"));
        assert!(line.contains("includes this peer"));
        assert!(line.contains("changes applied here: 0"));
    }

    #[test]
    fn incomplete_and_unpaired_summaries_are_distinct() {
        let mut report = Report {
            complete: true,
            ..Default::default()
        };
        assert!(summary(&report).contains("no enrolled peers"));
        report.cohort.push("local".into());
        assert!(!human_summary(&report).contains("sync:pair"));
        assert!(!summary(&report).contains("sync:pair"));
        report.cohort = vec!["local".into(), "offline".into()];
        report.collected = vec!["local".into()];
        report.complete = false;
        report.received = 3;
        let text = summary(&report);
        assert!(text.contains("Sync incomplete"));
        assert!(text.contains("1/2 peers"));
        assert!(text.contains("3 changes applied to this store (records and deletions)"));
    }
}

#[cfg(test)]
mod progress_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[derive(Default)]
    struct Screen {
        row: Vec<u8>,
        column: usize,
        completed: Vec<String>,
        flushes: usize,
    }
    impl Write for Screen {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i..].starts_with(b"\x1b[2K") {
                    self.row.clear();
                    i += 4;
                    continue;
                }
                match bytes[i] {
                    b'\r' => self.column = 0,
                    b'\n' => {
                        self.completed
                            .push(String::from_utf8(self.row.clone()).unwrap());
                        self.row.clear();
                        self.column = 0;
                    }
                    byte => {
                        self.row.resize(self.row.len().max(self.column + 1), b' ');
                        self.row[self.column] = byte;
                        self.column += 1;
                    }
                }
                i += 1;
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }
    #[test]
    fn spinner_advances_without_events_and_stops_after_finish() {
        let now = Instant::now();
        let mut renderer = ProgressRenderer::new(true);
        renderer.message = Some((1, "Receiving changes (changes: 6 sent / 5 received)".into()));
        let mut screen = Screen::default();
        renderer.spin(now, Some(80), &mut screen).unwrap();
        assert!(screen.row.starts_with("⠋ Receiving changes".as_bytes()));
        renderer
            .spin(now + Duration::from_millis(200), Some(80), &mut screen)
            .unwrap();
        assert!(screen.row.starts_with("⠙ Receiving changes".as_bytes()));
        renderer.clear(Some(80), &mut screen).unwrap();
        renderer
            .spin(now + Duration::from_secs(1), Some(80), &mut screen)
            .unwrap();
        assert!(screen.row.is_empty());
        for (interactive, width) in [(false, Some(80)), (true, None)] {
            let mut renderer = ProgressRenderer::new(interactive);
            renderer.message = Some((1, "Waiting".into()));
            let mut output = Vec::new();
            renderer.spin(now, width, &mut output).unwrap();
            assert!(output.is_empty());
        }
    }

    #[test]
    fn detailed_terminal_keeps_long_lines_and_compact_phases_start_with_a_frame() {
        let now = Instant::now();
        let mut detailed = ProgressRenderer::with_details(true, true);
        let mut out = Vec::new();
        let message = format!("{} 3 reached, 0 contacts pending", "x".repeat(90));
        detailed
            .present(1, &message, now, Some(80), &mut out)
            .unwrap();
        detailed.clear(Some(80), &mut out).unwrap();
        assert_eq!(out, format!("{message}\n").as_bytes());
        let mut compact = ProgressRenderer::new(true);
        let mut screen = Screen::default();
        compact
            .present(1, "First", now, Some(80), &mut screen)
            .unwrap();
        assert_eq!(screen.row, "⠋ First".as_bytes());
        compact
            .present(2, "Next", now, Some(80), &mut screen)
            .unwrap();
        assert_eq!(screen.row, "⠙ Next".as_bytes());
    }

    #[test]
    fn braille_spinner_cycles_and_fits_a_narrow_terminal() {
        let mut renderer = ProgressRenderer::new(true);
        renderer.message = Some((1, "Waiting".into()));
        let mut output = Vec::new();
        let now = Instant::now();
        for (index, frame) in ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏", "⠋"]
            .iter()
            .enumerate()
        {
            output.clear();
            renderer
                .spin(
                    now + Duration::from_millis(index as u64 * 200),
                    Some(2),
                    &mut output,
                )
                .unwrap();
            assert_eq!(
                String::from_utf8(output.clone()).unwrap(),
                format!("\r\x1b[2K{frame}")
            );
        }
    }

    #[test]
    fn shorter_progress_and_completion_do_not_leave_suffixes_or_erase_results() {
        let mut renderer = ProgressRenderer::new(true);
        let mut screen = Screen::default();
        let now = Instant::now();
        renderer
            .draw("Collecting: 12/20 peers", 1, now, Some(80), &mut screen)
            .unwrap();
        renderer
            .draw("Done", 2, now, Some(80), &mut screen)
            .unwrap();
        assert_eq!(screen.row, b"Done");
        renderer.clear(Some(80), &mut screen).unwrap();
        assert!(screen.row.is_empty());
        assert_eq!(screen.column, 0);
        assert_eq!(screen.flushes, 3);
        writeln!(screen, "Result\nWarning").unwrap();
        renderer.clear(Some(80), &mut screen).unwrap();
        assert_eq!(screen.completed, ["Result", "Warning"]);
        assert_eq!(screen.flushes, 3);
    }
    #[test]
    fn updates_are_coalesced_but_phase_changes_are_immediate() {
        let mut renderer = ProgressRenderer::new(true);
        let mut screen = Screen::default();
        let now = Instant::now();
        renderer.draw("one", 1, now, Some(40), &mut screen).unwrap();
        renderer
            .draw(
                "two",
                1,
                now + Duration::from_millis(50),
                Some(40),
                &mut screen,
            )
            .unwrap();
        assert_eq!(screen.row, b"one");
        renderer
            .draw(
                "three",
                1,
                now + Duration::from_millis(200),
                Some(40),
                &mut screen,
            )
            .unwrap();
        assert_eq!(screen.row, b"three");
        renderer
            .draw(
                "final",
                2,
                now + Duration::from_millis(201),
                Some(40),
                &mut screen,
            )
            .unwrap();
        assert_eq!(screen.row, b"final");
        renderer.clear(Some(40), &mut screen).unwrap();
    }
    #[test]
    fn resize_keeps_human_phases_without_logging_frames_or_counter_updates() {
        use crate::mesh::{
            jobs::{Phase, Report},
            status::{Job, Progress, Traversal},
        };
        let mut renderer = ProgressRenderer::new(true);
        let mut screen = Screen::default();
        let now = Instant::now();
        let mut job = Job {
            id: String::new(),
            sharing_started: false,
            indexing: false,
            phase: Phase::Collecting,
            report: Report {
                traversal: Some(Box::new(Traversal {
                    discovery_expired: true,
                    no_known_direct_routes: vec![("source".into(), "target".into())],
                    ..Default::default()
                })),
                ..Default::default()
            },
        };
        assert!(!human_summary(&job.report).contains("source"));
        assert!(summary(&job.report).contains("source"));
        renderer.message = Some(renderer.format_progress(&Progress::Sync(job.clone())));
        renderer.spin(now, Some(80), &mut screen).unwrap();
        renderer
            .spin(now + Duration::from_secs(1), Some(40), &mut screen)
            .unwrap();
        for received in [239, 256, 555] {
            job.report.received = received;
            let (phase, line) = renderer.format_progress(&Progress::Sync(job.clone()));
            renderer
                .draw(&line, phase, now, Some(40), &mut screen)
                .unwrap();
        }
        for indexing in [true, false, true, false, true, false] {
            job.indexing = indexing;
            let (phase, line) = renderer.format_progress(&Progress::Sync(job.clone()));
            renderer
                .draw(&line, phase, now, Some(40), &mut screen)
                .unwrap();
        }
        job.phase = Phase::Distributing;
        let (phase, line) = renderer.format_progress(&Progress::Sync(job));
        renderer
            .draw(&line, phase, now, Some(40), &mut screen)
            .unwrap();
        assert_eq!(
            screen.completed,
            [
                "⠋ Receiving changes (changes: 0 sent / 0 received)",
                "Indexing received changes (changes: 0 sent / 555 received)",
                "Receiving changes (changes: 0 sent / 555 received)",
                "Sharing changes (changes: 0 sent / 555 received)"
            ]
        );
    }

    #[test]
    fn identical_status_still_observes_terminal_resize() {
        let mut renderer = ProgressRenderer::new(true);
        let mut screen = Screen::default();
        let now = Instant::now();
        renderer
            .draw("Collecting", 1, now, Some(80), &mut screen)
            .unwrap();
        renderer
            .draw("Collecting", 1, now, Some(20), &mut screen)
            .unwrap();
        assert!(!renderer.active && !renderer.interactive);
        assert_eq!(screen.completed, ["Collecting"]);
        renderer.clear(Some(20), &mut screen).unwrap();
        assert_eq!(screen.completed, ["Collecting"]);
    }
    #[test]
    fn narrow_unknown_and_resized_terminals_never_erase_unowned_rows() {
        let now = Instant::now();
        let mut renderer = ProgressRenderer::new(true);
        let mut screen = Screen::default();
        renderer
            .draw("Collecting peers", 1, now, Some(8), &mut screen)
            .unwrap();
        assert_eq!(screen.row.len(), 7);
        renderer
            .draw("Distributing", 2, now, Some(4), &mut screen)
            .unwrap();
        assert!(!renderer.active && !renderer.interactive);
        assert_eq!(screen.completed, ["Collect", "Distributing"]);
        renderer.clear(Some(4), &mut screen).unwrap();
        for width in [None, Some(0), Some(1)] {
            let mut renderer = ProgressRenderer::new(true);
            let mut output = Vec::new();
            renderer.draw("status", 1, now, width, &mut output).unwrap();
            renderer.clear(width, &mut output).unwrap();
            assert_eq!(output, b"status\n");
        }
        let mut renderer = ProgressRenderer::new(false);
        let mut output = Vec::new();
        renderer
            .draw("status", 1, now, Some(80), &mut output)
            .unwrap();
        renderer
            .draw("status", 1, now, Some(80), &mut output)
            .unwrap();
        renderer.clear(Some(80), &mut output).unwrap();
        assert_eq!(output, b"status\n");
    }
}

#[cfg(test)]
mod checked_progress_color_tests {
    use super::*;
    use crate::mesh::{
        names::Names,
        status::{Probe, Reachability},
    };
    fn probe() -> Probe {
        Probe {
            peer: "a".repeat(64),
            result: Reachability::Reachable,
            names: Names::new(),
        }
    }
    #[test]
    fn version_probe_does_not_repeat_the_peer_id() {
        let mut probe = probe();
        probe.result = Reachability::Failed {
            kind: crate::mesh::failure::Kind::Version,
            message: format!("update linn on peer {}, then retry", probe.peer),
        };
        for color in [true, false] {
            let text = checked_peer_text(super::super::presentation::Style(color), &probe);
            assert_eq!(text.matches(&probe.peer).count(), 1);
            assert!(text.contains("Linn on this peer"));
        }
    }

    #[test]
    fn checked_peers_never_consume_the_indexing_announcement() {
        let mut renderer = ProgressRenderer::new(true);
        let mut out = Vec::new();
        let now = std::time::Instant::now();
        renderer
            .draw("starting", 0, now, Some(80), &mut out)
            .unwrap();
        renderer
            .draw("checking", 1, now, Some(40), &mut out)
            .unwrap();
        out.clear();
        for n in 0..520 {
            let mut peer = probe();
            peer.peer = format!("{n:064x}");
            let (phase, line) =
                renderer.format_progress(&crate::mesh::status::Progress::Checked(peer));
            renderer.draw(&line, phase, now, None, &mut out).unwrap();
        }
        assert_eq!(out.iter().filter(|&&b| b == b'\n').count(), 520);
        assert!(!renderer.indexing_logged);
    }

    #[test]
    fn fallback_progress_remains_uncolored() {
        let text = checked_peer_text(super::super::presentation::Style(true), &probe());
        assert!(
            !text.contains('\x1b'),
            "transient progress contains styling: {text:?}"
        );
    }
    #[test]
    fn width_truncation_cannot_leave_dim_styling_active() {
        let peer = probe();
        let text = checked_peer_text(super::super::presentation::Style(true), &peer);
        let width = text.find(&peer.peer).unwrap() + 8 + 1;
        let mut renderer = ProgressRenderer::new(true);
        let mut painted = Vec::new();
        renderer
            .draw(
                &text,
                1,
                std::time::Instant::now(),
                Some(width),
                &mut painted,
            )
            .unwrap();
        let painted = String::from_utf8(painted).unwrap();
        assert!(
            !painted.contains("\x1b[2m") || painted.contains("\x1b[0m"),
            "truncation left dim styling active: {painted:?}"
        );
    }
}

#[cfg(test)]
mod progress_width_tests {
    use super::*;

    #[test]
    fn clipping_preserves_complete_graphemes_at_column_boundaries() {
        assert_eq!(progress_prefix("abcd", 3), "abc");
        assert_eq!(progress_prefix("界a", 1), "");
        assert_eq!(progress_prefix("界a", 2), "界");
        assert_eq!(progress_prefix("e\u{301}x", 1), "e\u{301}");
        assert_eq!(progress_prefix("👩🏽x", 1), "");
        assert_eq!(progress_prefix("👩🏽x", 2), "👩🏽");
        assert_eq!(progress_prefix("⠋ 界a", 4), "⠋ 界");
        assert_eq!(progress_prefix("x", 0), "");
    }

    #[test]
    fn wide_peer_name_fits_the_terminal_cell_budget() {
        let id = "a".repeat(64);
        let name = format!("{}@host", "界".repeat(12));
        assert!(crate::mesh::names::valid(&name));
        let probe = crate::mesh::status::Probe {
            peer: id.clone(),
            result: crate::mesh::status::Reachability::Reachable,
            names: crate::mesh::names::Names::from([(id, name)]),
        };
        let line = checked_peer_text(super::super::presentation::Style(true), &probe);
        let mut renderer = ProgressRenderer::new(true);
        let mut output = Vec::new();
        let columns = 20;
        renderer
            .draw(
                &line,
                1,
                std::time::Instant::now(),
                Some(columns),
                &mut output,
            )
            .unwrap();
        let output = String::from_utf8(output).unwrap();
        let visible = output.strip_prefix("\r\x1b[2K").unwrap();
        // U+754C is East Asian Wide; every other character here occupies one column.
        let cells: usize = visible.chars().map(|c| if c == '界' { 2 } else { 1 }).sum();
        assert!(
            cells < columns,
            "{cells} display cells exceeded {}-cell budget: {visible:?}",
            columns - 1
        );
    }
}
