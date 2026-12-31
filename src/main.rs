use clap::{Args, Parser, Subcommand};
use memory_graph::time::{Clock, SystemClock};
use memory_graph::{Correction, Error, Id, Label, NewMemory, Result, Store, mcp, project, render};
use serde::Deserialize;
use std::io::{Read, stdin, stdout};
use std::path::PathBuf;
use std::process::ExitCode;

/// A graph memory for Claude. Opening a memory strengthens it, and unused ones fade.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Where the memories are kept [default: ~/.memory-graph]
    #[arg(long, global = true, env = "MEMORY_GRAPH_DIR")]
    dir: Option<PathBuf>,
    /// Use the graph in this project's repository, whatever --dir says
    #[arg(long, short = 'p', global = true)]
    project: bool,
    /// A folder with a language model, to search by meaning as well as by words
    #[arg(long, global = true, env = "MEMORY_GRAPH_MODEL")]
    model: Option<PathBuf>,
    /// Who is doing this, to note beside what is saved, corrected, reviewed, linked or opened
    #[arg(long, global = true)]
    by: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Make a memory graph for this project, in its repository
    Init,
    /// Fold a project's old opens into monthly totals, and settle its files after a merge
    Tidy,
    /// Search for summaries; changes nothing
    Scan {
        #[arg(required = true)]
        words: Vec<String>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Ask about the graph in a small part of Cypher; changes nothing
    Query {
        /// Such as "MATCH (m) WHERE m.reviewed IS NULL RETURN m"
        query: String,
    },
    /// Read a memory in full and strengthen it
    Open {
        id: Id,
        /// Opening twice in one session counts once
        #[arg(long)]
        session: Option<String>,
        /// The memory whose link led here
        #[arg(long)]
        via: Option<Id>,
        /// Also show what it said before each correction
        #[arg(long)]
        history: bool,
    },
    /// Remember a new fact
    Save(SaveArgs),
    /// Link two memories, reading as a sentence: m1 "depends on" m2
    Link { from: Id, relation: String, to: Id },
    /// Remove a link
    Unlink { from: Id, relation: String, to: Id },
    /// Change what a memory says; the earlier version is kept
    Correct(CorrectArgs),
    /// Note that a memory was checked and still holds; its text stays as it is
    Review {
        id: Id,
        /// What it was checked against
        #[arg(long)]
        how: String,
    },
    /// Erase a memory for good, with its history and links
    Forget {
        id: Id,
        /// Needed, because this can't be undone
        #[arg(long)]
        yes: bool,
    },
    /// Show the hot memories, as a new session sees them
    Start,
    /// List who has used the memories, by their own account
    Who,
    /// Check the file and count what is in it
    Check,
    /// Print everything as Markdown
    Export,
    /// Copy everything to a new file
    Backup { file: PathBuf },
    /// Copy everything to a file named for today, and delete the oldest copies
    BackupDaily {
        folder: PathBuf,
        /// How many days to keep
        #[arg(long, default_value_t = 30)]
        keep: usize,
    },
    /// Fill an empty folder from a backup
    Restore { file: PathBuf },
    /// Prepare the memories already saved for search by meaning
    Index,
    /// Serve Claude over MCP on standard input and output
    Mcp,
    /// Serve Claude over the web, behind Cloudflare Access
    #[cfg(feature = "server")]
    Serve(ServeArgs),
    /// Add memories to a Claude Code session; reads the hook's input
    #[command(subcommand)]
    Hook(Hook),
}

#[derive(Subcommand)]
enum Hook {
    /// For SessionStart: the hot memories
    SessionStart,
    /// For UserPromptSubmit: warm memories that share words with the prompt
    Prompt,
}

/// There is no way to serve without a sign-in, so all of these are needed.
#[cfg(feature = "server")]
#[derive(Args)]
struct ServeArgs {
    #[arg(long, env = "MEMORY_GRAPH_LISTEN", default_value = "127.0.0.1:8080")]
    listen: std::net::SocketAddr,
    /// The Cloudflare team name, the first part of NAME.cloudflareaccess.com
    #[arg(long, env = "ACCESS_TEAM")]
    team: String,
    /// The Application Audience tag of the Access application
    #[arg(long, env = "ACCESS_AUDIENCE")]
    audience: String,
    /// The only email address that may sign in
    #[arg(long, env = "ACCESS_OWNER")]
    owner: String,
}

#[derive(Args)]
struct SaveArgs {
    /// The fact in one line
    summary: String,
    /// The full memory
    body: String,
    /// Where it came from
    #[arg(long)]
    source: String,
    /// The day it was learned, as 2026-12-27
    #[arg(long)]
    date: Option<String>,
    /// Another word to find it by; can be repeated
    #[arg(long = "keyword")]
    keywords: Vec<String>,
    /// Keep it hot whatever its strength
    #[arg(long)]
    pinned: bool,
}

#[derive(Args)]
struct CorrectArgs {
    id: Id,
    /// Why it changed
    #[arg(long)]
    reason: String,
    #[arg(long)]
    summary: Option<String>,
    #[arg(long)]
    body: Option<String>,
    #[arg(long)]
    source: Option<String>,
    #[arg(long)]
    date: Option<String>,
    /// Replaces all the keywords; can be repeated
    #[arg(long = "keyword")]
    keywords: Option<Vec<String>>,
    #[arg(long)]
    pinned: Option<bool>,
}

/// The parts of a Claude Code hook's input used here.
#[derive(Deserialize)]
struct HookInput {
    session_id: String,
    #[serde(default)]
    prompt: String,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("memory-graph: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Where to look for the project. Claude Code says so to the programs it starts
/// for a session, which may not run in that folder.
fn project_folder(command: &Command) -> Result<PathBuf> {
    let from_claude = matches!(command, Command::Mcp | Command::Hook(_));
    let told = std::env::var_os("CLAUDE_PROJECT_DIR").filter(|dir| !dir.is_empty());
    match told.filter(|_| from_claude) {
        Some(dir) => Ok(dir.into()),
        None => Ok(std::env::current_dir()?),
    }
}

fn personal_folder() -> Option<PathBuf> {
    std::env::home_dir().map(|home| home.join(".memory-graph"))
}

fn run(cli: Cli) -> Result<()> {
    if let Command::Init = cli.command {
        let dir = project::place_for(&project_folder(&cli.command)?);
        let dir = dir.ok_or_else(|| Error::Invalid("this isn't in a git repository".into()))?;
        if personal_folder().is_some_and(|personal| personal == dir) {
            let why = "this repository is your home folder, where your personal graph goes";
            return Err(Error::Invalid(why.into()));
        }
        Store::make_project(&dir)?;
        println!(
            "Made {}. Commit that folder to share it.\n\
             What Claude saves there can be read by everyone who can read the repository. In a \
             public one, that is everyone.",
            dir.display()
        );
        return Ok(());
    }
    let dir = if cli.project {
        let Some(dir) = project::find(&project_folder(&cli.command)?) else {
            // These run in every project once they are set up, so having no
            // graph is nothing to complain about.
            return match cli.command {
                Command::Mcp => {
                    Ok(mcp::Server::without_store().serve(stdin().lock(), stdout().lock())?)
                }
                Command::Hook(_) => Ok(()),
                _ => Err(Error::Invalid(
                    "this project has no memory graph; `memory-graph init` makes one".into(),
                )),
            };
        };
        dir
    } else {
        cli.dir
            .or_else(personal_folder)
            .ok_or_else(|| Error::Invalid("no home folder found; give one with --dir".into()))?
    };

    if let Command::Restore { file } = &cli.command {
        let mut store = Store::restore(file, &dir)?;
        print!(
            "Restored to {}.\n{}",
            dir.display(),
            render::stats(&store.stats()?)
        );
        return Ok(());
    }

    let mut store = Store::open_dir(&dir)?;
    // Loading a model takes a moment, so only what can use it does.
    #[cfg(feature = "server")]
    let serving = matches!(cli.command, Command::Serve(_));
    #[cfg(not(feature = "server"))]
    let serving = false;
    if let Some(model) = &cli.model
        && (serving
            || matches!(
                cli.command,
                Command::Scan { .. }
                    | Command::Save(_)
                    | Command::Correct(_)
                    | Command::Forget { .. }
                    | Command::Index
                    | Command::Mcp
            ))
    {
        use_model(&mut store, model)?;
    }
    let label = Label::new(cli.by.as_deref(), None, Some("Command line"));
    match cli.command {
        Command::Scan { words, limit } => {
            print!("{}", render::scan(&store.scan(&words.join(" "), limit)?))
        }
        Command::Query { query } => print!("{}", render::table(&store.query(&query)?)),
        Command::Open {
            id,
            session,
            via,
            history,
        } => {
            let opened = store.labelled(label, |s| s.open(id, session.as_deref(), via))?;
            print!("{}", render::opened(&opened, history));
        }
        Command::Save(a) => {
            let new = NewMemory {
                summary: a.summary,
                body: a.body,
                source: a.source,
                date: a.date,
                keywords: a.keywords,
                pinned: a.pinned,
            };
            let saved = store.labelled(label, |s| s.save(new))?;
            print!("{}", render::saved(&saved));
        }
        Command::Link { from, relation, to } => {
            store.labelled(label, |s| s.link(from, &relation, to))?;
            println!("Linked: {from} {relation} {to}.");
        }
        Command::Unlink { from, relation, to } => {
            store.labelled(label, |s| s.unlink(from, &relation, to))?;
            println!("Removed the link {from} {relation} {to}.");
        }
        Command::Correct(a) => {
            let change = Correction {
                reason: a.reason,
                summary: a.summary,
                body: a.body,
                source: a.source,
                date: a.date,
                keywords: a.keywords,
                pinned: a.pinned,
            };
            let linked = store.labelled(label, |s| s.correct(a.id, change))?;
            print!("{}", render::corrected(a.id, &linked));
        }
        Command::Review { id, how } => {
            store.labelled(label, |s| s.review(id, &how))?;
            println!("Noted that {id} was checked and still holds.");
        }
        Command::Forget { id, yes } => {
            if !yes {
                return Err(Error::Invalid(format!(
                    "this erases {id} for good; add --yes to do it"
                )));
            }
            store.forget(id)?;
            if store.is_project() {
                println!(
                    "Erased {id} from the files, and it stays out when a branch that has it is \
                     merged. Git's history still has it, so if it was a secret, change the secret."
                );
            } else {
                println!("Erased {id}. Backups made earlier still have it.");
            }
        }
        Command::Start => print!("{}", render::start(&store.start()?, &mcp::new_session())),
        Command::Who => print!("{}", render::callers(&store.callers()?, store.is_project())),
        Command::Check => print!("{}", render::stats(&store.stats()?)),
        Command::Export => {
            let (memories, links) = store.everything()?;
            print!("{}", render::export(&memories, &links, SystemClock.now()));
        }
        Command::Backup { file } => {
            let backup = store.backup(&file)?;
            println!(
                "Copied {} memories to {}.",
                backup.memories,
                backup.path.display()
            );
        }
        Command::BackupDaily { folder, keep } => {
            let backup = store.backup_daily(&folder, keep)?;
            println!(
                "{} memories are in {}.",
                backup.memories,
                backup.path.display()
            );
        }
        Command::Tidy => print!("{}", render::tidied(&store.tidy()?)),
        Command::Init | Command::Restore { .. } => unreachable!("handled above"),
        Command::Index => {
            if cli.model.is_none() {
                return Err(Error::Invalid("say where the model is with --model".into()));
            }
            // A batch at a time, so stopping early loses little.
            let mut done = 0;
            loop {
                let count = store.fill_vectors(100)?;
                if count == 0 {
                    break;
                }
                done += count;
            }
            println!("Prepared {done} memories.");
        }
        Command::Mcp => mcp::Server::new(store).serve(stdin().lock(), stdout().lock())?,
        #[cfg(feature = "server")]
        Command::Serve(a) => {
            let access = memory_graph::access::Access::cloudflare(&a.team, &a.audience, &a.owner)?;
            memory_graph::server::run(mcp::Server::new(store), access, a.listen)?;
        }
        Command::Hook(hook) => {
            let mut text = String::new();
            stdin().read_to_string(&mut text)?;
            let input: HookInput = serde_json::from_str(&text)
                .map_err(|e| Error::Invalid(format!("this isn't a hook's input: {e}")))?;
            match hook {
                Hook::SessionStart => {
                    print!("{}", render::start(&store.start()?, &input.session_id))
                }
                Hook::Prompt => print!("{}", render::recall(&store.recall(&input.prompt, 5)?)),
            }
        }
    }
    Ok(())
}

#[cfg(feature = "meaning")]
fn use_model(store: &mut Store, folder: &std::path::Path) -> Result<()> {
    store.use_model(Box::new(memory_graph::minilm::MiniLm::load(folder)?))
}

#[cfg(not(feature = "meaning"))]
fn use_model(_: &mut Store, _: &std::path::Path) -> Result<()> {
    Err(Error::Invalid(
        "this copy can't use a model; build it with --features meaning".into(),
    ))
}
