//! `canvas`: command-line access to Canvas and Panopto ReCap.
//!
//! This binary is a thin layer: it parses arguments, loads the config,
//! calls the library crates and prints text or `--json`. All logic lives
//! in the libraries so the MCP server behaves the same way. Errors are
//! printed as one plain line with no backtrace, and the exit code is
//! non-zero.

use std::io::Write;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use canvas_core::Config;
use clap::{Parser, Subcommand};
use serde::Serialize;

/// Writes a line to stdout. If stdout is closed (e.g. piped into `head`),
/// exits quietly instead of panicking.
/// Canvas text is third-party, so control characters (terminal escape
/// codes) are removed; newlines and tabs are kept.
macro_rules! out {
    ($($arg:tt)*) => {
        if writeln!(std::io::stdout(), "{}", clean(&format!($($arg)*))).is_err() {
            std::process::exit(0);
        }
    };
}

/// Removes control characters other than newline and tab.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// Read Canvas, download course files and ReCap lectures.
#[derive(Debug, Parser)]
#[command(name = "canvas", version = &**canvas_core::build::VERSION_LINE, about)]
struct Cli {
    /// Print machine-readable JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

/// Top-level commands.
#[derive(Debug, Subcommand)]
enum Command {
    /// Sign in, check or remove the stored browser session.
    #[command(subcommand)]
    Auth(AuthCommand),
    /// Set your university's Canvas and ReCap addresses.
    Setup {
        /// Your Canvas address, e.g. https://canvas.example.edu
        #[arg(long)]
        canvas_url: Option<String>,
        /// Your ReCap (Panopto) address: its host, or any ReCap link.
        #[arg(long)]
        recap_url: Option<String>,
    },
    /// Show the active config file and settings.
    Config,
    /// Check for a newer canvas-cli, and install it with --apply.
    Update {
        /// Pull the newest code and rebuild (`git pull` + `make install`).
        #[arg(long)]
        apply: bool,
    },
    /// Connect canvas-mcp to an agent client.
    #[command(subcommand)]
    Mcp(McpCommand),
    /// List your active courses.
    Courses,
    /// List assignments due soon across your courses, list every assignment
    /// in one course (--all), or read one.
    Assignments {
        /// Assignment to read in full: its Canvas link, or its id or part of
        /// its name (with --course).
        assignment: Option<String>,
        /// How far ahead to look: a number with m, h, d or w.
        #[arg(
            long,
            default_value = "7d",
            value_parser = canvas_api::parse_window,
            conflicts_with_all = ["assignment", "all"]
        )]
        due: chrono::Duration,
        /// Only this course: an id, code or part of the name.
        #[arg(long)]
        course: Option<String>,
        /// Every assignment in --course, dated or not, past or future.
        #[arg(long, requires = "course", conflicts_with = "assignment")]
        all: bool,
    },
    /// List a course's modules and their items.
    Modules {
        /// Course id, code (e.g. ABC1020) or part of the name.
        course: String,
    },
    /// List a course's pages, show one as Markdown, or save them to disk.
    Pages {
        /// Course id, code or part of the name.
        course: String,
        /// Page url slug to show or save (from the list or `modules --json`).
        page: Option<String>,
        /// Save as Markdown files: this page, or every page if none is named.
        #[arg(long)]
        save: bool,
        /// With --save, write here instead of the configured download_root.
        #[arg(long, requires = "save")]
        root: Option<std::path::PathBuf>,
    },
    /// Show a course's readings (books, articles, links, videos) by lecture.
    Readings {
        /// Course id, code or part of the name.
        course: String,
        /// Only lectures, weeks or sections whose name contains this, e.g. "week 5".
        #[arg(long)]
        lecture: Option<String>,
    },
    /// List recent announcements.
    Announcements {
        /// How far back to look: a number with m, h, d or w.
        #[arg(long, default_value = "14d", value_parser = canvas_api::parse_window)]
        since: chrono::Duration,
        /// Only this course: an id, code or part of the name.
        #[arg(long)]
        course: Option<String>,
    },
    /// List timetabled events and due dates (undated work is not shown).
    Calendar {
        /// How far ahead to look: a number with m, h, d or w.
        #[arg(long, default_value = "7d", value_parser = canvas_api::parse_window)]
        days: chrono::Duration,
        /// Only this course: an id, code or part of the name.
        #[arg(long)]
        course: Option<String>,
    },
    /// List a course's quizzes (metadata only).
    Quizzes {
        /// Course id, code or part of the name.
        course: String,
    },
    /// Show overall grades, or one course's assignment results.
    Grades {
        /// Course id, code or part of the name.
        course: Option<String>,
    },
    /// What is new since the last run, plus what is due soon.
    Digest {
        /// `last` (since the previous `--since last` run) or a window like 2d.
        #[arg(long, default_value = "last")]
        since: String,
        /// Also list unsubmitted work due within this window.
        #[arg(long, default_value = "7d", value_parser = canvas_api::parse_window)]
        upcoming: chrono::Duration,
        /// Skip course files (faster).
        #[arg(long)]
        no_files: bool,
        /// Skip ReCap recordings.
        #[arg(long)]
        no_recordings: bool,
    },
    /// Panopto ReCap lecture recordings.
    #[command(subcommand)]
    Recap(RecapCommand),
    /// List or download course files.
    #[command(subcommand)]
    Files(FilesCommand),
    /// List a course's discussion topics, or read one with every reply.
    Discussions {
        /// Course id, code or part of the name; or a discussion's link to
        /// read it.
        course: String,
        /// Discussion to read: its id (from the list), part of its title,
        /// or its link.
        topic: Option<String>,
    },
}

/// `canvas auth ...`
#[derive(Debug, Subcommand)]
enum AuthCommand {
    /// Open Chrome, sign in to Canvas and ReCap, and store the session.
    Login {
        /// Skip the ReCap (Panopto) sign-in.
        #[arg(long, conflicts_with = "recap_only")]
        no_recap: bool,
        /// Renew only the ReCap sign-in, keeping the Canvas session.
        #[arg(long)]
        recap_only: bool,
        /// Seconds to wait for each sign-in step.
        #[arg(long, default_value_t = 300)]
        timeout: u64,
    },
    /// Check that the stored session still works.
    Status,
    /// Delete the stored session from the keychain.
    Logout,
}

/// `canvas recap ...`
#[derive(Debug, Subcommand)]
enum RecapCommand {
    /// List a course's recordings, newest first.
    List {
        /// Course id, code (e.g. ABC1016) or part of the name.
        course: String,
    },
    /// Download recordings as MP4: one recording, or a whole course.
    Download {
        /// Viewer URL or delivery ID, or a course id, code or name.
        target: String,
        /// Also save the separate camera and screen streams (needs ffmpeg).
        #[arg(long)]
        streams: bool,
        /// Skip the composite MP4 (use with --streams).
        #[arg(long, requires = "streams")]
        no_mp4: bool,
        /// For a course, only the newest N recordings.
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        latest: Option<u64>,
        /// Download here instead of the configured download_root.
        #[arg(long)]
        root: Option<std::path::PathBuf>,
    },
    /// Save captions as .srt and readable .txt (with chapter headings).
    Transcript {
        /// Viewer URL or delivery ID, or a course id, code or name.
        target: String,
        /// For a course, only the newest N recordings.
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        latest: Option<u64>,
        /// Print one recording's transcript text instead of saving files.
        #[arg(long, conflicts_with_all = ["latest", "root"])]
        stdout: bool,
        /// Caption language: a code from `recap info`, or `all`. Default:
        /// the recording's first language.
        #[arg(long, default_value = "default", value_parser = |s: &str| panopto::Language::parse(s).map_err(|e| e.to_string()))]
        language: panopto::Language,
        /// Save here instead of the configured download_root.
        #[arg(long)]
        root: Option<std::path::PathBuf>,
    },
    /// File a course's recordings into your own `Lnn - Title` lecture
    /// folders, oldest recording to L01. Shows the plan; writes only with
    /// --apply.
    File {
        /// Course id, code (e.g. ABC1002) or part of the name.
        course: String,
        /// Folder holding the `L01 - ...`, `L02 - ...` lecture folders.
        #[arg(long)]
        into: std::path::PathBuf,
        /// Also save `<folder name>.txt` and `.srt` transcripts.
        #[arg(long)]
        transcripts: bool,
        /// Write files (otherwise only the plan is shown).
        #[arg(long)]
        apply: bool,
        /// Also file pairs whose chapters do not match the folder title.
        #[arg(long, requires = "apply")]
        force: bool,
    },
    /// Show a recording's details and streams.
    Info {
        /// Viewer or embed URL, or the delivery ID.
        recording: String,
    },
}

/// `canvas files ...`
#[derive(Debug, Subcommand)]
enum FilesCommand {
    /// List a course's files: from the Files tab, from modules, and linked
    /// from inside module pages.
    List {
        /// Course id, code or part of the name.
        course: String,
    },
    /// Download new and changed files to the download root.
    Sync {
        /// Course id, code or part of the name. Omit with --all.
        course: Option<String>,
        /// Sync every active course.
        #[arg(long, conflicts_with = "course")]
        all: bool,
        /// Also download files linked from inside module pages (reads
        /// every page, so slower).
        #[arg(long)]
        linked: bool,
        /// Download here instead of the configured download_root.
        #[arg(long)]
        root: Option<std::path::PathBuf>,
    },
    /// Download particular files, e.g. ones linked from inside a page, to
    /// where a sync would put them. Links into your own files
    /// (`…/users/<id>/files/<id>`) are saved under `My files/`. With
    /// --json, prints one JSON object per file.
    Get {
        /// Course id, code or part of the name. Leave it out when every
        /// file is a link: the first link then goes here.
        #[arg(value_name = "COURSE|FILE")]
        course: String,
        /// File ids (12345678), course file links
        /// (`…/courses/<id>/files/<id>`), or links into your own files
        /// (`…/users/<id>/files/<id>`).
        #[arg(value_name = "FILE")]
        files: Vec<String>,
        /// Download here instead of the configured download_root.
        #[arg(long)]
        root: Option<std::path::PathBuf>,
    },
}

/// `canvas mcp ...`
#[derive(Debug, Subcommand)]
enum McpCommand {
    /// Print the command or config that adds canvas-mcp to a client.
    Install {
        /// Which client to set up.
        #[arg(long, value_enum)]
        client: McpClient,
    },
}

/// MCP clients `canvas mcp install` knows about.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum McpClient {
    /// Claude Code.
    Claude,
    /// OpenAI Codex CLI.
    Codex,
    /// Cursor, or any client that reads `mcpServers` JSON.
    Cursor,
}

/// What `canvas auth status` reports.
#[derive(Debug, Serialize)]
struct Status {
    signed_in: bool,
    user: Option<canvas_api::User>,
    canvas_url: String,
    recap_session: bool,
    captured_at: u64,
    canvas_expires_at: Option<u64>,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    let path = Config::default_path()?;
    let mut config = Config::load(&path)?;
    match &cli.command {
        // These work before setup.
        Command::Setup { .. }
        | Command::Config
        | Command::Mcp(_)
        | Command::Auth(AuthCommand::Logout) => {}
        // Signing in needs the addresses: ask for them first.
        Command::Auth(AuthCommand::Login { .. }) if !config.is_configured() => {
            config = setup(config, &path, None, None)?;
        }
        _ => config = config.require()?,
    }
    match cli.command {
        Command::Setup {
            canvas_url,
            recap_url,
        } => {
            let config = setup(config, &path, canvas_url, recap_url)?;
            if cli.json {
                print_json(&serde_json::json!({ "path": path, "config": config }));
            } else {
                out!("Saved to {}.", path.display());
                out!("Next: run `canvas auth login`.");
            }
        }
        Command::Update { apply } => {
            let status = canvas_api::check_for_update().await;
            if cli.json && !apply {
                print_json(&status);
            } else {
                out!("Installed  {}", status.installed);
                match status.behind_by {
                    Some(0) => out!("Up to date."),
                    Some(n) => {
                        out!("{n} newer change(s) on GitHub:");
                        for c in &status.changes {
                            out!("  {c}");
                        }
                    }
                    None => {}
                }
                if let Some(e) = &status.error {
                    out!("Note: {e}");
                }
            }
            if apply {
                if status.up_to_date == Some(true) {
                    return Ok(());
                }
                let dir = std::path::Path::new(canvas_core::build::SOURCE_DIR);
                if !dir.join(".git").exists() {
                    anyhow::bail!(
                        "the source folder {} is gone; follow https://github.com/{}/blob/main/UPDATE.md",
                        dir.display(),
                        canvas_core::build::REPO
                    );
                }
                let run = |program: &str, args: &[&str]| -> anyhow::Result<()> {
                    eprintln!("running {program} {} in {}", args.join(" "), dir.display());
                    let ok = std::process::Command::new(program)
                        .args(args)
                        .current_dir(dir)
                        .status()?
                        .success();
                    if !ok {
                        anyhow::bail!(
                            "`{program} {}` failed; nothing else was changed",
                            args.join(" ")
                        );
                    }
                    Ok(())
                };
                run("git", &["pull", "--ff-only", "origin", "main"])?;
                run("make", &["install"])?;
                out!("Updated. Reconnect the canvas MCP server in your agent to load it.");
            }
        }
        Command::Config => {
            if cli.json {
                print_json(&serde_json::json!({ "path": path, "config": config }));
            } else {
                out!("config         {}", path.display());
                out!("canvas_url     {}", config.canvas_url);
                out!("panopto_host   {}", config.panopto_host);
                out!("download_root  {}", config.download_root.display());
            }
        }
        Command::Auth(AuthCommand::Login {
            no_recap,
            recap_only,
            timeout,
        }) => {
            if recap_only {
                // Fail early (before opening Chrome) if there is no session.
                canvas_auth::load().map_err(|_| {
                    anyhow::anyhow!("no stored session; run `canvas auth login` first")
                })?;
                let options = canvas_auth::LoginOptions {
                    timeout: std::time::Duration::from_secs(timeout),
                    canvas: false,
                    ..Default::default()
                };
                let fresh = canvas_auth::login(&config, &options, |m| eprintln!("{m}")).await?;
                // Re-read now: the stored session may have changed while the
                // browser was open; only the ReCap cookies are replaced.
                let mut session = canvas_auth::load()?;
                session.replace_host(&config.panopto_host, &fresh);
                canvas_auth::store(&session)?;
                if cli.json {
                    print_json(&serde_json::json!({ "recap_signed_in": true }));
                } else {
                    out!("ReCap signed in again. Canvas session kept.");
                }
                return Ok(());
            }
            let options = canvas_auth::LoginOptions {
                timeout: std::time::Duration::from_secs(timeout),
                panopto: !no_recap,
                ..Default::default()
            };
            let session = canvas_auth::login(&config, &options, |m| eprintln!("{m}")).await?;
            canvas_auth::store(&session)?;
            let user = canvas_api::Client::new(&config, &session)?
                .current_user()
                .await?;
            if cli.json {
                print_json(&serde_json::json!({ "signed_in": true, "user": user }));
            } else {
                out!(
                    "Signed in as {}. Session stored in the keychain.",
                    user.name
                );
            }
        }
        Command::Auth(AuthCommand::Status) => {
            let session = canvas_auth::load()?;
            let user = canvas_api::Client::new(&config, &session)?
                .current_user()
                .await?;
            let canvas_host = url::Url::parse(&config.canvas_url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_default();
            let status = Status {
                signed_in: true,
                user: Some(user),
                canvas_url: config.canvas_url.clone(),
                recap_session: session.covers(&config.panopto_host),
                captured_at: session.captured_at,
                canvas_expires_at: session.earliest_expiry(&canvas_host).map(|t| t as u64),
            };
            if cli.json {
                print_json(&status);
            } else {
                let name = status.user.as_ref().map_or("?", |u| u.name.as_str());
                out!("Signed in to {} as {name}", status.canvas_url);
                out!(
                    "ReCap session  {}",
                    if status.recap_session { "yes" } else { "no" }
                );
                out!("Captured       {}", ago(status.captured_at));
                match status.canvas_expires_at {
                    Some(t) => out!("Expires        in {}", until(t)),
                    None => out!("Expires        when Canvas ends the session"),
                }
            }
        }
        Command::Modules { course } => {
            let client = client(&config)?;
            let course = canvas_api::resolve_course(&client, &course).await?;
            let modules = client.modules(course.id).await?;
            if cli.json {
                print_json(&modules);
            } else {
                for m in &modules {
                    out!("{}", m.name);
                    for item in m.items.iter().flatten() {
                        out!("  {:<13} {}", item.kind, item.title);
                    }
                }
            }
        }
        Command::Pages {
            course,
            page,
            save: true,
            root,
        } => {
            let client = client(&config)?;
            let course = canvas_api::resolve_course(&client, &course).await?;
            let root = root.unwrap_or_else(|| config.download_root.clone());
            let quiet = cli.json;
            let report =
                canvas_sync::save_pages(&client, &course, &root, page.as_deref(), |path| {
                    if !quiet {
                        eprintln!("saving {path}");
                    }
                })
                .await?;
            if cli.json {
                print_json(&report);
            } else {
                out!(
                    "course {}: {} saved, {} unchanged, {} failed",
                    report.course_id,
                    report.saved.len(),
                    report.unchanged,
                    report.failed.len()
                );
                for f in &report.failed {
                    out!("  failed: {} ({})", f.page, f.reason);
                }
                out!("Pages are in {}", root.display());
            }
            if !report.failed.is_empty() {
                anyhow::bail!("{} page(s) could not be saved", report.failed.len());
            }
        }
        Command::Pages { course, page, .. } => {
            let client = client(&config)?;
            let course = canvas_api::resolve_course(&client, &course).await?;
            match page {
                Some(slug) => {
                    let page = client.page(course.id, &slug).await?;
                    if cli.json {
                        print_json(&page);
                    } else {
                        out!("# {}\n\n{}", page.summary.title, page.body);
                    }
                }
                None => {
                    let pages = client.pages(course.id).await?;
                    if cli.json {
                        print_json(&pages);
                    } else {
                        for p in &pages {
                            out!("{:<40} {}", p.url, p.title);
                        }
                    }
                }
            }
        }
        Command::Readings { course, lecture } => {
            let client = client(&config)?;
            let course = canvas_api::resolve_course(&client, &course).await?;
            let readings = client.readings(course.id, lecture.as_deref()).await?;
            if cli.json {
                print_json(&readings);
            } else {
                print_readings(&readings);
            }
        }
        Command::Announcements { since, course } => {
            let client = client(&config)?;
            let ids: Vec<u64> = match course {
                Some(text) => vec![canvas_api::resolve_course(&client, &text).await?.id],
                None => client.courses().await?.iter().map(|c| c.id).collect(),
            };
            let list = client
                .announcements(&ids, chrono::Utc::now() - since)
                .await?;
            if cli.json {
                print_json(&list);
            } else if list.is_empty() {
                out!("No announcements.");
            } else {
                for a in &list {
                    let when = a.posted_at.map(local_time).unwrap_or_default();
                    out!("{when}  {}\n{}\n", a.title, a.body);
                }
            }
        }
        Command::Calendar { days, course } => {
            let client = client(&config)?;
            let ids: Vec<u64> = match course {
                Some(text) => vec![canvas_api::resolve_course(&client, &text).await?.id],
                None => client.courses().await?.iter().map(|c| c.id).collect(),
            };
            let now = chrono::Utc::now();
            let events = client.calendar(&ids, now, now + days).await?;
            if cli.json {
                print_json(&events);
            } else if events.is_empty() {
                out!("Nothing on the calendar.");
            } else {
                for e in &events {
                    let when = e.start_at.map(local_time).unwrap_or_default();
                    let place = e.location_name.as_deref().unwrap_or("");
                    out!("{when:<17} {:<10} {} {place}", e.kind, e.title);
                }
            }
        }
        Command::Quizzes { course } => {
            let client = client(&config)?;
            let course = canvas_api::resolve_course(&client, &course).await?;
            let quizzes = client.quizzes(course.id).await?;
            if cli.json {
                print_json(&quizzes);
            } else if quizzes.is_empty() {
                out!("No classic quizzes (New Quizzes appear under `assignments`).");
            } else {
                for q in &quizzes {
                    let due = q
                        .due_at
                        .map(local_time)
                        .unwrap_or_else(|| "no due date".into());
                    out!("{due:<17} {}", q.title);
                }
            }
        }
        Command::Grades { course } => {
            let client = client(&config)?;
            match course {
                None => {
                    let grades = client.grades().await?;
                    if cli.json {
                        print_json(&grades);
                    } else {
                        for g in &grades {
                            let score = match (g.hidden, g.current_score) {
                                (true, _) => "hidden".to_owned(),
                                (false, Some(s)) => format!("{s:.1}%"),
                                (false, None) => "-".to_owned(),
                            };
                            out!("{score:>7}  {}", g.course);
                        }
                    }
                }
                Some(text) => {
                    let course = canvas_api::resolve_course(&client, &text).await?;
                    let grades = client.assignment_grades(course.id).await?;
                    if cli.json {
                        print_json(&grades);
                    } else {
                        for g in &grades {
                            let score = match (g.score, g.points_possible) {
                                (Some(s), Some(p)) => format!("{s}/{p}"),
                                (Some(s), None) => s.to_string(),
                                _ => "-".into(),
                            };
                            out!("{score:>10}  {}", g.name);
                        }
                    }
                }
            }
        }
        Command::Digest {
            since,
            upcoming,
            no_files,
            no_recordings,
        } => {
            let client = client(&config)?;
            let session = canvas_auth::load()?;
            let recap = panopto::Panopto::new(&config, &session)
                .ok()
                .map(|r| r.with_persistence(true));
            let now = chrono::Utc::now();
            let (since, from_marker) = canvas_digest::resolve_since(
                &since,
                &config.download_root,
                now,
                chrono::Duration::days(7),
            )?;
            let options = canvas_digest::Options {
                since,
                upcoming,
                files: !no_files,
                recordings: !no_recordings,
            };
            let (previous, note) = canvas_digest::load_state(&config.download_root, now);
            // Compare with the saved state only for scheduled (`last`) runs.
            let previous = previous.filter(|_| from_marker);
            let (mut d, state) =
                canvas_digest::digest(&client, recap.as_ref(), &options, previous.as_ref()).await?;
            d.skipped.extend(note);
            if cli.json {
                print_json(&d);
            } else {
                out!("Since {}", local_time(since));
                if d.no_changes() {
                    out!("Nothing new.");
                }
                for a in &d.new_announcements {
                    out!("announcement  {}", a.title);
                }
                for a in &d.new_assignments {
                    out!("new work      {}  {}", a.course, a.item.name);
                }
                for a in &d.changed_assignments {
                    out!("changed       {}  {}", a.course, a.item.name);
                }
                for f in &d.new_files {
                    out!("file          {}  {}", f.course, f.item.display_name);
                }
                for r in &d.new_recordings {
                    out!("recording     {}  {}", r.course, r.item.title);
                }
                if !d.upcoming.is_empty() {
                    out!("\nDue soon:");
                    for u in &d.upcoming {
                        let due = u.item.due_at.map(local_time).unwrap_or_default();
                        out!("  {due:<17} {}  {}", u.course, u.item.name);
                    }
                }
                for s in &d.skipped {
                    out!("not checked: {s}");
                }
            }
            // Only `--since last` advances the saved state, so ad-hoc
            // queries never hide changes from the next scheduled run. It is
            // saved after printing; a failure is a warning, not lost output.
            if from_marker && let Err(e) = canvas_digest::save_state(&config.download_root, &state)
            {
                eprintln!("warning: could not save the digest state: {e}");
            }
        }
        Command::Recap(RecapCommand::List { course }) => {
            let client = client(&config)?;
            let course = canvas_api::resolve_course(&client, &course).await?;
            let code = course
                .course_code
                .as_deref()
                .and_then(panopto::module_code)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "course {} has no module code to find its ReCap folder",
                        course.id
                    )
                })?;
            let session = canvas_auth::load()?;
            let recap = panopto::Panopto::new(&config, &session)?.with_persistence(true);
            let term = course.term.as_ref().map(|t| t.name.as_str());
            let result = recap.course_recordings(&code, term).await?;
            if cli.json {
                print_json(&result);
            } else {
                if let Some(w) = &result.warning {
                    eprintln!("warning: {w}");
                }
                if result.recordings.is_empty() {
                    out!("No recordings yet.");
                }
                for r in &result.recordings {
                    let when = r.start_time.map(local_time).unwrap_or_default();
                    let cc = if r.has_captions { "cc" } else { "  " };
                    out!(
                        "{when:<17} {:>4}m {cc}  {}  {}",
                        (r.duration_secs / 60.0).round(),
                        r.id,
                        r.title
                    );
                }
            }
        }
        Command::Recap(RecapCommand::Download {
            target,
            streams,
            no_mp4,
            latest,
            root,
        }) => {
            let session = canvas_auth::load()?;
            let recap = panopto::Panopto::new(&config, &session)?.with_persistence(true);
            let root = root.unwrap_or_else(|| config.download_root.clone());
            let options = panopto::DownloadOptions { streams, no_mp4 };
            let (dir, ids) = recap_targets(&config, &recap, &target, &root, latest).await?;
            let mut done = Vec::new();
            let mut failed: Vec<(String, String)> = Vec::new();
            for id in ids {
                let quiet = cli.json;
                let result = async {
                    let recording = recap.recording(&id).await?;
                    recap
                        .download(&recording, &dir, &options, |m| {
                            if !quiet {
                                eprintln!("{m}");
                            }
                        })
                        .await
                }
                .await;
                match result {
                    Ok(d) => done.push(d),
                    Err(e @ canvas_core::Error::SessionExpired) => return Err(e.into()),
                    Err(e) => failed.push((id, e.to_string())),
                }
            }
            if cli.json {
                let failed: Vec<_> = failed
                    .iter()
                    .map(|(id, e)| serde_json::json!({ "id": id, "error": e }))
                    .collect();
                print_json(&serde_json::json!({ "downloaded": done, "failed": failed }));
            } else {
                let written: usize = done.iter().map(|d| d.written.len()).sum();
                let skipped: usize = done.iter().map(|d| d.skipped.len()).sum();
                let bytes: u64 = done.iter().map(|d| d.bytes).sum();
                out!(
                    "{written} written ({}), {skipped} already there, {} failed",
                    human_bytes(bytes),
                    failed.len()
                );
                for (id, e) in &failed {
                    out!("  failed: {id} ({e})");
                }
                out!("Recordings are in {}", dir.display());
            }
            if !failed.is_empty() {
                anyhow::bail!("{} recording(s) failed to download", failed.len());
            }
        }
        Command::Recap(RecapCommand::Transcript {
            target,
            latest,
            stdout,
            language,
            root,
        }) => {
            let session = canvas_auth::load()?;
            let recap = panopto::Panopto::new(&config, &session)?.with_persistence(true);
            if stdout {
                let id = panopto::delivery_id(&target)?;
                let recording = recap.recording(&id).await?;
                let codes = panopto::languages(&recording, language)?;
                let mut all = Vec::new();
                for code in codes {
                    all.push(recap.transcript_in(&recording, code).await?);
                }
                if cli.json {
                    // One language keeps the original object shape.
                    match all.as_slice() {
                        [one] => print_json(one),
                        many => print_json(&many),
                    }
                } else {
                    for t in &all {
                        if all.len() > 1 {
                            out!("# Language {}\n", t.language);
                        }
                        out!("{}", t.text);
                    }
                }
                return Ok(());
            }
            let root = root.unwrap_or_else(|| config.download_root.clone());
            let (dir, ids) = recap_targets(&config, &recap, &target, &root, latest).await?;
            let mut saved: Vec<std::path::PathBuf> = Vec::new();
            let mut missing: Vec<String> = Vec::new();
            let mut failed: Vec<(String, String)> = Vec::new();
            for id in ids {
                // Look the recording up first, so a missing recording is a
                // failure, not "no captions".
                let recording = match recap.recording(&id).await {
                    Ok(r) => r,
                    Err(e @ canvas_core::Error::SessionExpired) => return Err(e.into()),
                    Err(e) => {
                        failed.push((id, e.to_string()));
                        continue;
                    }
                };
                match recap.save_transcripts(&recording, &dir, language).await {
                    Ok(report) => {
                        saved.extend(report.written);
                        for (code, e) in report.failed {
                            failed.push((format!("{id} (language {code})"), e));
                        }
                    }
                    Err(e @ canvas_core::Error::SessionExpired) => return Err(e.into()),
                    Err(canvas_core::Error::NotFound(_)) => missing.push(id),
                    Err(e) => failed.push((id, e.to_string())),
                }
            }
            if cli.json {
                let failed: Vec<_> = failed
                    .iter()
                    .map(|(id, e)| serde_json::json!({ "id": id, "error": e }))
                    .collect();
                print_json(
                    &serde_json::json!({ "saved": saved, "no_captions": missing, "failed": failed }),
                );
            } else {
                out!(
                    "{} file(s) saved, {} without captions, {} failed",
                    saved.len(),
                    missing.len(),
                    failed.len()
                );
                for (id, e) in &failed {
                    out!("  failed: {id} ({e})");
                }
                out!("Transcripts are in {}", dir.display());
            }
            if !failed.is_empty() {
                anyhow::bail!("{} transcript(s) failed", failed.len());
            }
        }
        Command::Recap(RecapCommand::File {
            course,
            into,
            transcripts,
            apply,
            force,
        }) => {
            let client = client(&config)?;
            let session = canvas_auth::load()?;
            let recap = panopto::Panopto::new(&config, &session)?.with_persistence(true);
            let course = canvas_api::resolve_course(&client, &course).await?;
            let code = course
                .course_code
                .as_deref()
                .and_then(panopto::module_code)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "course {} has no module code to find its ReCap folder",
                        course.id
                    )
                })?;
            let folders = panopto::scan_lecture_folders(&into)?;
            if folders.is_empty() {
                anyhow::bail!("no `L01 - ...` style folders in {}", into.display());
            }
            let found = recap
                .course_recordings(&code, course.term.as_ref().map(|t| t.name.as_str()))
                .await?;
            if let Some(w) = &found.warning {
                eprintln!("warning: {w}");
            }
            // Look each recording up once: chapters for scoring, URLs for
            // downloading.
            let mut details = std::collections::HashMap::new();
            let mut chapters = std::collections::HashMap::new();
            for r in &found.recordings {
                let d = recap.recording(&r.id).await?;
                chapters.insert(
                    r.id.clone(),
                    d.chapters
                        .iter()
                        .map(|c| c.title.clone())
                        .collect::<Vec<_>>(),
                );
                details.insert(r.id.clone(), d);
            }
            let plan = panopto::plan_filing(folders, found.recordings, &chapters);
            if cli.json && !apply {
                print_json(&plan);
                return Ok(());
            }
            for p in plan.pairs.iter().filter(|_| !cli.json) {
                let when = p.recording.start_time.map(local_time).unwrap_or_default();
                let check = match p.score {
                    Some(s) if p.is_weak() => format!("CHECK (match {:.0}%)", s * 100.0),
                    Some(s) => format!("match {:.0}%", s * 100.0),
                    None => "not checkable (generic title or no chapters)".to_owned(),
                };
                out!(
                    "{:<45} <- {when}  {:>3}m  {check}",
                    p.folder.name,
                    (p.recording.duration_secs / 60.0).round()
                );
            }
            for f in plan.folders_without_recording.iter().filter(|_| !cli.json) {
                out!("{:<45} <- no recording yet", f.name);
            }
            for r in plan.recordings_without_folder.iter().filter(|_| !cli.json) {
                let when = r.start_time.map(local_time).unwrap_or_default();
                out!("{:<45} <- {when}  (no folder for this recording)", "?");
            }
            if !apply {
                out!("\nNothing written. Re-run with --apply to file these.");
                return Ok(());
            }
            let tmp = config.download_root.join(".canvas-sync").join("tmp");
            let mut written: Vec<std::path::PathBuf> = Vec::new();
            let mut skipped = 0usize;
            let mut failed: Vec<(String, String)> = Vec::new();
            for p in &plan.pairs {
                if p.is_weak() && !force {
                    out!(
                        "skipping {} (chapters do not match; check it, then use --force)",
                        p.folder.name
                    );
                    continue;
                }
                let Some(rec) = details.get(&p.recording.id) else {
                    continue;
                };
                let base = canvas_core::sanitize(&p.folder.name);
                let mp4 = p.folder.path.join(format!("{base}.mp4"));
                match recap
                    .download_mp4_to(rec, &mp4, &tmp, &|m: &str| eprintln!("{m}"))
                    .await
                {
                    Ok(Some(_)) => written.push(mp4),
                    Ok(None) => skipped += 1,
                    Err(e @ canvas_core::Error::SessionExpired) => return Err(e.into()),
                    Err(e) => failed.push((p.folder.name.clone(), e.to_string())),
                }
                if transcripts {
                    let txt = p.folder.path.join(format!("{base}.txt"));
                    let srt = p.folder.path.join(format!("{base}.srt"));
                    let have =
                        |f: &std::path::Path| std::fs::metadata(f).is_ok_and(|m| m.len() > 0);
                    if have(&txt) && have(&srt) {
                        skipped += 1;
                        continue;
                    }
                    match recap.transcript(rec).await {
                        Ok(t) => {
                            for (path, body) in [(srt, &t.srt), (txt, &t.text)] {
                                // Never overwrite a file the user already has.
                                match panopto::write_new(&path, body.as_bytes()) {
                                    Ok(()) => written.push(path),
                                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                                    Err(e) => {
                                        failed.push((path.display().to_string(), e.to_string()))
                                    }
                                }
                            }
                        }
                        Err(e @ canvas_core::Error::SessionExpired) => return Err(e.into()),
                        Err(e) => {
                            failed.push((format!("{} transcript", p.folder.name), e.to_string()))
                        }
                    }
                }
            }
            if cli.json {
                let failed: Vec<_> = failed
                    .iter()
                    .map(|(n, e)| serde_json::json!({ "folder": n, "error": e }))
                    .collect();
                print_json(
                    &serde_json::json!({ "plan": plan, "written": written, "skipped": skipped, "failed": failed }),
                );
            } else {
                out!(
                    "\n{} file(s) written, {skipped} already there, {} failed",
                    written.len(),
                    failed.len()
                );
                for (n, e) in &failed {
                    out!("  failed: {n} ({e})");
                }
            }
            if !failed.is_empty() {
                anyhow::bail!("{} item(s) could not be filed", failed.len());
            }
        }
        Command::Recap(RecapCommand::Info { recording }) => {
            let session = canvas_auth::load()?;
            let recap = panopto::Panopto::new(&config, &session)?.with_persistence(true);
            let r = recap.recording(&recording).await?;
            if cli.json {
                print_json(&r);
            } else {
                out!("{}", r.title);
                if let Some(folder) = &r.folder {
                    out!("folder     {folder}");
                }
                if let Some(t) = r.start_time {
                    out!("recorded   {}", local_time(t));
                }
                out!("length     {}m", (r.duration_secs / 60.0).round());
                out!(
                    "mp4        {}",
                    if r.mp4_url.is_some() { "yes" } else { "no" }
                );
                let kinds: Vec<&str> = r.streams.iter().map(|s| s.kind.as_str()).collect();
                out!("streams    {}", kinds.join(", "));
                if r.has_captions {
                    let langs: Vec<String> =
                        r.caption_languages.iter().map(i64::to_string).collect();
                    out!(
                        "captions   yes (languages: {})",
                        if langs.is_empty() {
                            "1".to_owned()
                        } else {
                            langs.join(", ")
                        }
                    );
                } else {
                    out!("captions   no");
                }
                for c in &r.chapters {
                    out!("  {:>5}m  {}", (c.start_secs / 60.0).floor(), c.title);
                }
            }
        }
        Command::Files(FilesCommand::List { course }) => {
            let client = client(&config)?;
            let course = canvas_api::resolve_course(&client, &course).await?;
            let list = canvas_sync::list_files(&client, &course).await?;
            if cli.json {
                print_json(&list);
            } else {
                for l in &list.files {
                    let f = &l.file;
                    let lock = if f.locked_for_user { " (locked)" } else { "" };
                    let page = l
                        .page
                        .as_deref()
                        .map(|p| format!("  [linked from page {p}]"))
                        .unwrap_or_default();
                    out!(
                        "{:>10}  {:<10} {}{lock}{page}",
                        human_bytes(f.size),
                        f.id,
                        f.display_name
                    );
                }
                for f in &list.failed {
                    out!("    failed  {} ({})", f.name, f.reason);
                }
                for f in &list.unavailable {
                    out!(" not shown  {} ({})", f.name, f.reason);
                }
                for w in &list.warnings {
                    out!("   warning  {w}");
                }
            }
            if !list.failed.is_empty() {
                anyhow::bail!("{} file(s) could not be read", list.failed.len());
            }
        }
        Command::Files(FilesCommand::Sync {
            course,
            all,
            linked,
            root,
        }) => {
            let client = client(&config)?;
            let courses = match (course, all) {
                (Some(text), _) => vec![canvas_api::resolve_course(&client, &text).await?],
                (None, true) => client.courses().await?,
                (None, false) => anyhow::bail!("name a course, or pass --all"),
            };
            let root = root.unwrap_or_else(|| config.download_root.clone());
            let mut reports = Vec::new();
            let mut course_errors: Vec<(u64, String)> = Vec::new();
            for course in &courses {
                let quiet = cli.json;
                let result = canvas_sync::sync_course(&client, course, &root, linked, |path| {
                    if !quiet {
                        eprintln!("downloading {path}");
                    }
                })
                .await;
                match result {
                    Ok(report) => reports.push(report),
                    // An expired session fails every course; stop now.
                    Err(e @ canvas_core::Error::SessionExpired) => return Err(e.into()),
                    Err(e) => course_errors.push((course.id, e.to_string())),
                }
            }
            let failed: usize =
                reports.iter().map(|r| r.failed.len()).sum::<usize>() + course_errors.len();
            if cli.json {
                let errors: Vec<_> = course_errors
                    .iter()
                    .map(|(id, e)| serde_json::json!({ "course_id": id, "error": e }))
                    .collect();
                print_json(&serde_json::json!({ "courses": reports, "course_errors": errors }));
            } else {
                for r in &reports {
                    out!(
                        "course {}: {} downloaded ({}), {} unchanged, {} locked, {} failed",
                        r.course_id,
                        r.downloaded.len(),
                        human_bytes(r.bytes),
                        r.unchanged,
                        r.locked.len(),
                        r.failed.len()
                    );
                    for f in &r.failed {
                        out!("  failed: {} ({})", f.name, f.reason);
                    }
                    for f in &r.unavailable {
                        out!("  not available to you: {} ({})", f.name, f.reason);
                    }
                    for w in &r.warnings {
                        out!("  warning: {w}");
                    }
                }
                for (id, e) in &course_errors {
                    out!("course {id}: not synced ({e})");
                }
                out!("Files are in {}", root.display());
            }
            if failed > 0 {
                anyhow::bail!("{failed} file(s) or course(s) failed to sync");
            }
        }
        Command::Files(FilesCommand::Get {
            course,
            files,
            root,
        }) => {
            let client = client(&config)?;
            let root = root.unwrap_or_else(|| config.download_root.clone());
            // A link first means no course was given: each link names its
            // own course, or the user's own files.
            let (course, files) = if client.file_target(None, &course).is_ok() {
                (None, std::iter::once(course).chain(files).collect())
            } else if files.is_empty() {
                no_files_error().exit();
            } else {
                (Some(course), files)
            };
            let (results, warnings) = canvas_sync::get(
                &client,
                &root,
                course.as_deref(),
                &files,
                canvas_sync::SYNC_LOCK_WAIT,
            )
            .await?;
            for w in &warnings {
                eprintln!("warning: {}", clean(w));
            }
            let mut failed = 0;
            let mut expired = false;
            for result in results {
                match result {
                    Ok(saved) if cli.json => print_json(&saved),
                    Ok(saved) => out!("{}", saved.path.display()),
                    // Reported once, last, as the usual sign-in message.
                    Err(canvas_core::Error::SessionExpired) => expired = true,
                    Err(e) => {
                        eprintln!("error: {}", clean(&e.to_string()));
                        failed += 1;
                    }
                }
            }
            if expired {
                return Err(canvas_core::Error::SessionExpired.into());
            }
            if failed > 0 {
                anyhow::bail!("{failed} of {} file(s) could not be saved", files.len());
            }
        }
        Command::Discussions { course, topic } => {
            let client = client(&config)?;
            // A link alone names both the course and the discussion.
            let link = course.contains("/discussion_topics/");
            if link && topic.is_some() {
                anyhow::bail!("give either a discussion link, or a course and a discussion");
            }
            let topic = topic.or_else(|| link.then(|| course.clone()));
            if let Some(topic) = topic {
                let at = canvas_api::resolve_discussion(&client, Some(&course), &topic).await?;
                let thread = client.discussion(at).await?;
                if cli.json {
                    print_json(&thread);
                } else {
                    print_discussion(&thread);
                }
                return Ok(());
            }
            let course = canvas_api::resolve_course(&client, &course).await?;
            let list = client.discussions(course.id).await?;
            if cli.json {
                print_json(&list);
            } else {
                for d in &list {
                    let anonymous = if d.anonymous { "  (anonymous)" } else { "" };
                    out!(
                        "{:<8} {:>3} replies ({} unread)  {}{anonymous}",
                        d.id,
                        d.replies,
                        d.unread,
                        d.title
                    );
                }
            }
        }
        Command::Mcp(McpCommand::Install { client }) => {
            let path = std::env::current_exe()?.with_file_name("canvas-mcp");
            if !path.exists() {
                eprintln!(
                    "warning: {} does not exist yet; run `make install` first",
                    path.display()
                );
            }
            let bin = path.display().to_string();
            // JSON string escaping is also valid as a TOML basic string.
            let quoted = serde_json::to_string(&bin)?;
            match client {
                McpClient::Claude => {
                    out!(
                        "claude mcp add --scope user canvas -- {}",
                        shell_quote(&bin)
                    )
                }
                McpClient::Codex => {
                    out!("Add to ~/.codex/config.toml:\n\n[mcp_servers.canvas]\ncommand = {quoted}")
                }
                McpClient::Cursor => out!(
                    "Add to ~/.cursor/mcp.json:\n\n{}",
                    serde_json::json!({ "mcpServers": { "canvas": { "command": bin } } })
                ),
            }
            eprintln!("canvas-mcp runs on the session from `canvas auth login`.");
        }
        Command::Courses => {
            let courses = client(&config)?.courses().await?;
            if cli.json {
                print_json(&courses);
            } else {
                for c in &courses {
                    let code = c.course_code.as_deref().unwrap_or("");
                    out!("{:<8} {:<26} {}", c.id, code, c.name);
                }
            }
        }
        Command::Assignments {
            assignment,
            due,
            course,
            all,
        } => {
            let client = client(&config)?;
            if let Some(text) = assignment {
                let at = canvas_api::resolve_assignment(&client, course.as_deref(), &text).await?;
                let detail = client.assignment(at).await?;
                if cli.json {
                    print_json(&detail);
                } else {
                    out!("{}", assignment_text(&detail));
                }
                return Ok(());
            }
            let course = match course {
                Some(text) => Some(canvas_api::resolve_course(&client, &text).await?),
                None => None,
            };
            let list = match &course {
                Some(course) if all => canvas_api::course_assignments(&client, course).await?,
                _ => {
                    let id = course.as_ref().map(|c| c.id);
                    canvas_api::upcoming_assignments(&client, due, chrono::Utc::now(), id).await?
                }
            };
            if cli.json {
                print_json(&list);
            } else if list.is_empty() {
                out!(
                    "{}",
                    if all {
                        "No assignments."
                    } else {
                        "Nothing due."
                    }
                );
            } else {
                for u in &list {
                    let when = u
                        .assignment
                        .due_at
                        .map_or_else(|| "no due date".to_owned(), local_time);
                    let done = if u.submitted { "submitted" } else { "" };
                    let id = if all {
                        format!("{:<8} ", u.assignment.id)
                    } else {
                        String::new()
                    };
                    out!(
                        "{id}{when:<17} {:<22} {:<10} {}",
                        u.course,
                        done,
                        u.assignment.name
                    );
                }
            }
        }
        Command::Auth(AuthCommand::Logout) => {
            canvas_auth::delete()?;
            if cli.json {
                print_json(&serde_json::json!({ "signed_in": false }));
            } else {
                out!("Session removed.");
            }
        }
    }
    Ok(())
}

/// Asks for (or takes) the Canvas and ReCap addresses, checks them, and
/// saves the config. Values already set are offered as the default.
fn setup(
    mut config: Config,
    path: &std::path::Path,
    canvas_url: Option<String>,
    recap_url: Option<String>,
) -> anyhow::Result<Config> {
    use std::io::{BufRead, IsTerminal};
    let interactive = std::io::stdin().is_terminal();
    let ask = |label: &str, hint: &str, current: &str| -> anyhow::Result<String> {
        if !interactive {
            anyhow::bail!(
                "{label} is needed. Run `canvas setup --canvas-url <url> --recap-url <url>`."
            );
        }
        eprintln!("{label}");
        eprintln!("  {hint}");
        if current.is_empty() {
            eprint!("> ");
        } else {
            eprint!("[{current}] > ");
        }
        std::io::stderr().flush()?;
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        let line = line.trim();
        Ok(if line.is_empty() {
            current.to_owned()
        } else {
            line.to_owned()
        })
    };
    let canvas = match canvas_url {
        Some(v) => v,
        None => ask(
            "Your Canvas address",
            "The address you open Canvas at, e.g. https://canvas.example.edu",
            &config.canvas_url,
        )?,
    };
    config.canvas_url = canvas_core::canvas_origin(&canvas)?;
    let recap = match recap_url {
        Some(v) => v,
        None => ask(
            "Your ReCap (Panopto) address",
            "Open any recorded lecture and paste its address, or just the host, e.g. example.hosted.panopto.com",
            &config.panopto_host,
        )?,
    };
    config.panopto_host = canvas_core::recap_host(&recap)?;
    config.save(path)?;
    Ok(config)
}

/// Formats a byte count as B, KB, MB or GB.
fn human_bytes(n: u64) -> String {
    match n {
        n if n < 1_000 => format!("{n} B"),
        n if n < 1_000_000 => format!("{:.0} KB", n as f64 / 1e3),
        n if n < 1_000_000_000 => format!("{:.1} MB", n as f64 / 1e6),
        n => format!("{:.2} GB", n as f64 / 1e9),
    }
}

/// Formats a UTC time in the user's local zone for text output.
fn local_time(t: chrono::DateTime<chrono::Utc>) -> String {
    t.with_timezone(&chrono::Local)
        .format("%a %d %b %H:%M")
        .to_string()
}

/// Quotes `text` for a POSIX shell: wraps it in single quotes and escapes
/// any single quote inside.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Resolves a `recap` target via [`panopto::recap_targets`], printing any
/// warning.
async fn recap_targets(
    config: &Config,
    recap: &panopto::Panopto,
    target: &str,
    root: &std::path::Path,
    latest: Option<u64>,
) -> anyhow::Result<(std::path::PathBuf, Vec<String>)> {
    let canvas = client(config)?;
    let latest = latest.map(|n| usize::try_from(n).unwrap_or(usize::MAX));
    let t = panopto::recap_targets(&canvas, recap, target, root, latest).await?;
    if let Some(w) = &t.warning {
        eprintln!("warning: {w}");
    }
    Ok((t.dir, t.ids))
}

/// The usage error for `files get` given a course and no files, shown with
/// `files get`'s own usage line rather than the top-level one.
fn no_files_error() -> clap::Error {
    use clap::CommandFactory;
    let mut cli = Cli::command();
    cli.build();
    let get = cli
        .find_subcommand_mut("files")
        .and_then(|files| files.find_subcommand_mut("get"))
        .expect("`files get` is a subcommand");
    get.error(
        clap::error::ErrorKind::MissingRequiredArgument,
        "no files to download: give a course and then file ids or links, or links alone",
    )
}

/// Builds an API client from the stored session.
fn client(config: &Config) -> anyhow::Result<canvas_api::Client> {
    let session = canvas_auth::load()?;
    Ok(canvas_api::Client::new(config, &session)?)
}

/// Prints a discussion as Markdown: the opening post, then each reply as a
/// list item with its replies nested under it.
fn print_discussion(d: &canvas_api::DiscussionThread) {
    let t = &d.topic;
    out!("# {}\n", t.title);
    let by = [
        t.author.clone(),
        t.posted_at.map(local_time),
        t.html_url.clone(),
    ];
    out!(
        "{}\n",
        by.into_iter().flatten().collect::<Vec<_>>().join(" · ")
    );
    if !t.body.is_empty() {
        out!("{}\n", t.body);
    }
    out!("## Replies ({}, {} unread)\n", t.replies, t.unread);
    if let Some(note) = &d.note {
        out!("Note: {note}\n");
    }
    for e in &d.entries {
        print_entry(e, 0);
        out!("");
    }
}

/// One assignment as Markdown: dates, marking and how it is handed in,
/// what it says, the course files it links to (as a `files get` command),
/// and its rubric.
fn assignment_text(d: &canvas_api::AssignmentDetail) -> String {
    let a = &d.assignment;
    let mut lines = vec![format!("# {}\n", a.name)];
    let marking = match d.grading_type.as_deref() {
        None | Some("points") => None,
        Some("not_graded") => Some("not graded".to_owned()),
        Some(other) => Some(format!("graded {}", other.replace('_', " "))),
    };
    let types: Vec<&str> = a
        .submission_types
        .iter()
        .map(String::as_str)
        .filter(|t| !matches!(*t, "none" | "not_graded"))
        .collect();
    let handed_in = if types.is_empty() {
        "no submission".to_owned()
    } else {
        format!("submit by {}", types.join(", ").replace('_', " "))
    };
    let head = [
        Some(a.due_at.map_or_else(
            || "no due date".to_owned(),
            |t| format!("due {}", local_time(t)),
        )),
        a.points_possible.map(|p| format!("{p} points")),
        marking,
        Some(handed_in),
        d.submitted.then(|| "submitted".to_owned()),
        Some(a.html_url.clone()),
    ];
    lines.push(head.into_iter().flatten().collect::<Vec<_>>().join(" · "));
    let window: Vec<String> = [
        d.unlock_at.map(|t| format!("opens {}", local_time(t))),
        a.lock_at.map(|t| format!("closes {}", local_time(t))),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !window.is_empty() {
        lines.push(window.join(" · "));
    }
    if d.locked {
        let why = d
            .lock_explanation
            .as_deref()
            .unwrap_or("Canvas gives no reason");
        lines.push(format!("Locked: {why}"));
    }
    if let Some(quiz) = d.quiz_id {
        lines.push(format!("Quiz {quiz}: see `canvas quizzes {}`", a.course_id));
    }
    if let Some(topic) = d.discussion_topic_id {
        lines.push(format!(
            "Discussion: `canvas discussions {} {topic}`",
            a.course_id
        ));
    }
    lines.push(String::new());
    if !d.description.is_empty() {
        lines.push(format!("{}\n", d.description));
    }
    if !d.file_ids.is_empty() {
        let ids: Vec<String> = d.file_ids.iter().map(u64::to_string).collect();
        lines.push(format!("## Linked files ({})\n", ids.len()));
        lines.push(format!(
            "canvas files get {} {}\n",
            a.course_id,
            ids.join(" ")
        ));
    }
    if !d.rubric.is_empty() {
        lines.push("## Rubric\n".to_owned());
        for c in &d.rubric {
            let name = if c.description.is_empty() {
                "(untitled criterion)"
            } else {
                &c.description
            };
            let points = c
                .points
                .map(|p| format!(" ({p} points)"))
                .unwrap_or_default();
            lines.push(format!("- **{name}**{points}"));
            if let Some(long) = &c.long_description {
                lines.extend(long.lines().map(|line| format!("  {line}")));
            }
            for r in &c.ratings {
                let points = r.points.map(|p| format!("{p}: ")).unwrap_or_default();
                let long = r
                    .long_description
                    .as_deref()
                    .map(|l| format!(" ({})", l.replace('\n', " ")))
                    .unwrap_or_default();
                lines.push(format!("  - {points}{}{long}", r.description));
            }
        }
    }
    lines.join("\n")
}

/// Prints one reply and, indented beneath it, the replies to it.
fn print_entry(e: &canvas_api::DiscussionEntry, depth: usize) {
    let pad = "  ".repeat(depth);
    let who = match (&e.author, e.deleted) {
        (_, true) => "(deleted)",
        (Some(name), false) => name.as_str(),
        (None, false) => "(unknown)",
    };
    let mut head = format!("{pad}- **{who}**");
    if let Some(when) = e.posted_at {
        head.push_str(&format!(" · {}", local_time(when)));
    }
    if let Some(likes) = e.likes {
        let s = if likes == 1 { "" } else { "s" };
        head.push_str(&format!(" · {likes} like{s}"));
    }
    if e.unread {
        head.push_str(" · unread");
    }
    out!("{head}");
    for line in e.body.lines() {
        if line.is_empty() {
            out!("");
        } else {
            out!("{pad}  {line}");
        }
    }
    for reply in &e.replies {
        print_entry(reply, depth + 1);
    }
}

/// Prints readings as Markdown, one heading per section.
fn print_readings(r: &canvas_api::Readings) {
    if r.sections.is_empty() {
        out!("No readings found in this course's modules or reading lists.");
    }
    for s in &r.sections {
        let path: Vec<&str> = [s.module.as_str(), s.heading.as_str(), s.title.as_str()]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect();
        out!("## {}", path.join(" / "));
        if let Some(page) = &s.page {
            out!("(page: {page})");
        }
        for i in &s.items {
            let mut line = format!("- [{}] {}", i.kind, i.title);
            if !i.authors.is_empty() {
                line.push_str(&format!(" by {}", i.authors.join(", ")));
            }
            if !i.details.is_empty() {
                line.push_str(&format!(" ({})", i.details));
            }
            if let Some(imp) = &i.importance {
                line.push_str(&format!(" [{imp}]"));
            }
            if let Some(url) = i.url.as_ref().filter(|u| **u != i.title) {
                line.push_str(&format!(" <{url}>"));
            }
            out!("{line}");
            if !i.note.is_empty() && i.note != i.title {
                out!("  {}", i.note.replace('\n', "\n  "));
            }
        }
        out!("");
    }
    for l in &r.lists {
        out!("Reading list ({}): {} [{}]", l.system, l.url, l.status);
    }
    for w in &r.warnings {
        out!("warning: {w}");
    }
}

fn print_json(value: &impl Serialize) {
    match serde_json::to_string(value) {
        Ok(s) => out!("{s}"),
        Err(e) => eprintln!("error: {e}"),
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

fn human(secs: u64) -> String {
    match secs {
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

fn ago(t: u64) -> String {
    format!("{} ago", human(now().saturating_sub(t)))
}

fn until(t: u64) -> String {
    human(t.saturating_sub(now()))
}

#[cfg(test)]
mod tests {
    use super::{Cli, assignment_text, clean, no_files_error, shell_quote};
    use clap::Parser;

    #[test]
    fn an_assignment_reads_as_markdown_with_a_files_get_command() {
        let assignment: canvas_api::Assignment = serde_json::from_value(serde_json::json!({
            "id": 12, "course_id": 1, "name": "Essay exemplars", "points_possible": 0.0,
            "submission_types": ["none"],
            "html_url": "https://canvas.example/courses/1/assignments/12"
        }))
        .unwrap();
        let mut detail = canvas_api::AssignmentDetail {
            assignment,
            unlock_at: None,
            grading_type: Some("pass_fail".into()),
            submitted: false,
            description: "Read these.".into(),
            file_ids: vec![71, 72],
            locked: true,
            lock_explanation: None,
            quiz_id: None,
            discussion_topic_id: Some(41),
            rubric: vec![canvas_api::RubricCriterion {
                description: String::new(),
                long_description: Some("Line one\nLine two".into()),
                points: Some(10.0),
                ratings: vec![canvas_api::RubricRating {
                    description: "Good".into(),
                    long_description: Some("a\nb".into()),
                    points: Some(2.5),
                }],
            }],
            untrusted_text: true,
        };
        let text = assignment_text(&detail);
        assert!(text.starts_with("# Essay exemplars\n"), "{text}");
        assert!(
            text.contains(
                "no due date · 0 points · graded pass fail · no submission · \
                 https://canvas.example/courses/1/assignments/12"
            ),
            "{text}"
        );
        assert!(text.contains("Locked: Canvas gives no reason"), "{text}");
        assert!(
            text.contains("Discussion: `canvas discussions 1 41`"),
            "{text}"
        );
        assert!(text.contains("Read these."), "{text}");
        assert!(text.contains("canvas files get 1 71 72"), "{text}");
        assert!(
            text.contains(
                "- **(untitled criterion)** (10 points)\n  Line one\n  Line two\n  - 2.5: Good (a b)"
            ),
            "{text}"
        );

        detail.assignment.submission_types = vec!["online_upload".into(), "media_recording".into()];
        detail.grading_type = Some("points".into());
        detail.submitted = true;
        let text = assignment_text(&detail);
        assert!(
            text.contains("0 points · submit by online upload, media recording · submitted"),
            "{text}"
        );
    }

    #[test]
    fn assignments_lists_reads_or_lists_a_whole_course() {
        let parses = |args: &[&str]| {
            Cli::try_parse_from(["canvas", "assignments"].iter().chain(args)).is_ok()
        };
        for good in [
            &[][..],
            &["--due", "2w"],
            &["--course", "ABC1020"],
            &["--course", "ABC1020", "--all"],
            &["https://canvas.example/courses/1/assignments/2"],
            &["--course", "ABC1020", "essay exemplars"],
        ] {
            assert!(parses(good), "{good:?} should parse");
        }
        for bad in [
            &["--all"][..],
            &["--course", "ABC1020", "--all", "--due", "2d"],
            &["--course", "ABC1020", "--all", "essay"],
            &["--due", "2d", "essay"],
        ] {
            assert!(!parses(bad), "{bad:?} should be refused");
        }
    }

    #[test]
    fn files_get_without_files_shows_its_own_usage() {
        let error = no_files_error();
        let text = error.render().to_string();
        assert!(text.contains("no files to download"), "{text}");
        assert!(
            text.contains("Usage: canvas files get [OPTIONS] <COURSE|FILE> [FILE]..."),
            "{text}"
        );
        assert_eq!(error.exit_code(), 2);
    }

    #[test]
    fn clean_strips_escape_codes_but_keeps_layout() {
        assert_eq!(clean("a\u{1b}[31mred\u{7}\tb\nc"), "a[31mred\tb\nc");
    }

    #[test]
    fn shell_quote_survives_spaces_dollars_and_quotes() {
        assert_eq!(shell_quote("/a b/c"), "'/a b/c'");
        assert_eq!(shell_quote("/x$y`z"), "'/x$y`z'");
        assert_eq!(shell_quote("/it's"), r"'/it'\''s'");
    }
}
