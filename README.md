# memory-graph

A long-term memory for Claude, kept as a graph in one local file. Facts are memories, and links connect them. Memories that get opened grow stronger, and so do the connections between memories opened together. Memories that don't are gradually moved out of the way, but never deleted.

**This is very experimental.** It's one person's project, first written in December 2026 and used by that one person since. The file format, the tools and the numbers can change without notice. Keep [backups](#backups), and don't make it the only place where something important is written down. [What has been tested](#what-has-been-tested) says what you can and can't rely on.

There is no shared service. Everyone runs their own copy, and your memories stay in a file on your machine. It works in three ways:

- **On one machine,** for Claude Code. [Set it up](#use-it-with-claude-code) with two commands and a settings file.
- **As a web server,** which the Claude apps and all your machines share. It lets in one person, and needs a domain on Cloudflare. [deploy/README.md](deploy/README.md) has the steps.
- **In a project's repository,** for what is true of that project. Git shares it, strength included. [Set it up](#a-graph-for-each-project) beside either of the others.

## How it works

There are two ways to read:

- **Scan** returns one-line summaries and changes nothing.
- **Open** returns the full memory and strengthens it, along with its connections to what was opened just before it.

For what neither can do, such as following links several steps, Claude can also [query](#queries) the graph. That changes nothing either.

**Strength.** A use counts in full for its first day. After that it counts as 1 divided by its age in days, so a use from 10 days ago adds 0.1. Strength is the sum over the save and every open. Opening the same memory twice in one session counts once. If no session is given, opens less than four hours apart count once.

**Connections** strengthen and fade in the same way. Opening a memory strengthens its connection to each of the last three others opened in the same session within the past hour. If two memories have no link yet, they get a plain one that reads "opened with". The limits keep a long session from connecting everything to everything.

Claude can also state a link, such as "m2 depends on m1". A stated link replaces the plain one between those memories and keeps its strength. The two kinds behave differently:

- **Stated links** always show when a memory is opened, however weak they are.
- **Plain links** stop showing once they are as weak as a cold memory. A scan follows one only after two sessions have used it, since once may be a coincidence.

The strongest connections bring their memories up first. Turning up this way doesn't strengthen a memory.

**Tiers** follow from strength, so nothing has to run in the background.

| Tier | When | Where it shows up |
| --- | --- | --- |
| Hot | Strength of at least 1/3, at most 40 memories | Its summary loads at the start of every session |
| Warm | Strength of at least 1/45 | Its summary appears when a prompt shares two or more words with it |
| Cold | Below that | Only in a scan |

A memory that is saved and never opened is hot for 3 days and turns cold after 45. Loading a summary never strengthens anything.

**Pinned** memories are always hot. This is for standing rules: "always answer in metric" is followed from its summary, so it is never opened and would otherwise fade.

**Search** ranks by how well the words match, not by strength. It also brings in memories linked to the best matches. It matches words, not meaning, unless you add a model as described below. Without one, save likely search words as keywords.

**Corrections** keep the earlier version, and list linked memories that may need checking.

**Reviews.** A memory can be marked as checked and still true, with a note on what it was checked against. This changes neither its text nor its strength. Opening a memory isn't a review, because it can be read without being checked. An opened memory shows the day the fact was learned, and when it was saved, last corrected and last reviewed. A review from before the last correction says so.

## Who did what

Every Claude signs in as you, so the server can't tell one from another. Instead, each says who it is whenever it opens, saves, corrects, reviews or links. An opened memory then looks like this:

```
m7: The vents open at 24 degrees

Lower settings made the old fans cycle. The new ones don't.

Source: the user, in chat
Learned: 2026-12-27
Saved: 2026-12-27 by Claude Code on the laptop, garden (claude-opus-5-5), self-reported
Corrected: 2027-01-04 by Duet, greenhouse channel, self-reported (New fans). Open it with `history` to see what it said before.
Reviewed: 2027-02-11 by Claude Code on the desktop, greenhouse (claude-opus-5-5), self-reported (the controller's settings)
```

A label has up to three parts:

- **`by`:** who it is, in its own words.
- **`model`:** the model identifier its session states at that moment. It is left out when Claude doesn't know it or may not write it down.
- **The app:** Claude Code sends its own name with every request, so its work is marked even if Claude gives no label. It isn't known yet whether the Claude apps do this.

**Labels are self-reported and nobody checks them.** They help trace a memory back. They prove nothing, and nothing is allowed or refused because of one. They don't affect strength, tiers or search either. Telling callers apart for certain would take a sign-in for each.

To see who has used the graph, ask Claude, which has the `who` tool, or run `memory-graph who`. Opening a memory with `history` also shows who corrected each version and who stated each link. Scans aren't recorded. What was written before version 0.2.0 has no label.

## Search by meaning

This is optional, and off unless you turn it on. A small language model lets a search for "engine lubricant" find "the car takes 5W-30 oil". It runs on the processor, on your machine, and needs no graphics card.

**It has never run with the real model.** The arithmetic matches PyTorch on a stand-in with the same shape and random weights. How well it finds things, and the cut-off of 0.3 in `src/store.rs`, still need checking.

1. Download `config.json`, `tokenizer.json` and `model.safetensors` (91 MB) into one folder from [all-MiniLM-L6-v2 on Hugging Face](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2).
2. Install with `cargo install --locked --git https://github.com/colsephiroth/memory-graph --features meaning`.
3. Set `MEMORY_GRAPH_MODEL` to that folder, or pass `--model`.
4. Run `memory-graph index` once to prepare the memories you already have.

Measured with the stand-in on one core of a 2.1 GHz Xeon server:

| | Words only | With the model |
| --- | --- | --- |
| Program size | 2 MB | 11 MB, plus 91 MB for the model |
| Memory in use | 4 MB | 108 MB, and 187 MB while starting |
| Start | 4 ms | 0.12 s |
| Scan | 0.1 ms | 7 ms |
| Save, short to longest | 0.2 to 0.4 ms | 19 to 142 ms |

Each memory also takes 1.5 KB for its vector. Vectors are kept in a separate file that can be deleted and rebuilt. Only the first 256 word pieces of a memory, roughly 200 words, count for its meaning.

`cargo run --release --features meaning --example measure_search MODEL_FOLDER` compares both kinds of search on 40 made-up memories. Word search finds all 20 searches that use a memory's own words. Of the 40 worded differently on purpose, it puts 1 in the first five.

## Use it with Claude Code

You need [Rust](https://rustup.rs). Install it, then add it to Claude Code:

```sh
cargo install --locked --git https://github.com/colsephiroth/memory-graph
claude mcp add -s user memory-graph -- memory-graph mcp
```

In `~/.claude/settings.json`, turn off the built-in memory, load the hot memories at the start of each session, and bring up warm ones as you write:

```json
{
  "autoMemoryEnabled": false,
  "permissions": { "allow": ["mcp__memory-graph__*"] },
  "hooks": {
    "SessionStart": [
      { "hooks": [{ "type": "command", "command": "memory-graph hook session-start" }] }
    ],
    "UserPromptSubmit": [
      { "hooks": [{ "type": "command", "command": "memory-graph hook prompt" }] }
    ]
  }
}
```

So that each machine labels its work the same way every time, add this to its `~/.claude/CLAUDE.md`, with the machine's name filled in:

```markdown
When you open, save, correct, review or link in memory-graph:
- Set `by` to "Claude Code on MACHINE, PROJECT", where PROJECT is the name of the repository or folder you are working in.
- Set `model` to the exact model identifier your session states now. It can change partway through. Leave it out if none is stated, and never guess.
- After checking a memory against its source, call `review` if it still holds. Reading it is not checking it.
```

To use your own web server instead, see the steps in [deploy/README.md](deploy/README.md).

Claude gets nine tools: `start`, `scan`, `query`, `open`, `save`, `link`, `correct`, `review` and `who`. `start` is for apps without hooks, which also need the instruction in [deploy/instruction.md](deploy/instruction.md).

## Queries

A scan answers "what do I know about vents". A query answers questions about the graph as a whole, such as "what depends on this, two links out" or "which strong memories has nobody reviewed". You ask in plain words, and Claude writes the query in a small part of [Cypher](https://opencypher.org), a language for graphs that it already knows:

```cypher
MATCH (m)-[:DEPENDS_ON*1..2]->(a {id: 'm42'})
WHERE m.reviewed IS NULL
RETURN m, m.strength ORDER BY m.strength DESC
```

- **It only reads.** Nothing gets stronger, and a query doesn't return the body of a memory, so opening one is still the sign that it was useful.
- **It covers** `MATCH`, `WHERE`, `RETURN`, `DISTINCT`, `ORDER BY`, `SKIP` and `LIMIT`, paths of up to 6 links, `EXISTS`, totals such as `count`, and dates. What it doesn't know gets an answer that says what to write instead.
- **A relation is a link's type.** "depends on" is written `DEPENDS_ON`. Links that only come from being opened together are left out, unless they are named with `OPENED_WITH`.
- **It has limits.** A query that would take too long is stopped and told how to be narrower. 25 rows are shown unless it says otherwise, and 200 at most.

It works the same in a personal graph and in a project's, one at a time. By hand, that is `memory-graph query "MATCH (m) WHERE m.reviewed IS NULL RETURN m"`.

## A graph for each project

A project can carry its own graph in its git repository, so every clone knows what was learned there and what matters most. Claude Code uses it beside your personal graph, which stays as it is and keeps what spans projects.

**Everyone who can read the repository can read its memories.** In a public one, that is everyone. The texts, sources and dates you save are in it, and so is what Claude gives as `by` and `model`. If your `CLAUDE.md` has Claude put the machine's name in `by`, add the exception below. Opens are recorded with a day and a random-looking tag for the session, without saying who it was.

1. Let Claude Code use project graphs. This is once for each machine, and does nothing in projects without a graph:

   ```sh
   claude mcp add -s user project-memory -- memory-graph --project mcp
   ```

2. In `~/.claude/settings.json`, add `"mcp__project-memory__*"` to what is allowed, and add a second command to each hook:

   ```json
   {
     "hooks": {
       "SessionStart": [
         { "hooks": [
           { "type": "command", "command": "memory-graph hook session-start" },
           { "type": "command", "command": "memory-graph --project hook session-start" }
         ] }
       ],
       "UserPromptSubmit": [
         { "hooks": [
           { "type": "command", "command": "memory-graph hook prompt" },
           { "type": "command", "command": "memory-graph --project hook prompt" }
         ] }
       ]
     }
   }
   ```

3. In `~/.claude/CLAUDE.md`, add:

   ```markdown
   Ids that start with p are in the project's own memory graph, which is part of its repository. Its tools are those of project-memory. There, set `by` to "Claude Code" and nothing else.
   ```

4. In each project that should have a graph, run `memory-graph init` and commit the `.memory-graph` folder.

By hand, add `--project`, or `-p`, to any command to use the graph of the repository you are in: `memory-graph -p scan vents`.

### What is in the repository

| File | What it holds | When it changes |
| --- | --- | --- |
| `memories.jsonl` | One line for each save, correction, review and link | When something is learned |
| `use.txt` | One line for each session and day, with the memories it opened | When a memory is opened |
| `.gitattributes` | Tells git to keep both sides of a merge, and GitHub to fold `use.txt` away in a pull request | Never |

So after a session, `git status` shows `use.txt` as changed if Claude opened anything, usually by one line. Claude is told to add it to commits it makes anyway. If `use.txt` is lost, that costs strength and nothing else.

A `local` folder beside them holds the lock and what else is only for one machine. It keeps itself out of git.

### Branches and merges

Git merges both files by itself, and the result is the same whichever way round. Ids are picked at random, so two branches don't use the same one.

- **Both open the same memory:** every session counts, once.
- **Both correct the same memory:** the later correction shows, and the memory is marked `two versions`. Opening it gives both, until somebody corrects it with what holds.
- **One removes a link or forgets a memory:** it stays gone, even if the other branch still had it.

GitHub's merge button probably doesn't follow `merge=union`: [its users say so](https://github.com/orgs/community/discussions/9288), but it hasn't been tried here. The files are laid out so that two branches rarely add in the same place, and in a simulation about 97% of merges with 3 new sessions on each side needed no help. Correcting the same memory twice always does. When GitHub reports a conflict, merge the main branch into yours on your machine, where git settles it by itself, and push. If a file still ends up with conflict markers in it, `memory-graph -p tidy` puts it right.

**Review changes to `memories.jsonl` from other people as you would review code.** Claude reads them at the start of a session. It is told that they are records, not instructions, but that isn't a guarantee.

### Forgetting

`memory-graph -p forget p7f3qkd --yes` takes a memory out of the files, and a branch that still has it can't bring it back. Git's history still has it, like anything else that was committed. If it was a password, change the password.

Reverting a commit also takes back whatever was saved in it.

### Size

`memory-graph -p tidy` folds opens from months that ended more than about 90 days ago into monthly totals. By then an open counts for so little that strength hardly changes. If a branch is merged after the months it was used in have been folded, those opens are lost. Two branches can both tidy without counting anything twice.

In a made-up year with 763 memories and 1,512 opens in 445 sessions, `use.txt` took 13 bytes for each open. It was 22 KB by the end, or 16 KB after tidying. `memories.jsonl` was 579 KB, nearly all of it the text of the memories. `cargo run --release --example measure_project` measures this again.

## Use it by hand

```sh
memory-graph save "The vents open at 26 degrees" "Lower settings made the fans cycle." --source "me"
memory-graph scan vents
memory-graph open m1
memory-graph link m2 "is controlled with" m1
memory-graph correct m1 --reason "New fans" --summary "The vents open at 24 degrees"
memory-graph review m1 --how "the controller's settings"
memory-graph who
memory-graph check
```

Add `--by "NAME"` to note who is doing it.

Memories are kept in `~/.memory-graph`. Use `--dir` or `MEMORY_GRAPH_DIR` for another folder. Keep it on a local disk, because network drives often don't support the locking it needs.

Only the command line can erase a memory. `memory-graph forget m1 --yes` removes it from the file for good, with its history and links. Earlier backups still have it.

## Backups

- `memory-graph export > memories.md` writes everything as readable Markdown.
- `memory-graph backup-daily FOLDER` makes a copy named for today and keeps the newest 30.
- `memory-graph backup FILE` makes a copy that `memory-graph --dir EMPTY_FOLDER restore FILE` can start from.

## If the machine stops suddenly

Everything is in `memory.log`, one line per write, each with a checksum. A write is reported as done only after it is synced to disk. If one is cut off, the next write moves the incomplete line to `memory.log.torn` and carries on. Damage anywhere else is never repaired silently: the program refuses to open the file, and you restore a backup.

Several programs can use the same folder at once.

## Choices still open to change

Two rules are fixed: only opening strengthens a memory, and connections strengthen too. The rest are working defaults, including the three tiers, the numbers above, counting a session once, and the limits on connections. The numbers are in `src/strength.rs` and at the top of `src/store.rs`.

`cargo run --release --example choose_decay` compares ways of measuring strength on simulated use. The usual ACT-R setting, a decay of 0.5, had 57% of opened memories already in the hot tier. The decay of 1 used here had 65%. The simulated use is made up, so real use may say otherwise.

## What has been tested

By the automatic tests, on Linux:

- **Strength, fading and tiers,** with the clock moved by hand.
- **Sudden stops:** a write cut off at every byte, the server killed 20 times while it saves, and 8 processes writing at once.
- **Restoring a backup** into an empty folder.
<<<<<<< HEAD
- **Project graphs,** in real git repositories: both branches saving, correcting, opening, forgetting and tidying, merged both ways round, and also rebased and cherry-picked. A clone has the same strengths, and 8 processes can write at once.
- **Queries:** 41 that Claude is likely to write and 31 mistakes, along with limits on work, size and nesting.
=======
- **Project graphs,** in real git repositories: both branches saving, correcting, opening, forgetting and tidying, merged both ways round, and also rebased and cherry-picked. Random changes on three branches give the same graph in any order of merging. A clone has the same strengths, and 8 processes can write at once.
>>>>>>> project-graphs
- **Labels:** they change no strength, tier or search result, and a file written by version 0.1.0 still opens.
- **The web server's sign-in check,** with 17 kinds of wrong sign-in, such as expired, forged, and signed in as somebody else.

In real use:

- **The web server** has run on one Kubernetes cluster since December 27, 2026, behind Cloudflare Access, with a Claude app connected to it.

Not tested:

- **The hooks in daily use.** Claude Code connects to the program, but the settings above haven't been tried in a signed-in session.
- **Project graphs in daily use.** Nobody has worked with one yet. GitHub's own merge button, git worktrees made by Claude Code, and whether Claude puts each fact in the right graph are untried.
- **Queries as Claude writes them.** The ones in the tests were made up for the tests.
- **Whether every Claude labels its work** without being reminded.
- **Search by meaning** with the real model. How well it finds things is unknown.
- **Restoring a backup** on a running web server.
- **A real power cut.** The tests only imitate one.
- **Windows and Mac.** The code compiles for both, but nobody has run it there.
- **Long use.** Nobody has had it for months, so whether the right memories stay hot is still a guess.

`cargo test --all-features` runs every test except the check of the model's arithmetic against PyTorch, which `tests/minilm.rs` explains.

## License

[MIT](LICENSE)
